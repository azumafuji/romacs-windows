//! Buffer identity, lifetime, selection and the objects that refer to a buffer.
//! Lisp positions count characters from one. The store keeps byte offsets.
use crate::{
    coordinates::{ByteOffset, CharOffset}, data::Object, prim::Fault, text::Text, HashMap, HashSet,
    Known, Result, Value, Vm, bytes, lstring, table,
};

mod edit;
mod encoding;
mod names;
mod plan;
mod properties;

use names::with_buffer_key;
pub(crate) use names::{
    buffer_name_bytes, buffer_name_code, buffer_name_from_view, buffer_name_object, buffer_name_shown,
};
pub(crate) use plan::{PropertyEdit, PropertyPlan};

#[cfg(test)]
mod model_tests;
#[cfg(test)]
mod encoding_property_tests;

/// The objects that name a buffer, by index in `objects` (`Vm::referrers`).
#[derive(Clone, Default, romacs_snapshot::Snapshot)]
pub(crate) struct Referrers {
    /// Every window.
    pub(crate) windows: Vec<usize>,
    /// Each buffer's markers and overlays, by the buffer's index: GNU's
    /// `BUF_MARKERS` and overlay tree.
    chains: HashMap<usize, Chain>,
}
/// One buffer's markers and overlays. A member may since have moved to
/// another buffer or died, or be listed again after it came back.
#[derive(Clone, Default, romacs_snapshot::Snapshot)]
pub(crate) struct Chain {
    members: Vec<usize>,
    /// The length when members that left were last dropped.
    pruned: usize,
}
impl Chain {
    fn prune(&mut self, buffer: Value, objects: &table::Table<Object>) {
        if self.members.len() < 2 * self.pruned.max(32) { return; }
        self.members.retain(|&i| match objects.get(i) {
            Some(Object::Marker(m)) => m.buffer == buffer,
            Some(Object::Overlay(o)) => o.buffer == buffer,
            _ => false,
        });
        self.members.sort_unstable();
        self.members.dedup();
        self.pruned = self.members.len();
    }
}

impl Referrers {
    /// Note OBJECT, at index I, if it names a buffer.
    pub(crate) fn list(&mut self, i: usize, object: &Object) {
        match object {
            Object::Window(_) => self.windows.push(i),
            Object::Marker(m) => { self.attach(m.buffer, i); }
            Object::Overlay(o) => { self.attach(o.buffer, i); }
            _ => {}
        }
    }
    /// List the object at index I in BUFFER's chain, returned.
    fn attach(&mut self, buffer: Value, i: usize) -> Option<&mut Chain> {
        let chain = self.chains.entry(buffer.object_index_if()?).or_default();
        chain.members.push(i);
        Some(chain)
    }
    /// After a collection that moved the heap: each entry at the index TO
    /// gives it, or gone with what died (None).
    pub(crate) fn forward(&mut self, to: impl Fn(usize) -> Option<usize>) {
        self.windows = self.windows.iter().filter_map(|&i| to(i)).collect();
        self.chains = std::mem::take(&mut self.chains).into_iter().filter_map(|(buffer, mut chain)| {
            chain.members = chain.members.iter().filter_map(|&i| to(i)).collect();
            chain.pruned = chain.pruned.min(chain.members.len());
            Some((to(buffer)?, chain))
        }).collect();
    }
    /// After a sweep in place, which frees DEAD in OBJECTS and moves
    /// nothing: every list drops the dead windows, markers, overlays and
    /// buffers, read before they are freed. A dead marker may be in chains
    /// it left, or have left every buffer, so all of them are walked: the
    /// index's size, not the heap's.
    pub(crate) fn forget(&mut self, dead: impl Iterator<Item = usize>, objects: &table::Table<Object>) {
        let gone: HashSet<usize> = dead.filter(|&i| matches!(&objects[i],
            Object::Window(_) | Object::Marker(_) | Object::Overlay(_) | Object::Buffer(_) | Object::ByteBuffer(_))).collect();
        if !gone.is_empty() { self.forward(|i| (!gone.contains(&i)).then_some(i)); }
    }
}

pub(crate) fn detached_marker(bias: romacs_store::Bias) -> Object {
    Object::Marker(Box::new(crate::annotations::Marker {
        buffer: Value::NIL, anchor: None, bias, last_position: 0,
    }))
}

impl Vm {
    /// `ENCODE_FILE` under a UTF-8 `file-name-coding-system`: the host bytes
    /// of the file name VALUE (a raw-byte character as its byte), or None
    /// for another object.
    pub(crate) fn file_name_bytes(&self, value: Value) -> Option<Vec<u8>> {
        let view = self.str_view(value)?;
        if !view.is_multibyte() || view.as_str().is_some() {
            return Some(view.bytes().to_vec());
        }
        let mut out = Vec::with_capacity(view.bytes().len());
        for code in view.chars() {
            if code > lstring::MAX_5_BYTE_CHAR {
                out.push(lstring::low_byte(code));
            } else {
                let mut encoded = [0; 5];
                let n = lstring::char_string(code, &mut encoded);
                out.extend_from_slice(&encoded[..n]);
            }
        }
        Some(out)
    }
    /// The Lisp string of the buffer name NAME.
    pub(crate) fn buffer_name_value(&mut self, name: &str) -> Value {
        self.allocate_object(buffer_name_object(name))
    }
    /// buffer-name: the one string BUFFER keeps as its name, as GNU's
    /// BVAR (name) is, or nil once killed. It is made when the buffer holds
    /// none, or holds one that no longer spells the name: another buffer's,
    /// copied with its store (an indirect buffer's), or one since changed.
    pub(crate) fn buffer_name_of(&mut self, buffer: Value) -> Result<Value> {
        let index = buffer.object_index()?;
        let (name, kept) = match self.object(buffer)? {
            Object::Buffer(b) => (b.state.name.as_deref(), b.per_buffer.name_string()),
            Object::ByteBuffer(b) => (b.state.name.as_deref(), b.per_buffer.name_string()),
            _ => return Err("buffer required".into()),
        };
        let Some(name) = name else { return Ok(Value::NIL) };
        if let Some(kept) = kept && self.str_view(kept).is_some_and(|view| view.bytes == &*buffer_name_bytes(name)) {
            return Ok(kept);
        }
        let name = name.to_owned();
        let made = self.buffer_name_value(&name);
        if let Some(store) = self.per_buffer_mut(index) { store.set_name_string(made); }
        Ok(made)
    }
    /// The model's name for the Lisp string VALUE, or None for another
    /// object.
    pub(crate) fn buffer_name_text(&self, value: Value) -> Option<String> {
        self.str_view(value).map(|view| buffer_name_from_view(&view))
    }
    pub(crate) fn buffer_state(&self, value: Value) -> Result<&bytes::BufferState> {
        Ok(self.text(value)?.state())
    }
    /// A predicate must not make an error string for a non-buffer.
    pub(crate) fn buffer_state_if(&self, value: Value) -> Option<&bytes::BufferState> {
        match self.object_if(value)? {
            Object::Buffer(b) => Some(&b.state),
            Object::ByteBuffer(b) => Some(&b.state),
            _ => None,
        }
    }
    pub(crate) fn live_buffer_value(&self, value: Value) -> bool {
        self.buffer_state_if(value).is_some_and(|s| s.live)
    }
    pub(crate) fn buffer_mark_value(&self, buffer: Value) -> Option<Value> {
        self.per_buffer(buffer.object_index_if()?)?.editor_mark()
    }
    pub(crate) fn buffer_state_mut(&mut self, value: Value) -> Result<&mut bytes::BufferState> {
        let index = value.index(0)?.checked_sub(1).ok_or("buffer required")?;
        self.buffer_state_mut_at(index).ok_or_else(|| "buffer required".into())
    }
    fn buffer_state_mut_at(&mut self, index: usize) -> Option<&mut bytes::BufferState> {
        match self.objects.get_entry_mut(index)? {
            Object::Buffer(b) => Some(&mut b.state),
            Object::ByteBuffer(b) => Some(&mut b.state),
            _ => None,
        }
    }
    /// The published owner identity, as read by the display.
    pub(super) fn busy_buffer_id(&self, buffer: Value) -> Option<u64> {
        let id = self.buffer_state_if(buffer)?.display_id;
        (id != 0).then_some(id)
    }

    /// Whether the buffer with busy id ID (`buffer_id_at`) is live.
    pub(super) fn buffer_with_id_live(&self, id: u64) -> bool {
        self.buffer_order.iter().any(|buffer| {
            self.buffer_state_if(buffer).is_some_and(|state| state.live && state.display_id == id)
        })
    }

    /// Publish an identity on the first parked turn in BUFFER.
    pub(super) fn assign_busy_buffer_id(&mut self, buffer: Value) -> Option<u64> {
        self.buffer_id_at(buffer.object_index_if()?)
    }

    /// The buffer at INDEX's published identity, assigned on first use:
    /// stable across moving collections.
    pub(super) fn buffer_id_at(&mut self, index: usize) -> Option<u64> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let state = self.buffer_state_mut_at(index)?;
        if state.display_id == 0 { state.display_id = NEXT.fetch_add(1, Ordering::Relaxed); }
        Some(state.display_id)
    }

    /// BUFFER's point as a character position, multibyte or unibyte.
    pub(crate) fn buffer_point_position(&self, buffer: Value) -> Result<i64> {
        self.text(buffer)?.pt()
    }
    pub(crate) fn require_live_buffer(&self, value: Value) -> Result<()> {
        if self.buffer_state(value)?.live { Ok(()) }
        else { Err("Selecting deleted buffer".into()) }
    }
    /// The slot registering the buffer named NAME (`#:vm2-buffer:NAME`),
    /// None when no buffer was ever named so: a lookup makes nothing.
    pub(crate) fn buffer_name_slot(&self, name: &str) -> Option<usize> {
        with_buffer_key(name, |key| self.names.get(key).copied())
    }
    /// The slot registering the buffer named NAME, made if need be.
    pub(crate) fn buffer_name_slot_made(&mut self, name: &str) -> usize {
        with_buffer_key(name, |key| self.slot(key))
    }
    /// The live buffer named NAME. A lookup makes nothing, as GNU's: a name
    /// no buffer ever had has no slot, and answers None.
    pub(crate) fn named_buffer(&self, name: &str) -> Option<Value> {
        let slot = self.buffer_name_slot(name)?;
        self.buffer_at(slot)
    }
    /// The live buffer SLOT registers under its name.
    fn buffer_at(&self, slot: usize) -> Option<Value> {
        let value = self.var(slot);
        let state = self.buffer_state_if(value)?;
        (state.live && state.name_slot == Some(slot)).then_some(value)
    }
    /// `Fget_buffer_create`: the live buffer named NAME, else a new empty
    /// one so named, and whether it is new; the name is looked up once.
    pub(crate) fn get_or_make_buffer(&mut self, name: String) -> Result<(Value, bool)> {
        if name.is_empty() { return Err("empty buffer name".into()); }
        let slot = self.buffer_name_slot_made(&name);
        if let Some(value) = self.buffer_at(slot) { return Ok((value, false)); }
        Ok((self.register_buffer(Text::empty().into(), name, slot)?, true))
    }
    pub(crate) fn create_named_buffer(&mut self, name: &str, unique: bool) -> Result<Value> {
        let mut actual = name.to_owned();
        let mut suffix = 2;
        while let Some(value) = self.named_buffer(&actual) {
            if !unique { return Ok(value); }
            actual = format!("{name}<{suffix}>");
            suffix += 1;
        }
        self.make_buffer(actual)
    }
    /// A new empty buffer named NAME, which no live buffer has.
    fn make_buffer(&mut self, name: String) -> Result<Value> {
        if name.is_empty() { return Err("empty buffer name".into()); }
        let slot = self.buffer_name_slot_made(&name);
        self.register_buffer(Text::empty().into(), name, slot)
    }
    /// A new live buffer of BUFFER's storage named NAME, which no live
    /// buffer has, registered at SLOT (`buffer_name_slot_made`): standard
    /// case tables, the current buffer's directory, at the end of the
    /// buffer list.
    pub(crate) fn register_buffer(&mut self, mut buffer: crate::annotations::AnnotatedBuffer, name: String, slot: usize) -> Result<Value> {
        let space = name.starts_with(' ');
        buffer.state.name = Some(name);
        buffer.state.name_slot = Some(slot);
        buffer.case_tables = crate::prim::Leaf::new(self).standard_case_roots().map_err(|fault| {
            let (condition, data) = self.fault(fault);
            self.mutator.propagated_escape = Some(crate::threaded::Escape::Signal(condition, data));
            "Cannot initialize buffer case tables".to_owned()
        })?;
        let indirect = buffer.base != Value::NIL;
        let directory = self.inherited_directory();
        let value = self.allocate_object(Object::Buffer(Box::new(buffer)));
        let index = value.object_index()?;
        let node = self.buffer_order.push_back(value)?;
        self.set_directory_of(index, directory);
        self.set_var(slot, value);
        // Fget_buffer_create: no undo for buffers whose names start with a
        // space. An indirect buffer shares its base's (Bug#18180).
        if !indirect {
            let undo = if space { Value::TRUE } else { Value::NIL };
            self.set_undo_list_of(index, undo);
        }
        self.buffer_state_mut(value)?.order_node = Some(node);
        Ok(value)
    }
    /// GNU's `Vbuffer_alist` order (`buffer_order.rs`), copied out for a reader
    /// that walks it whole.
    pub(crate) fn buffer_order(&self) -> Vec<Value> {
        self.buffer_order.iter().collect()
    }
    /// *scratch* exists from startup in GNU; Romacs makes it on first use, so
    /// until it has been made once, its name counts as taken.
    pub(crate) fn scratch_unmade(&self) -> bool {
        !self.names.contains_key("#:vm2-buffer:*scratch*")
    }
    /// `Frename_buffer`'s renaming: BUFFER (live) is now NAME, keeping its
    /// place in the buffer list.
    /// BUFFER takes NAME; STRING, unless nil, is the string `buffer-name`
    /// then gives (`buffer_name_of`), as `Frename_buffer` keeps its own.
    pub(crate) fn rename_buffer_model(&mut self, buffer: Value, name: &str, string: Value) -> Result<()> {
        let old = self.buffer_state(buffer)?.name.clone().ok_or("buffer has no name")?;
        let old_slot = self.buffer_name_slot_made(&old);
        if self.var(old_slot) == buffer { self.set_var(old_slot, Value::UNBOUND); }
        let slot = self.buffer_name_slot_made(name);
        self.set_var(slot, buffer);
        let state = self.buffer_state_mut(buffer)?;
        state.name = Some(name.to_owned());
        state.name_slot = Some(slot);
        if string != Value::NIL && let Some(store) = self.per_buffer_mut(buffer.object_index()?) {
            store.set_name_string(string);
        }
        self.display_state.version += 1;
        Ok(())
    }
    /// The buffers LEAD, in their order and each once, move to the front of
    /// the buffer list, ahead of the rest in theirs; one not in it is skipped.
    pub(crate) fn lead_buffer_order(&mut self, lead: &[Value]) {
        let mut seen = std::collections::HashSet::new();
        let leaders: Vec<u32> = lead.iter().filter(|b| seen.insert(b.0)).filter_map(|&b| self.order_node(b)).collect();
        for &node in leaders.iter().rev() { self.buffer_order.move_to_front(node); }
    }
    pub(crate) fn order_node(&self, buffer: Value) -> Option<u32> {
        self.buffer_state_if(buffer)?.order_node
    }
    /// buffer.c `other_buffer_safely`, the last defence of `Fkill_buffer` once
    /// `replace-buffer-in-windows` and `other-buffer` (`kill-buffer`'s
    /// phases, `prims/buffer_lifecycle.rs`) have had their say: the first buffer in
    /// list order other than BUFFER that is live, not hidden and not the
    /// minibuffer's, a text buffer when a window will SHOW it, else a new
    /// *scratch*.
    fn other_buffer_safely(&mut self, buffer: Value, show: bool) -> Result<Value> {
        let found = self.buffer_order.iter().find(|&candidate| {
            candidate != buffer
                && (!show || matches!(self.object_if(candidate), Some(Object::Buffer(_))))
                && self.buffer_state_if(candidate).is_some_and(|state| {
                    state.live && state.name.as_deref().is_some_and(|n| !n.starts_with(' '))
                })
                && self.minibuffer_window_buffer() != Some(candidate)
        });
        found.map_or_else(|| self.create_named_buffer("*scratch*", true), Ok)
    }
    /// The heap's windows and each buffer's markers and overlays
    /// (`Vm::referrers`), listed by one walk of the heap when unknown.
    pub(crate) fn referrers(&mut self) -> &Referrers {
        let objects = &self.objects;
        self.referrers.get_or_insert_with(|| {
            let mut referrers = Referrers::default();
            for (i, object) in objects.iter().enumerate() { referrers.list(i, object); }
            referrers
        })
    }
    /// The chain of the buffer at object INDEX as it stands, members that
    /// left it and repeats included, once `referrers` has made the chains.
    pub(crate) fn referrer_chain(&self, index: usize) -> &[usize] {
        self.referrers.as_ref().and_then(|r| r.chains.get(&index)).map_or(&[], |c| &c.members)
    }
    /// The markers and overlays the buffer at object INDEX may hold, each
    /// once, in heap order.
    pub(crate) fn buffer_referrers(&mut self, index: usize) -> Vec<usize> {
        let mut members = self.referrers().chains.get(&index).map(|c| c.members.clone()).unwrap_or_default();
        members.sort_unstable();
        members.dedup();
        members
    }
    /// The marker or overlay at object INDEX is now in BUFFER. A chain twice
    /// as long as when it was last pruned drops the members that left it,
    /// so moving markers between buffers keeps it bounded.
    pub(crate) fn note_referrer(&mut self, buffer: Value, index: usize) {
        let (Some(referrers), objects) = (&mut self.referrers, &self.objects) else { return };
        let Some(chain) = referrers.attach(buffer, index) else { return };
        chain.prune(buffer, objects);
    }
    /// The slots of the variables the buffer at object INDEX has a Lisp
    /// local of, in slot order: its own store's. The tests' view of it;
    /// `Vm::held_local_slots` reads the store directly.
    #[cfg(test)]
    pub(crate) fn local_slots(&self, index: usize) -> Vec<usize> {
        self.per_buffer(index).map_or_else(Vec::new, |b| b.locals().iter().filter_map(|(symbol, _)| symbol.index_if(7).map(|i| i - 1)).collect())
    }
    /// The slots of the variables the buffer at object INDEX holds a local
    /// value of, in slot order: the always local
    /// `enable-multibyte-characters`, its Lisp locals and the per-buffer
    /// built-ins it set. What it holds, not a lookup per built-in: one pass
    /// over its stored per-buffer values into one vector, and a name lookup
    /// and a sort for each of the K it holds.
    pub(crate) fn held_local_slots(&self, index: usize) -> Vec<usize> {
        let mut slots = Vec::with_capacity(8);
        slots.push(self.known_captured(Known::EnableMultibyteCharacters));
        if let Some(b) = self.per_buffer(index) {
            slots.extend(b.locals().iter().filter_map(|(symbol, _)| symbol.index_if(7).map(|i| i - 1)));
            slots.extend(b.set_indices()
                .filter(|&i| !crate::forwarded::PerBuffer::always_local(i))
                .filter_map(|i| self.per_buffer_slot(usize::from(i))));
        }
        slots.sort_unstable();
        slots.dedup();
        slots
    }
    /// The slots of the variables the buffer at object INDEX has a local
    /// binding of, in slot order: what it holds (`Vm::held_local_slots`) and
    /// the per-buffer built-ins local in every buffer.
    pub(crate) fn local_candidates(&mut self, index: usize) -> Vec<usize> {
        let mut slots = self.held_local_slots(index);
        slots.extend(crate::forwarded::always_local_indices().filter_map(|i| self.per_buffer_slot(i)));
        slots.sort_unstable();
        slots.dedup();
        slots
    }
    /// Replace the dying buffer in every window and as the current buffer.
    fn replace_killed_buffer(&mut self, value: Value) -> Result<()> {
        let windows: Vec<Value> = self.referrers().windows.clone().into_iter().filter_map(|i| {
            match &self.objects[i] {
                Object::Window(w) if w.buffer == value => Some(Value::reference(i + 1, 0)),
                _ => None,
            }
        }).collect();
        if self.buffer_cell() == value || !windows.is_empty() {
            let replacement = self.other_buffer_safely(value, !windows.is_empty())?;
            let point = Value::integer(self.text(replacement)?.pt()?)?;
            for window in windows {
                let (pt, start) = (self.window(window)?.point, self.window(window)?.start);
                self.set_marker_object(pt, point, replacement)?;
                self.set_marker_object(start, Value::integer(1)?, replacement)?;
                self.show_in_window(window, replacement)?;
                self.note_buffer_shown(replacement)?;
                let w = self.window_mut(window)?;
                // replace_buffer_in_windows_safely undedicates the window.
                w.dedicated = Value::NIL;
                w.viewport.change_buffer();
                w.vscroll_px = 0;
            }
            if self.buffer_cell() == value {
                self.set_buffer_cell(replacement);
            }
        }
        Ok(())
    }

    fn detach_buffer_referrers(&mut self, value: Value, index: usize) -> Result<()> {
        // A killed buffer's markers keep where they were, as charpos does:
        // read now, while their anchors stand.
        let mut last_positions = std::collections::HashMap::new();
        for i in self.buffer_referrers(index) {
            if matches!(&self.objects[i], Object::Marker(m) if m.buffer == value)
                && let Some(position) = self.marker_position_value(Value::reference(i + 1, 0))?.integer_value() {
                last_positions.insert(i, position);
            }
        }
        self.leave_base(value)?;
        for i in self.buffer_referrers(index) {
            match self.objects.entry_mut(i) {
                Object::Marker(m) if m.buffer == value => {
                    m.buffer = Value::NIL;
                    m.anchor = None;
                    if let Some(&position) = last_positions.get(&i) { m.last_position = position; }
                }
                Object::Overlay(o) if o.buffer == value => {
                    o.buffer = Value::NIL; o.id = None;
                }
                _ => {}
            }
        }
        if let Some(referrers) = &mut self.referrers { referrers.chains.remove(&index); }
        Ok(())
    }

    pub(crate) fn kill_buffer_model(&mut self, value: Value) -> Result<()> {
        if !self.buffer_state(value)?.live || self.minibuffer_window_buffer() == Some(value) { return Ok(()); }
        self.kill_indirect_buffers(value)?;
        // A live buffer is registered under its name alone (rename_buffer_model).
        if let Some(slot) = self.buffer_state(value)?.name_slot
            && self.var(slot) == value
        {
            self.set_var(slot, Value::UNBOUND);
        }
        self.unlist_buffer(value)?;
        let index = value.object_index()?;
        self.replace_killed_buffer(value)?;
        self.detach_buffer_referrers(value, index)?;
        // GNU kill-buffer resets ordinary locals but retains the visited filename.
        // Reuse the native per-buffer storage without retaining other locals:
        // the buffer's own Lisp locals go with it, and no other's are touched.
        let Some(fields) = self.per_buffer(index) else { unreachable!("live buffer") };
        let kept = &crate::forwarded::LIFECYCLE_PLACES[1..];
        let has_filename = kept.iter().any(|&i| fields.get(i).is_some_and(|v| v != Value::NIL));
        let mut retained = if has_filename { fields.clone() } else { crate::forwarded::PerBuffer::default() };
        retained.retain_locals(kept);
        self.mutator.resolved_buffer = None;
        match self.objects.entry_mut(index) {
            Object::ByteBuffer(b) => {
                let mut state = b.state.clone();
                // HOST(pure): the buffer's own state, not a process
                state.kill();
                **b = bytes::ByteBuffer::empty(state, retained);
            }
            // HOST(pure): the buffer's own state, not a process
            Object::Buffer(b) => b.kill(retained),
            _ => unreachable!("buffer"),
        }
        self.display_state.version += 1;
        Ok(())
    }
    pub(super) fn buffer_text_p(&self) -> bool {
        let current = self.buffer_cell();
        current == Value::NIL || matches!(self.object_if(current), Some(Object::Buffer(_)))
    }
    /// The current buffer's object index: nil makes `*scratch*` current, a
    /// killed buffer signals. Resolved once per value of the slot.
    #[inline]
    pub(super) fn buffer_index(&mut self) -> Result<usize> {
        if let Some((value, index)) = self.mutator.resolved_buffer
            && value == self.buffer_cell()
        {
            #[cfg(any(test, debug_assertions))]
            self.verify_resolved_buffer(value, index);
            return Ok(index);
        }
        self.resolve_buffer()
    }
    #[inline(never)]
    fn resolve_buffer(&mut self) -> Result<usize> {
        #[cfg(test)]
        { self.test_stats.buffer_resolutions += 1; }
        if self.buffer_cell() == Value::NIL {
            let cell_value = self.create_named_buffer("*scratch*", false)?;
            self.set_buffer_cell(cell_value);
        }
        let v = self.buffer_cell();
        self.require_live_buffer(v)?;
        let index = v.object_index()?;
        self.mutator.resolved_buffer = Some((v, index));
        Ok(index)
    }
    /// The record still says what resolving afresh would: a missed drop
    /// (a kill, a moving collection) fails here, in every test build.
    #[cfg(any(test, debug_assertions))]
    fn verify_resolved_buffer(&self, value: Value, index: usize) {
        assert!(value.object_index_if() == Some(index) && self.live_buffer_value(value),
            "the resolved current buffer is stale");
    }
    pub(super) fn ensure_buffer_writable(&mut self) -> Result<()> {
        self.buffer_index()?;
        if self.mutator.change_prepared {
            return Ok(());
        }
        let read_only = self.slot("buffer-read-only");
        let inhibited = self.slot("inhibit-read-only");
        if self.variable_value(read_only)? != Value::NIL
            && self.variable_value(inhibited)? == Value::NIL
        {
            return Err("buffer mutation refused: read-only".into());
        }
        Ok(())
    }

    /// A marker in BUFFER at character POSITION, advancing over text inserted
    /// there with ADVANCES (insertion-type t).
    pub(crate) fn watch_marker(&mut self, buffer: Value, position: i64, advances: bool) -> std::result::Result<Value, Fault> {
        let bias = if advances { romacs_store::Bias::Right } else { romacs_store::Bias::Left };
        let marker = self.allocate_object(detached_marker(bias));
        let position = Value::integer(position).map_err(Fault::Error)?;
        self.set_marker_object(marker, position, buffer).map_err(Fault::Error)?;
        Ok(marker)
    }
    /// MARKER's position, then point it nowhere.
    pub(crate) fn release_marker(&mut self, marker: Value) -> std::result::Result<i64, Fault> {
        let position = self.marker_position_value(marker).map_err(Fault::Error)?.as_integer().map_err(Fault::Error)?;
        self.set_marker_object(marker, Value::NIL, Value::NIL).map_err(Fault::Error)?;
        Ok(position)
    }
    /// The byte offset of character POSITION in BUFFER.
    pub(crate) fn byte_position(&self, buffer: Value, position: i64) -> std::result::Result<ByteOffset, Fault> {
        let offset = CharOffset::from_position(position).ok_or_else(|| Fault::Error("position out of range".into()))?;
        match self.object_if(buffer) {
            Some(Object::Buffer(b)) => b.byte_of_char(offset).map_err(Fault::Error),
            _ => Ok(ByteOffset(offset.0)),
        }
    }
    /// The character position of byte AT in BUFFER.
    pub(crate) fn char_position(&self, buffer: Value, at: ByteOffset) -> std::result::Result<i64, Fault> {
        match self.object_if(buffer) {
            Some(Object::Buffer(b)) => b.char_of_byte(at).map(CharOffset::position).map_err(Fault::Error),
            _ => CharOffset(at.0).checked_position().ok_or_else(|| Fault::Error("position out of range".into())),
        }
    }
}
