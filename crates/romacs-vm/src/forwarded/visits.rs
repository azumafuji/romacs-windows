//! Secondary keys for live buffers. Order nodes survive moving collection
//! and are released before reuse. Only one visit can be pending at a time.
//! Stores through shared Lisp strings and number pairs invalidate all keys.
use super::{Fwd, per_buffer::{FILE_NAME, FILE_TRUENAME}};
use crate::{Value, Vm, list_index::Kind, prim::Fault, table::watch::Watch};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

type Position = (i64, u32);
type Identity = (u64, u128);
type Result<T> = std::result::Result<T, Fault>;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Key {
    Name(Vec<u8>),
    Saved(PathBuf),
    Identity(Identity),
    Truename(Vec<u8>, usize),
    Number(Identity),
    VoidNumber,
}

#[derive(Default)]
pub(crate) struct Visits {
    keys: HashMap<u32, (i64, Vec<Key>)>,
    by_key: HashMap<Key, BTreeSet<Position>>,
    pending: Option<u32>,
    number_slot: Option<usize>,
    stores: [u64; 2],
    truenames: usize,
}

impl Visits {
    pub(crate) fn remove(&mut self, node: u32) {
        if self.pending == Some(node) { self.pending = None; }
        let Some((rank, keys)) = self.keys.remove(&node) else { return };
        for key in keys {
            self.truenames -= usize::from(matches!(key, Key::Truename(..)));
            if let std::collections::hash_map::Entry::Occupied(mut entry) = self.by_key.entry(key) {
                entry.get_mut().remove(&(rank, node));
                if entry.get().is_empty() { entry.remove(); }
            }
        }
    }

    fn insert(&mut self, node: u32, rank: i64, keys: Vec<Key>) {
        if keys.is_empty() { return; }
        for key in &keys {
            self.truenames += usize::from(matches!(key, Key::Truename(..)));
            self.by_key.entry(key.clone()).or_default().insert((rank, node));
        }
        self.keys.insert(node, (rank, keys));
    }

    fn first(&self, key: &Key) -> Option<u32> {
        Some(self.by_key.get(key)?.first()?.1)
    }
}

impl Vm {
    pub(crate) fn reorder_visit(&mut self, node: u32) {
        if self.list_indexes.visits.as_ref().is_some_and(|v| v.keys.contains_key(&node)) {
            self.defer_visit(node);
        }
    }

    pub(crate) fn visit_changed(&mut self, buffer: usize) {
        if let Some(node) = self.order_node(Value::reference(buffer + 1, 0)) {
            if !self.buffer_order.has_visits {
                self.buffer_order.has_visits = true;
                self.list_indexes.visits = Some(Box::new(Visits {
                    number_slot: self.names.get("buffer-file-number").copied(),
                    ..Visits::default()
                }));
            }
            self.defer_visit(node);
        }
    }

    /// A visit sets several fields in succession. Finish it at the next
    /// buffer's first write, or at lookup, whichever comes first.
    fn defer_visit(&mut self, node: u32) {
        let Some(mut visits) = self.list_indexes.visits.take() else { return };
        if visits.pending != Some(node) {
            // If the previous node is invalid, rebuild at the next lookup.
            if self.finish_visit(&mut visits).is_err() { return; }
            visits.pending = Some(node);
        }
        self.list_indexes.visits = Some(visits);
    }

    fn finish_visit(&mut self, visits: &mut Visits) -> Result<()> {
        if let Some(node) = visits.pending.take() {
            visits.remove(node);
            let (rank, buffer) = self.buffer_order.entry(node);
            visits.insert(node, rank, self.visit_keys(buffer, visits.number_slot)?);
        }
        Ok(())
    }

    pub(super) fn local_changed(&mut self, buffer: usize, slot: usize) {
        if self.symbol_names[slot] == "buffer-file-number" {
            self.visit_changed(buffer);
        }
    }

    fn file_number(&self, value: Value) -> Option<Identity> {
        let (ino, tail) = self.cons_pair_if(value)?;
        let (dev, end) = self.cons_pair_if(tail)?;
        if end != Value::NIL { return None; }
        Some((self.bigint_value(dev)?.try_into().ok()?, self.bigint_value(ino)?.try_into().ok()?))
    }

    fn visit_keys(&mut self, buffer: Value, slot: Option<usize>) -> Result<Vec<Key>> {
        let index = buffer.object_index().map_err(Fault::Error)?;
        let fields = self.objects.per_buffer(index).ok_or_else(|| Fault::Wrong("bufferp", buffer))?;
        let name = fields.get(FILE_NAME).unwrap_or(Value::NIL);
        let truename = fields.get(FILE_TRUENAME).unwrap_or(Value::NIL);
        let number = slot.and_then(|s| self.objects.local_here(index, s)).unwrap_or(Value::NIL);
        let mut keys = Vec::new();
        if let Some(bytes) = self.file_name_bytes(name) {
            keys.push(Key::Name(bytes));
            if let Some(saved) = &fields.truename
                && let Ok(path) = crate::host::file_path(saved.clone())
            {
                keys.push(Key::Saved(path));
            }
            if let Some(id) = fields.file_identity { keys.push(Key::Identity(id)); }
        }
        if let Some(text) = self.str_view(truename) {
            keys.push(Key::Truename(text.bytes.to_vec(), text.chars));
        }
        if number == Value::UNBOUND {
            keys.push(Key::VoidNumber);
        } else if let Some(id) = self.file_number(number) {
            keys.push(Key::Number(id));
        }
        self.change_watches(Kind::Visit, [name, truename], Watch::watch);
        if let Some((_, tail)) = self.cons_pair_if(number) {
            let cells = [number, tail].into_iter().filter(|v| v.index_if(3).is_some());
            self.change_watches(Kind::Visit, cells, Watch::watch);
        }
        Ok(keys)
    }

    fn visits(&mut self) -> Result<&Visits> {
        let index = self.take_visits()?;
        Ok(self.list_indexes.visits.insert(index))
    }

    fn take_visits(&mut self) -> Result<Box<Visits>> {
        let kind = Kind::Visit as usize;
        let stores = [self.objects.watch.stores(kind), self.conses.watch.stores(kind)];
        let number_slot = self.names.get("buffer-file-number").copied();
        let mut steps = crate::quit::Steps::default();
        let current = self.list_indexes.visits.take()
            .filter(|v| v.stores == stores && v.number_slot == number_slot);
        let visits = if let Some(mut v) = current {
            self.finish_visit(&mut v)?;
            v
        } else {
            let mut v = Box::new(Visits { number_slot, stores, ..Visits::default() });
            if !self.buffer_order.has_visits { return Ok(v); }
            let mut walk = self.buffer_order.walk();
            while let Some(buffer) = self.buffer_order.advance(&mut walk) {
                if steps.tick() { self.native_poll()?; }
                let node = self.order_node(buffer).ok_or_else(|| Fault::Error("Missing buffer order node".into()))?;
                let (rank, _) = self.buffer_order.entry(node);
                v.insert(node, rank, self.visit_keys(buffer, number_slot)?);
            }
            v
        };
        Ok(visits)
    }

    pub(crate) fn file_buffer(&mut self, key: &Key) -> Result<Value> {
        if let Some(node) = self.visits()?.first(key) {
            return Ok(self.buffer_order.entry(node).1);
        }
        let current = self.buffer_cell();
        if self.order_node(current).is_none() && self.matches_visit(current, key) {
            return Ok(current);
        }
        Ok(Value::NIL)
    }

    fn matches_visit(&self, buffer: Value, key: &Key) -> bool {
        let Some(fields) = buffer.object_index_if().and_then(|i| self.objects.per_buffer(i)) else { return false; };
        let Some(name) = fields.get(FILE_NAME).and_then(|v| self.str_view(v)) else { return false; };
        match key {
            Key::Name(bytes) => name.external_bytes().as_ref() == bytes,
            Key::Saved(path) => fields.truename.as_deref().is_some_and(|saved| saved == crate::host::lisp_name(path.as_os_str()).as_slice()),
            Key::Identity(id) => fields.file_identity == Some(*id),
            _ => false,
        }
    }

    pub(crate) fn visit_candidates(&mut self, key: &Key) -> Result<Vec<Value>> {
        let index = self.take_visits()?;
        let mut buffers = Vec::new();
        let mut steps = crate::quit::Steps::default();
        if let Some(positions) = index.by_key.get(key) {
            for &(_, node) in positions {
                if steps.tick() { self.native_poll()?; }
                buffers.push(self.buffer_order.entry(node).1);
            }
        }
        self.list_indexes.visits = Some(index);
        let current = self.buffer_cell();
        if self.order_node(current).is_none() && self.matches_visit(current, key) {
            buffers.push(current);
        }
        Ok(buffers)
    }

    pub(crate) fn visit_name(&self, buffer: Value) -> Option<Vec<u8>> {
        let fields = self.objects.per_buffer(buffer.object_index_if()?)?;
        self.file_name_bytes(fields.get(FILE_NAME)?)
    }

    pub(crate) fn truename_indexed(&mut self, slot: usize) -> bool {
        matches!(self.access_forwarding(slot), Some(Fwd::Buffer(FILE_TRUENAME)))
    }

    pub(crate) fn has_truenames(&mut self) -> Result<bool> {
        Ok(self.visits()?.truenames > 0)
    }

    pub(crate) fn file_number_buffer(&mut self, variable: Value, value: Value) -> Result<Value> {
        let Some(&slot) = self.names.get("buffer-file-number") else { return Ok(Value::TRUE) };
        if variable != Value::reference(slot + 1, 7) || !self.localized(slot)
            || self.access_forwarding(slot).is_some() || self.var(slot) != Value::NIL
        {
            return Ok(Value::TRUE);
        }
        let Some(number) = self.file_number(value) else { return Ok(Value::TRUE) };
        if self.visits()?.first(&Key::VoidNumber).is_some() { return Ok(Value::TRUE); }
        self.file_buffer(&Key::Number(number))
    }
}
