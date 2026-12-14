//! Lisp positions are one-based scalars; retained buffer state is byte-canonical.
use crate::{coordinates::*, data::Object, properties::{Key, Plist}, text::Text, *};
mod edit;
mod encoding;
mod names;
mod plan;

use names::with_buffer_key;
pub(crate) use names::{
    buffer_name_bytes, buffer_name_code, buffer_name_from_view, buffer_name_object, buffer_name_shown,
};
#[cfg(test)]
mod model_tests;

/// The objects that name a buffer, by index in `objects` (`Vm::referrers`).
#[derive(Clone, Default, romacs_snapshot::Snapshot)]
pub(crate) struct Referrers {
    /// Every window.
    pub(crate) windows: Vec<usize>,
    /// Each buffer's markers and overlays, by the buffer's index: GNU's
    /// BUF_MARKERS and overlay tree.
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
    pub(crate) fn forget(&mut self, dead: &[u32], objects: &table::Table<Object>) {
        let gone: HashSet<usize> = dead.iter().map(|&i| i as usize).filter(|&i| matches!(&objects[i],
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
    /// ENCODE_FILE under a UTF-8 `file-name-coding-system': the host bytes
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
                out.push((code - lstring::BYTE8_OFFSET) as u8);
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
    /// Fget_buffer_create: the live buffer named NAME, else a new empty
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
        self.set_directory_of(index, directory);
        self.set_var(slot, value);
        // Fget_buffer_create: no undo for buffers whose names start with a
        // space. An indirect buffer shares its base's (Bug#18180).
        if !indirect {
            let undo = if space { Value::TRUE } else { Value::NIL };
            self.set_undo_list_of(index, undo);
        }
        let node = self.buffer_order.push_back(value);
        self.buffer_state_mut(value)?.order_node = Some(node);
        Ok(value)
    }
    /// GNU's Vbuffer_alist order (buffer_order.rs), copied out for a reader
    /// that walks it whole.
    pub(crate) fn buffer_order(&self) -> Vec<Value> {
        self.buffer_order.iter().collect()
    }
    /// *scratch* exists from startup in GNU; Romacs makes it on first use, so
    /// until it has been made once, its name counts as taken.
    pub(crate) fn scratch_unmade(&self) -> bool {
        !self.names.contains_key("#:vm2-buffer:*scratch*")
    }
    /// Frename_buffer's renaming: BUFFER (live) is now NAME, keeping its
    /// place in the buffer list.
    /// BUFFER takes NAME; STRING, unless nil, is the string `buffer-name`
    /// then gives (`buffer_name_of`), as Frename_buffer keeps its own.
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
    /// buffer.c other_buffer_safely, the last defence of Fkill_buffer once
    /// `replace-buffer-in-windows' and `other-buffer' (`kill-buffer''s
    /// phases, prims/buffer_lifecycle.rs) have had their say: the first buffer in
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
        found.map(Ok).unwrap_or_else(|| self.create_named_buffer("*scratch*", true))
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
    /// `enable-multibyte-characters', its Lisp locals and the per-buffer
    /// built-ins it set. What it holds, not a lookup per built-in: one pass
    /// over its stored per-buffer values into one vector, and a name lookup
    /// and a sort for each of the K it holds.
    pub(crate) fn held_local_slots(&self, index: usize) -> Vec<usize> {
        let mut slots = Vec::with_capacity(8);
        slots.push(self.known_captured(Known::EnableMultibyteCharacters));
        if let Some(b) = self.per_buffer(index) {
            slots.extend(b.locals().iter().filter_map(|(symbol, _)| symbol.index_if(7).map(|i| i - 1)));
            slots.extend(b.set_indices().filter(|&i| !self.per_buffer_always_local(i as u16)).filter_map(|i| self.per_buffer_slot(i)));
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
                (w.end_distance, w.end_valid) = (0, false);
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
        let mut retained = if has_filename { fields.clone() } else { Default::default() };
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
}
#[cfg(test)]
mod tests;

fn buffer_object(vm: &Vm, object: Value) -> bool {
    matches!(vm.object_if(object), Some(Object::Buffer(_) | Object::ByteBuffer(_)))
}

/// A text-property primitive's change: an Add or Set plist, one property
/// to Put (an Add that needs no plist), the names to Remove, or a Face
/// combined into each character's `face` (append or prepend,
/// `add-face-text-property`).
pub(crate) enum PropertyEdit { Add(Value), Put(Value, Value), Set(Value), Remove(Vec<Value>), Face { face: Value, append: bool } }

/// What a property primitive will install on OBJECT's characters
/// START..END (buffer positions; 0 for strings).
pub(crate) struct PropertyPlan {
    pub object: Value,
    pub start: i64,
    pub end: i64,
    pub range: std::ops::Range<ByteOffset>,
    /// Where GNU's interval walk starts changing text (the interval its
    /// retry check watches).
    pub first: ByteOffset,
    change: Change,
}

/// A property primitive's validated range: its bytes, its ends as
/// character positions, whether the text is a buffer's, whether it has an
/// interval tree, and whether the range is all of a string.
struct Region { range: std::ops::Range<ByteOffset>, chars: (i64, i64), buffer: bool, has_intervals: bool, whole: bool }

/// How a plan changes OBJECT's properties when installed.  It holds the
/// keys and values alone: what the text has is read when it is installed,
/// so a change costs the runs it touches.
enum Change {
    /// Every interval dropped: a nil plist over a whole string.
    Reset,
    /// `add_properties`: each key takes its value.
    Add(Pairs),
    /// `set_properties`: these pairs and nothing else.
    Set(Pairs),
    /// `remove_properties`.
    Remove(Vec<Key>),
    /// `add_properties` with `TEXT_PROPERTY_APPEND` or `_PREPEND`.
    Face { face: Value, append: bool },
}

/// A plist's pairs.  The one pair of put-text-property is held in place.
enum Pairs { One([(Key, Value); 1]), Many(Vec<(Key, Value)>) }
impl std::ops::Deref for Pairs {
    type Target = [(Key, Value)];
    fn deref(&self) -> &Self::Target {
        match self { Self::One(pair) => pair, Self::Many(pairs) => pairs }
    }
}

impl Vm {
    pub(crate) fn object_prop_runs(&self, object: Value) -> Option<&romacs_store::Runs<romacs_store::PropSet<crate::store_val::StoreVal>>> {
        match self.object_if(object) {
            Some(Object::Buffer(b)) => Some(b.store().props()),
            Some(Object::ByteBuffer(b)) => Some(b.store().props()),
            Some(Object::String(s) | Object::RawString(s)) => Some(s.properties.runs()),
            _ => None,
        }
    }
    fn runs_get_property(&self, object: Value, at: ByteOffset, key: Key) -> Option<Value> {
        self.object_prop_runs(object)?.at(at.0).and_then(|(s, _)| s.get(crate::store_val::store_key(key))).map(|p| self.store_pool.resolve(&p.value))
    }
    fn runs_properties_at(&self, object: Value, at: ByteOffset) -> Vec<(Key, Value)> {
        self.object_prop_runs(object).and_then(|r| r.at(at.0)).map_or_else(Vec::new, |(set, _)| {
            set.props().iter().map(|p| (crate::store_val::key_from_store(p.key), self.store_pool.resolve(&p.value))).collect()
        })
    }
    fn runs_next_change(&self, object: Value, at: ByteOffset, limit: ByteOffset) -> ByteOffset {
        self.object_prop_runs(object).map_or(limit, |r| ByteOffset(r.next_change(at.0, limit.0)))
    }
    fn runs_first_unlike(&self, object: Value, range: std::ops::Range<ByteOffset>, key: Key, value: Option<Value>) -> Option<ByteOffset> {
        if range.is_empty() { return None; }
        let Some(runs) = self.object_prop_runs(object).filter(|r| !r.is_empty()) else { return value.is_some().then_some(range.start); };
        let (sk, pool) = (crate::store_val::store_key(key), &self.store_pool);
        runs.prop_unlike_by(romacs_store::Dir::Forward, range.start.0..range.end.0, sk, |p| p.map(|x| pool.resolve(&x.value)) == value).map(ByteOffset)
    }
}

impl Vm {
    /// The pending change of a property primitive: what textprop.c's
    /// `add_text_properties_1` (Add, Put), `set_text_properties` (Set) and
    /// `Fremove_text_properties` / `Fremove_list_of_text_properties` (Remove)
    /// would do to OBJECT's START..END, or None when GNU returns nil before
    /// touching the buffer. With FORCE, the change hooks have already run
    /// and the plan stands even when nothing differs any more.
    pub(crate) fn property_plan(
        &mut self,
        edit: &PropertyEdit,
        start: Value,
        end: Value,
        object: Value,
        force: bool,
    ) -> std::result::Result<Option<PropertyPlan>, crate::prim::Fault> {
        use crate::prim::Fault;
        let object = if object == Value::NIL {
            self.buffer_index().map_err(Fault::Error)?;
            self.buffer_cell()
        } else {
            object
        };
        // validate_plist comes before the range.
        let plist = match edit {
            PropertyEdit::Add(plist) | PropertyEdit::Set(plist) => self.text_property_pairs(*plist)?,
            _ => Vec::new(),
        };
        let nothing = match edit {
            PropertyEdit::Add(_) => plist.is_empty(),
            PropertyEdit::Remove(names) => names.is_empty(),
            _ => false,
        };
        if nothing && !force { return Ok(None); }
        let Some(region) = self.text_property_region(start, end, object)? else { return Ok(None) };
        self.plan_over_region(edit, &plist, object, &region, force)
    }

    /// The undo entries (BEG END PROP OLD-VALUE) of CHANGE over RANGE of a
    /// buffer, interval by interval in order, as `add_properties`,
    /// `remove_properties` and `set_properties` record them.
    fn property_undo(&self, object: Value, range: std::ops::Range<ByteOffset>, change: &Change) -> std::result::Result<Vec<(i64, i64, Value, Value)>, crate::prim::Fault> {
        let mut undo = Vec::new();
        let mut at = range.start;
        while at < range.end {
            let next = self.runs_next_change(object, at, range.end);
            let (b, e) = (self.char_position(object, at)?, self.char_position(object, next)?);
            let mut record = |key: Key, old: Option<Value>| undo.push((b, e, key.symbol(), old.unwrap_or(Value::NIL)));
            match change {
                Change::Reset => {}
                Change::Add(pairs) => for &(key, value) in pairs.iter() {
                    let before = self.runs_get_property(object, at, key);
                    if before != Some(value) { record(key, before); }
                },
                Change::Remove(keys) => for &key in keys {
                    let before = self.runs_get_property(object, at, key);
                    if before.is_some() { record(key, before); }
                },
                Change::Face { face, .. } => {
                    let before = self.runs_get_property(object, at, Key::FACE);
                    if before != Some(*face) { record(Key::FACE, before); }
                }
                Change::Set(pairs) => {
                    // set_properties: each old property PROPERTIES gives
                    // another value, then each new one the text lacked.
                    let present = self.runs_properties_at(object, at);
                    for &(key, value) in &present {
                        // property_value is Qunbound for a key PROPERTIES lacks.
                        if pairs.property(key) != Some(value) { record(key, Some(value)); }
                    }
                    for &(key, _) in pairs.iter() {
                        if present.property(key).is_none() { record(key, None); }
                    }
                }
            }
            at = next;
        }
        Ok(undo)
    }

    /// The `face` of `add_properties` over RANGE of OBJECT: each interval whose face
    /// is not FACE, with the list that combines them.
    fn combined_faces(&mut self, object: Value, range: std::ops::Range<ByteOffset>, face: Value, append: bool) -> Vec<(std::ops::Range<ByteOffset>, Value)> {
        let mut runs = Vec::new();
        let mut at = range.start;
        while at < range.end {
            let next = self.runs_next_change(object, at, range.end);
            let before = self.runs_get_property(object, at, Key::FACE);
            if before != Some(face) { runs.push((at..next, before)); }
            at = next;
        }
        runs.into_iter().map(|(run, before)| (run, match before {
            None => face,
            Some(old) => self.combined_face(old, face, append),
        })).collect()
    }

    /// modify_text_properties' tail for BUFFER, after its hooks: with HOOKS
    /// (modification hooks not inhibited) deactivate-mark is set; then the
    /// first-change entry and the modification count.
    pub(crate) fn property_modify_tail(&mut self, buffer: Value, hooks: bool) -> std::result::Result<(), crate::prim::Fault> {
        use crate::prim::Fault;
        let current = self.buffer_cell();
        self.set_buffer_cell(buffer);
        let result = (|| -> std::result::Result<(), Fault> {
            if hooks {
                self.mark_deactivated()?;
            }
            if !self.buffer_state(buffer).map_err(Fault::Error)?.modified() {
                self.record_first_change().map_err(Fault::Error)?;
            }
            let index = buffer.object_index().map_err(Fault::Error)?;
            match self.objects.entry_mut(index) {
                Object::Buffer(b) => b.state.record_change(false),
                Object::ByteBuffer(b) => b.state.record_change(false),
                _ => {}
            }
            Ok(())
        })();
        self.set_buffer_cell(current);
        result
    }

    /// Whether BUFFER keeps undo: its undo list is not t.
    pub(crate) fn keeps_undo(&mut self, buffer: Value) -> std::result::Result<bool, crate::prim::Fault> {
        let index = buffer.object_index().map_err(crate::prim::Fault::Error)?;
        Ok(self.undo_list_of(index) != Value::TRUE)
    }

    /// Install PLAN, recording its undo entries first with UNDO, for a
    /// buffer that keeps undo.
    pub(crate) fn property_install(&mut self, plan: PropertyPlan, undo: bool) -> std::result::Result<(), crate::prim::Fault> {
        use crate::prim::Fault;
        if Self::image_value(plan.object) {
            let (condition, data) = self.read_only_signal(plan.object);
            return Err(Fault::Signal(condition, data));
        }
        let index = plan.object.object_index().map_err(Fault::Error)?;
        if undo {
            let undo = self.property_undo(plan.object, plan.range.clone(), &plan.change)?;
            let current = self.buffer_cell();
            self.set_buffer_cell(plan.object);
            let result = undo.iter().try_for_each(|(beg, end, prop, value)| {
                self.record_property_change(*beg, *end, *prop, *value).map_err(Fault::Error)
            });
            self.set_buffer_cell(current);
            result?;
        }
        let faces = match plan.change {
            Change::Face { face, append } => self.combined_faces(plan.object, plan.range.clone(), face, append),
            _ => Vec::new(),
        };
        let (change, range) = (plan.change, plan.range);
        if let Object::Bytes(bytes) = self.objects.entry_mut(index) {
            let string = Box::new(data::LispString::from_bytes(bytes.clone(), false));
            *self.objects.entry_mut(index) = if string.is_utf8() { Object::String(string) } else { Object::RawString(string) };
        }
        let is_buffer = matches!(self.objects.get(index), Some(Object::Buffer(_) | Object::ByteBuffer(_)));
        self.install_property_change(index, change, range, faces);
        if is_buffer {
            self.display_state.version += 1;
        } else {
            self.display_state.string_writes += 1;
        }
        Ok(())
    }

    fn install_property_change(
        &mut self,
        index: usize,
        change: Change,
        range: std::ops::Range<ByteOffset>,
        faces: Vec<(std::ops::Range<ByteOffset>, Value)>,
    ) {
        use crate::store_val::{StoreVal, store_key};
        use romacs_store::{PropSet, Typed};
        let bytes = range.start.0..range.end.0;
        match change {
            Change::Reset => match self.objects.entry_mut(index) {
                Object::Buffer(b) => b.prop_reset(),
                Object::ByteBuffer(b) => b.store_mut().reset_props(),
                Object::String(s) | Object::RawString(s) => s.properties.reset(),
                _ => unreachable!(),
            },
            Change::Add(pairs) => {
                let uninterned = pairs.iter().any(|&(k, _)| self.is_uninterned_key(k));
                let mut one = [(romacs_store::Key(0), StoreVal::Nil, Typed::None)];
                let mut many = Vec::new();
                let slice: &[_] = if let [(k, v)] = &*pairs {
                    one[0] = (store_key(*k), self.intern_store_val(*v), Typed::None);
                    &one
                } else {
                    many.extend(pairs.iter().map(|&(k, v)| (store_key(k), self.intern_store_val(v), Typed::None)));
                    &many
                };
                self.apply_prop_put(index, bytes, slice, uninterned);
            }
            Change::Remove(keys) => self.apply_prop_remove(index, bytes, &keys),
            Change::Face { .. } => {
                let fk = store_key(Key::FACE);
                let sv_faces: Vec<_> = faces.into_iter().map(|(r, f)| (r.start.0..r.end.0, self.intern_store_val(f))).collect();
                for (r, f) in sv_faces {
                    self.apply_prop_put(index, r, &[(fk, f, Typed::None)], false);
                }
            }
            Change::Set(pairs) => {
                let uninterned = pairs.iter().any(|&(k, _)| self.is_uninterned_key(k));
                let store_pairs: Vec<_> = pairs.iter().map(|&(k, v)| (store_key(k), self.intern_store_val(v), Typed::None)).collect();
                let set = PropSet::from_pairs(&store_pairs);
                match self.objects.entry_mut(index) {
                    Object::Buffer(b) => { b.prop_set(bytes, set, uninterned); }
                    Object::ByteBuffer(b) => b.prop_set(bytes, set, uninterned),
                    Object::String(s) | Object::RawString(s) => {
                        let len = s.bytes().len();
                        s.properties.set_props(len, bytes, set, uninterned);
                    }
                    _ => unreachable!(),
                }
            }
        }
    }

    fn apply_prop_remove(&mut self, index: usize, bytes: std::ops::Range<usize>, keys: &[Key]) {
        use crate::store_val::store_key;
        let mut one = [romacs_store::Key(0)];
        let mut many = Vec::new();
        let slice: &[_] = if let [k] = keys {
            one[0] = store_key(*k);
            &one
        } else {
            many.extend(keys.iter().map(|&k| store_key(k)));
            &many
        };
        match self.objects.entry_mut(index) {
            Object::Buffer(b) => { b.prop_remove(bytes, slice); }
            Object::ByteBuffer(b) => b.prop_remove(bytes, slice),
            Object::String(s) | Object::RawString(s) => s.properties.remove_keys(bytes, slice),
            _ => unreachable!(),
        }
    }

    fn apply_prop_put(
        &mut self,
        index: usize,
        bytes: std::ops::Range<usize>,
        pairs: &[(romacs_store::Key, crate::store_val::StoreVal, romacs_store::Typed)],
        uninterned: bool,
    ) {
        match self.objects.entry_mut(index) {
            Object::Buffer(b) => { b.prop_put(bytes, pairs, uninterned); }
            Object::ByteBuffer(b) => b.prop_put(bytes, pairs, uninterned),
            Object::String(s) | Object::RawString(s) => {
                let len = s.bytes().len();
                s.properties.put_pairs(len, bytes, pairs, uninterned);
            }
            _ => unreachable!(),
        }
    }

    /// The whole of a property change that runs no Lisp: HOOKS says whether
    /// modification hooks were not inhibited (none being set), UNDO whether
    /// a buffer keeps undo.
    pub(crate) fn property_apply(&mut self, plan: PropertyPlan, hooks: bool, undo: bool) -> std::result::Result<(), crate::prim::Fault> {
        if buffer_object(self, plan.object) { self.property_modify_tail(plan.object, hooks)?; }
        self.property_install(plan, undo)
    }

    /// A property edit on a string, which has no change hooks.
    pub(crate) fn property_edit_now(&mut self, edit: &PropertyEdit, start: Value, end: Value, object: Value) -> crate::prim::Out {
        match self.property_plan(edit, start, end, object, false)? {
            Some(plan) => {
                let undo = buffer_object(self, plan.object) && self.keeps_undo(plan.object)?;
                self.property_apply(plan, false, undo)?;
                Ok(Value::TRUE)
            }
            None => Ok(Value::NIL),
        }
    }

    /// A marker in BUFFER at character POSITION, advancing over text inserted
    /// there with ADVANCES (insertion-type t).
    pub(crate) fn watch_marker(&mut self, buffer: Value, position: i64, advances: bool) -> std::result::Result<Value, crate::prim::Fault> {
        let bias = if advances { romacs_store::Bias::Right } else { romacs_store::Bias::Left };
        let marker = self.allocate_object(detached_marker(bias));
        let position = Value::integer(position).map_err(crate::prim::Fault::Error)?;
        self.set_marker_object(marker, position, buffer).map_err(crate::prim::Fault::Error)?;
        Ok(marker)
    }
    /// MARKER's position, then point it nowhere.
    pub(crate) fn release_marker(&mut self, marker: Value) -> std::result::Result<i64, crate::prim::Fault> {
        use crate::prim::Fault;
        let position = self.marker_position_value(marker).map_err(Fault::Error)?.as_integer().map_err(Fault::Error)?;
        self.set_marker_object(marker, Value::NIL, Value::NIL).map_err(Fault::Error)?;
        Ok(position)
    }
    /// The byte offset of character POSITION in BUFFER.
    pub(crate) fn byte_position(&self, buffer: Value, position: i64) -> std::result::Result<ByteOffset, crate::prim::Fault> {
        let index = usize::try_from(position - 1).map_err(|_| crate::prim::Fault::Error("position out of range".into()))?;
        match self.object_if(buffer) {
            Some(Object::Buffer(b)) => b.byte_of_char(CharOffset(index)).map_err(|e| crate::prim::Fault::Error(e.to_string())),
            _ => Ok(ByteOffset(index)),
        }
    }
    /// The character position of byte AT in BUFFER.
    pub(crate) fn char_position(&self, buffer: Value, at: ByteOffset) -> std::result::Result<i64, crate::prim::Fault> {
        match self.object_if(buffer) {
            Some(Object::Buffer(b)) => Ok(b.char_of_byte(at).map_err(|e| crate::prim::Fault::Error(e.to_string()))?.0 as i64 + 1),
            _ => Ok(at.0 as i64 + 1),
        }
    }

    /// The run of BUFFER's properties at AT: where it ends, and its
    /// properties as a plist (symbols and values, traced once returned).
    pub(crate) fn property_run_at(&mut self, buffer: Value, at: ByteOffset) -> std::result::Result<(ByteOffset, Value), crate::prim::Fault> {
        use crate::prim::Fault;
        let end = ByteOffset(self.text(buffer).map_err(Fault::Error)?.len_bytes());
        let run_end = if at < end { self.runs_next_change(buffer, at, end) } else { end };
        let items: Vec<Value> = self.runs_properties_at(buffer, at).into_iter().flat_map(|(key, value)| [key.symbol(), value]).collect();
        Ok((run_end, self.list_value(&items)))
    }

    /// add_properties' face combination: a list (other than an anonymous
    /// face, which starts with a keyword) gains FACE in front or, copied, at
    /// the end; a single face becomes a two-element list.
    fn combined_face(&mut self, old: Value, face: Value, append: bool) -> Value {
        let cons = |vm: &mut Self, car, cdr| vm.alloc_cons(car, cdr);
        let anonymous = self.cons_pair(old).ok().is_some_and(|(head, _)| {
            head.index_if(7).and_then(|n| n.checked_sub(1)).and_then(|n| self.symbol_names.get(n)).is_some_and(|n| n.starts_with(':'))
        });
        if self.cons_pair(old).is_ok() && !anonymous {
            if !append { return cons(self, face, old); }
            let items = self.list_values(old).unwrap_or_default();
            let tail = cons(self, face, Value::NIL);
            return items.into_iter().rev().fold(tail, |rest, item| cons(self, item, rest));
        }
        let tail = cons(self, if append { face } else { old }, Value::NIL);
        cons(self, if append { old } else { face }, tail)
    }

    /// verify_interval_modification's hooks: the distinct `modification-hooks'
    /// values of the characters in RANGE of BUFFER, in order.
    pub(crate) fn modification_hooks_in(&mut self, buffer: Value, range: std::ops::Range<ByteOffset>) -> std::result::Result<Vec<Value>, crate::prim::Fault> {
        if self.textget_nowhere(buffer, &[Key::MODIFICATION_HOOKS]) { return Ok(Vec::new()); }
        let runs = self.property_runs(buffer, range, &[Key::MODIFICATION_HOOKS]);
        let current = self.buffer_cell();
        self.set_buffer_cell(buffer);
        let mut hooks = Vec::new();
        let result = runs.iter().try_for_each(|(_, plist)| {
            let value = self.text_property_in(plist, Key::MODIFICATION_HOOKS)?;
            if value != Value::NIL && hooks.last() != Some(&value) { hooks.push(value); }
            Ok(())
        });
        self.set_buffer_cell(current);
        result.map(|()| hooks)
    }

    fn text_property_pairs(
        &self,
        plist: Value,
    ) -> std::result::Result<Vec<(Value, Value)>, crate::prim::Fault> {
        use crate::prim::Fault;
        if plist == Value::NIL {
            return Ok(vec![]);
        }
        if self.cons_pair(plist).is_err() {
            return Ok(vec![(plist, Value::NIL)]);
        }
        let mut pairs = Vec::new();
        let mut tail = plist;
        let mut seen = HashSet::default();
        while let Ok((key, rest)) = self.cons_pair(tail) {
            if !seen.insert(tail.0) {
                return Err(Fault::Circular(plist));
            }
            let (value, next) = self
                .cons_pair(rest)
                .map_err(|_| Fault::Error("Odd length text property list".into()))?;
            pairs.push((key, value));
            tail = next;
        }
        Ok(pairs)
    }

    /// The name of KEY's symbol when the initial obarray holds it: what a
    /// format that writes keys by name can read back as the same key.
    pub(crate) fn property_key_name(&self, key: Key) -> Option<&str> {
        let symbol = key.symbol();
        if symbol == Value::NIL {
            return Some("nil");
        }
        if symbol == Value::TRUE {
            return Some("t");
        }
        let slot = symbol.index_if(7)?.checked_sub(1)?;
        let name = self.symbol_names.get(slot)?;
        (self.names.get(name) == Some(&slot)).then_some(name.as_str())
    }

    /// The key of the initial obarray's symbol NAME, if there is one: no
    /// text has a property under a name never interned.
    pub(crate) fn property_key(&self, name: &str) -> Option<Key> {
        match name {
            "nil" => Key::of(Value::NIL),
            "t" => Key::of(Value::TRUE),
            _ => self.names.get(name).and_then(|&slot| Key::of(Value::reference(slot + 1, 7))),
        }
    }

    /// The key of the symbol NAME, interned if need be.
    pub(crate) fn intern_property_key(&mut self, name: &str) -> Key {
        Key::of(self.property_key_symbol(name)).expect("a symbol")
    }

    /// A property's key: its symbol.  GNU takes any object (VM2-FR5-3).
    fn text_property_key(&self, key: Value) -> std::result::Result<Key, crate::prim::Fault> {
        Key::of(key).ok_or_else(|| crate::prim::Fault::Error("text property keys other than symbols are not implemented".into()))
    }

    pub(super) fn text_property_position(
        &self,
        value: Value,
    ) -> std::result::Result<i64, crate::prim::Fault> {
        if let Some(number) = value.integer_value() {
            return Ok(number);
        }
        if let Some(Object::Bignum(number)) = self.object_if(value) {
            return Ok(if number.sign() == num_bigint::Sign::Minus {
                Value::MIN_FIXNUM
            } else {
                Value::MAX_FIXNUM
            });
        }
        if matches!(self.object_if(value), Some(Object::Marker(_))) {
            return self
                .marker_position_value(value)
                .map_err(crate::prim::Fault::Error)?
                .integer_value()
                .ok_or_else(|| crate::prim::Fault::Error("Marker does not point anywhere".into()));
        }
        Err(crate::prim::Fault::Wrong("integer-or-marker-p", value))
    }

    fn text_property_region(
        &self,
        start: Value,
        end: Value,
        object: Value,
    ) -> std::result::Result<Option<Region>, crate::prim::Fault> {
        use crate::prim::Fault;
        // CHECK_STRING_OR_BUFFER comes before the positions.
        let text = self.object_if(object);
        let string = if matches!(text, Some(Object::Buffer(_) | Object::ByteBuffer(_))) { None } else {
            Some(self.str_view(object).ok_or_else(|| Fault::Wrong("buffer-or-string-p", object))?)
        };
        let (a, z) = (
            self.text_property_position(start)?,
            self.text_property_position(end)?,
        );
        if a == z {
            return Ok(None);
        }
        let (a, z) = (a.min(z), a.max(z));
        let range_error = || Fault::Range(start, end);
        let (range, has_intervals, whole) = if let Some(string) = string {
            if a < 0 || z as u64 > string.len() as u64 {
                return Err(range_error());
            }
            let offset = |index| {
                ByteOffset(if string.is_multibyte() {
                    string
                        .chars()
                        .take(index)
                        .map(|code| crate::lstring::char_string(code, &mut [0; 5]))
                        .sum()
                } else {
                    index
                })
            };
            let range = offset(a as usize)..offset(z as usize);
            let has = matches!(text, Some(Object::String(s) | Object::RawString(s)) if s.properties.has_intervals());
            let whole = range.start.0 == 0 && range.end.0 == string.bytes().len();
            (range, has, whole)
        } else {
            if a < 1 {
                return Err(range_error());
            }
            match text {
                Some(Object::Buffer(buffer)) => {
                    let a = buffer
                        .byte_of_char(CharOffset(a as usize - 1))
                        .map_err(|_| range_error())?;
                    let z = buffer
                        .byte_of_char(CharOffset(z as usize - 1))
                        .map_err(|_| range_error())?;
                    if a < buffer.accessible().start || z > buffer.accessible().end {
                        return Err(range_error());
                    }
                    (a..z, buffer.has_intervals(), false)
                }
                Some(Object::ByteBuffer(buffer)) => {
                    let range = ByteOffset(a as usize - 1)..ByteOffset(z as usize - 1);
                    if range.start < buffer.restriction.start || range.end > buffer.restriction.end
                    {
                        return Err(range_error());
                    }
                    (range, buffer.has_intervals(), false)
                }
                _ => unreachable!(),
            }
        };
        Ok(Some(Region { range, chars: (a, z), buffer: string.is_none(), has_intervals, whole }))
    }

    pub(crate) fn text_property_find(
        &self,
        list: Value,
        matches: impl Fn(Value) -> bool,
    ) -> std::result::Result<Option<Value>, crate::prim::Fault> {
        let mut tail = list;
        let mut walk = annotations::TailWalk::new(list);
        // A tail that is no cons ends the walk; testing the tag first spares
        // the error `cons_pair' would format for it.
        while tail.index_if(3).is_some() && let Ok((value, next)) = self.cons_pair(tail) {
            if matches(value) {
                return Ok(Some(value));
            }
            tail = next;
            if walk.cycle(tail) {
                return Err(crate::prim::Fault::Circular(list));
            }
        }
        if tail != Value::NIL {
            return Err(crate::prim::Fault::Wrong("listp", list));
        }
        Ok(None)
    }

    /// textget over one character's properties PLIST (`char_properties'):
    /// the property itself, else its category's, an alias's, or the default.
    pub(crate) fn text_property_in(
        &mut self,
        plist: &[(Key, Value)],
        key: Key,
    ) -> std::result::Result<Value, crate::prim::Fault> {
        use crate::prim::Fault;
        if let Some(value) = plist.property(key) {
            return Ok(value);
        }
        let symbol = key.symbol();
        if let Some(category) = plist.property(Key::CATEGORY)
            && Key::of(category).is_some()
        {
            let value = self.get_property(category, symbol)?;
            if value != Value::NIL {
                return Ok(value);
            }
        }
        let (aliases, defaults) = self.textget_variables();
        if let Some(entry) = self.text_property_find(aliases, |entry| {
            entry.index_if(3).is_some() && self.cons_pair(entry).is_ok_and(|(key, _)| key == symbol)
        })? {
            let (_, mut tail) = self.cons_pair(entry).map_err(Fault::Error)?;
            let mut walk = annotations::TailWalk::new(tail);
            while tail.index_if(3).is_some() && let Ok((alias, next)) = self.cons_pair(tail) {
                // GNU aliases consult the direct plist, never the category.
                if let Some(value) = Key::of(alias).and_then(|alias| plist.property(alias))
                    && value != Value::NIL
                {
                    return Ok(value);
                }
                tail = next;
                if walk.cycle(tail) {
                    return Err(Fault::Circular(tail));
                }
            }
        }
        Ok(self.plist_lookup(defaults, symbol))
    }

    /// The properties of BUFFER's character at AT, newest first.
    pub(crate) fn char_properties(&self, buffer: Value, at: ByteOffset) -> Vec<(Key, Value)> {
        self.runs_properties_at(buffer, at)
    }

    /// The property runs of BUFFER over RANGE as `text_property_in' sees
    /// PROPERTIES: each run's start and its characters' values of the keys
    /// that textget reads for them, so a run ends only where one could change.
    pub(crate) fn property_runs(
        &mut self,
        buffer: Value,
        range: std::ops::Range<ByteOffset>,
        properties: &[Key],
    ) -> Vec<(ByteOffset, Vec<(Key, Value)>)> {
        let keys = self.textget_keys(properties);
        let Some(runs) = self.object_prop_runs(buffer) else { return Vec::new() };
        let pool = &self.store_pool;
        match &keys {
            Some(keys) => {
                let mut out = Vec::new();
                let mut at = range.start.0;
                while at < range.end.0 {
                    let next = keys.iter().fold(range.end.0, |lim, &k| {
                        lim.min(runs.single_prop_change(romacs_store::Dir::Forward, at, lim, crate::store_val::store_key(k)).0)
                    });
                    let pairs = runs.at(at).map_or_else(Vec::new, |(set, _)| {
                        keys.iter().filter_map(|&k| set.get(crate::store_val::store_key(k)).map(|p| (k, pool.resolve(&p.value)))).collect()
                    });
                    out.push((ByteOffset(at), pairs));
                    at = next;
                }
                out
            }
            None => runs
                .iter(range.start.0..range.end.0)
                .map(|(r, set)| {
                    let pairs = set.props().iter().map(|p| (crate::store_val::key_from_store(p.key), pool.resolve(&p.value))).collect();
                    (ByteOffset(r.start), pairs)
                })
                .collect(),
        }
    }

    /// The keys `text_property_in' reads for PROPERTIES: each, `category',
    /// and their `char-property-alias-alist' aliases.  None, meaning every
    /// key, when that list is malformed, so its error surfaces as before.
    fn textget_keys(&self, properties: &[Key]) -> Option<Vec<Key>> {
        let aliases = self.textget_variables().0;
        let mut keys = vec![Key::CATEGORY];
        for &property in properties {
            keys.push(property);
            let entry = self.text_property_find(aliases, |entry| entry.index_if(3).is_some() && self.cons_pair(entry).is_ok_and(|(key, _)| key == property.symbol())).ok()?;
            let Some(entry) = entry else { continue };
            let (_, mut tail) = self.cons_pair(entry).ok()?;
            let mut walk = annotations::TailWalk::new(tail);
            while tail.index_if(3).is_some() && let Ok((alias, next)) = self.cons_pair(tail) {
                keys.extend(Key::of(alias));
                tail = next;
                if walk.cycle(tail) {
                    return None;
                }
            }
        }
        Some(keys)
    }

    /// Whether textget reads nil for each of PROPERTIES at every character
    /// of BUFFER: the text has none of them, nor `category`, nor one of
    /// their aliases, and no default gives one.  One look at the text's
    /// keys, whatever its runs; false when in doubt.
    fn textget_nowhere(&self, buffer: Value, properties: &[Key]) -> bool {
        let (aliases, defaults) = self.textget_variables();
        let has_key = |k: Key| self.object_prop_runs(buffer).is_some_and(|r| r.has_prop_key(crate::store_val::store_key(k)));
        if has_key(Key::CATEGORY) || properties.iter().any(|&property| has_key(property)) { return false; }
        // Without an alias or a default, the text's own keys were all there
        // is to ask.
        if aliases == Value::NIL && defaults == Value::NIL { return true; }
        properties.iter().all(|&property| {
            if self.plist_lookup(defaults, property.symbol()) != Value::NIL { return false; }
            let Ok(entry) = self.text_property_find(aliases, |entry| entry.index_if(3).is_some() && self.cons_pair(entry).is_ok_and(|(key, _)| key == property.symbol())) else { return false };
            let Some(Ok((_, mut tail))) = entry.map(|entry| self.cons_pair(entry)) else { return entry.is_none() };
            let mut walk = annotations::TailWalk::new(tail);
            while tail.index_if(3).is_some() && let Ok((alias, next)) = self.cons_pair(tail) {
                if Key::of(alias).is_some_and(has_key) { return false; }
                tail = next;
                if walk.cycle(tail) { return false; }
            }
            true
        })
    }

    /// Whether BUFFER's text has an interval tree (verify_interval_modification
    /// checks nothing without one).
    pub(crate) fn buffer_has_intervals(&self, buffer: Value) -> bool {
        match self.object_if(buffer) {
            Some(Object::Buffer(b)) => b.has_intervals(),
            Some(Object::ByteBuffer(b)) => b.has_intervals(),
            _ => false,
        }
    }

    pub(crate) fn text_property_signal(&mut self, name: &str, data: &[Value]) -> crate::prim::Fault {
        let symbol = Value::reference(self.slot(name) + 1, 7);
        crate::prim::Fault::Signal(symbol, self.list_value(data))
    }

    /// prepare_to_modify_buffer's read-only checks over RANGE of buffer
    /// OBJECT (verify_interval_modification's text-read-only, and
    /// buffer-read-only).
    pub(crate) fn check_text_property_edit(
        &mut self,
        object: Value,
        range: std::ops::Range<ByteOffset>,
    ) -> std::result::Result<(), crate::prim::Fault> {
        let slot = self.known_slot(Known::BufferReadOnly);
        let read_only = self.change_value(slot)?;
        self.check_text_edit(object, range, read_only)
    }

    /// `check_text_property_edit' given `buffer-read-only', which the
    /// caller has read.
    pub(crate) fn check_text_edit(
        &mut self,
        object: Value,
        range: std::ops::Range<ByteOffset>,
        read_only: Value,
    ) -> std::result::Result<(), crate::prim::Fault> {
        // No character reads either property: the buffer's own state decides.
        let nowhere = self.textget_nowhere(object, &[Key::READ_ONLY, Key::INHIBIT_READ_ONLY]);
        if nowhere && read_only == Value::NIL { return Ok(()); }
        let slot = self.known_slot(Known::InhibitReadOnly);
        let inhibit = self.change_value(slot)?;
        let read_only = read_only != Value::NIL && inhibit == Value::NIL;
        if nowhere {
            return if read_only { Err(self.text_property_signal("buffer-read-only", &[object])) } else { Ok(()) };
        }
        let runs = self.property_runs(object, range.clone(), &[Key::READ_ONLY, Key::INHIBIT_READ_ONLY]);
        let first = self.char_properties(object, range.start);
        if read_only && self.text_property_in(&first, Key::INHIBIT_READ_ONLY)? == Value::NIL {
            return Err(self.text_property_signal("buffer-read-only", &[object]));
        }
        let selective = self.cons_pair(inhibit).is_ok();
        let ignore = inhibit != Value::NIL && !selective;
        for (_, plist) in &runs {
            let value = self.text_property_in(plist, Key::READ_ONLY)?;
            let express = self.text_property_in(plist, Key::INHIBIT_READ_ONLY)?
                != Value::NIL
                || (value != Value::NIL
                    && selective
                    && self
                        .text_property_find(inhibit, |item| item == value)?
                        .is_some());
            if value != Value::NIL && !ignore && !express {
                let data = if self.str_view(value).is_some() {
                    vec![value]
                } else {
                    vec![]
                };
                return Err(self.text_property_signal("text-read-only", &data));
            }
            if read_only && !express {
                return Err(self.text_property_signal("buffer-read-only", &[object]));
            }
        }
        Ok(())
    }
}
