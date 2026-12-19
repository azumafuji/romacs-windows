//! Which built-ins are local in each buffer, what a buffer owns and
//! which of its values the collector visits.

use super::{C_VARIABLES, Kind, LocalVars, PerBuffer, VisitedModtime};
use crate::{Value, data::Object, table::Table, variable_runtime::LocalEntry};

/// The per-buffer built-ins GNU gives no `local_flags` bit (`PER_BUFFER_IDX`
/// -1): local in every buffer, so `PER_BUFFER_VALUE_P` holds for them always.
const ALWAYS_LOCAL_NAMES: &[&str] = &["buffer-invisibility-spec", "default-directory", "buffer-file-name",
    "buffer-file-truename", "buffer-read-only", "buffer-file-format", "local-minor-modes", "major-mode", "mode-name",
    "mark-active", "buffer-undo-list", "buffer-auto-save-file-name", "buffer-backed-up", "buffer-saved-size",
    "point-before-scroll", "buffer-auto-save-file-format", "buffer-display-count", "buffer-display-time"];

/// Whether the per-buffer built-in at each forwarded index is always local:
/// a function of `C_VARIABLES` alone, in `Forwarded::buffer_vars`' order.
pub(super) static ALWAYS_LOCAL: std::sync::LazyLock<Vec<bool>> = std::sync::LazyLock::new(|| {
    C_VARIABLES.iter().filter(|var| matches!(var.kind, Kind::PerBuffer { .. }))
        .map(|var| ALWAYS_LOCAL_NAMES.contains(&var.name)).collect()
});

/// The forwarded indices of the per-buffer built-ins local in every buffer.
pub(crate) fn always_local_indices() -> impl Iterator<Item = usize> {
    ALWAYS_LOCAL.iter().enumerate().filter_map(|(i, &always)| always.then_some(i))
}

/// The always-local places every `kill-all-local-variables` resets to their
/// defaults (`reset_buffer_local_variables`, buffer.c:1148-1163).
pub(super) const RESET_PLACES: [u16; 3] = [
    buffer_place("major-mode"),
    buffer_place("mode-name"),
    buffer_place("buffer-invisibility-spec"),
];

pub(super) const FILE_NAME: u16 = buffer_place("buffer-file-name");
pub(super) const FILE_TRUENAME: u16 = buffer_place("buffer-file-truename");

/// The directory a buffer inherits and the file names retained on kill.
pub(crate) const LIFECYCLE_PLACES: [u16; 3] = [
    buffer_place("default-directory"), FILE_NAME, FILE_TRUENAME,
];

/// Local bindings cleared when a buffer stops visiting its file.
pub(super) const VISIT_PLACES: [u16; 4] = [
    FILE_NAME, FILE_TRUENAME, buffer_place("buffer-read-only"), buffer_place("buffer-file-format"),
];

/// The forwarded place of `buffer-undo-list`, which every edit reads.
pub(crate) const UNDO_LIST_PLACE: u16 = buffer_place("buffer-undo-list");

/// The forwarded place of the per-buffer built-in NAME: its rank among
/// `C_VARIABLES`' per-buffer entries, as `Forwarded::lookup` gives it.
const fn buffer_place(name: &str) -> u16 {
    let (mut i, mut place) = (0, 0);
    while i < C_VARIABLES.len() {
        if let Kind::PerBuffer { .. } = C_VARIABLES[i].kind {
            if bytes_eq(C_VARIABLES[i].name.as_bytes(), name.as_bytes()) { return place; }
            place += 1;
        }
        i += 1;
    }
    panic!("not a per-buffer built-in")
}

const fn bytes_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() { return false; }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] { return false; }
        i += 1;
    }
    true
}

/// The names of the per-buffer built-ins local in every buffer.
pub(crate) fn always_local_names() -> &'static [&'static str] {
    ALWAYS_LOCAL_NAMES
}

impl Table<Object> {
    pub(crate) fn per_buffer(&self, buffer: usize) -> Option<&PerBuffer> {
        match self.get(buffer)? {
            Object::Buffer(b) => Some(&b.per_buffer),
            Object::ByteBuffer(b) => Some(&b.per_buffer),
            _ => None,
        }
    }
    pub(crate) fn per_buffer_mut(&mut self, buffer: usize) -> Option<&mut PerBuffer> {
        PerBuffer::of_mut(self.get_entry_mut(buffer)?)
    }

    /// The local value in BUFFER, including UNBOUND for a void local.
    #[inline]
    pub(crate) fn local_here(&self, buffer: usize, slot: usize) -> Option<Value> {
        self.per_buffer(buffer)?.locals.get(Value::reference(slot + 1, 7))
    }
    /// Where SLOT is bound (Ok) or would be inserted (Err). A position
    /// holds until the buffer gains or loses a local.
    pub(crate) fn local_at(&self, buffer: usize, slot: usize) -> Option<Result<usize, usize>> {
        Some(self.per_buffer(buffer)?.locals.find(Value::reference(slot + 1, 7)))
    }
    pub(crate) fn local_entry(&self, buffer: usize, slot: usize) -> Option<LocalEntry> {
        Some(LocalEntry { buffer, at: self.local_at(buffer, slot)?.ok()? })
    }
    #[inline]
    pub(crate) fn local_value(&self, local: LocalEntry) -> Value {
        self.per_buffer(local.buffer).map_or(Value::UNBOUND, |b| b.locals.value_at(local.at))
    }

    pub(crate) fn per_buffer_local_p(&self, buffer: usize, i: u16) -> bool {
        PerBuffer::always_local(i) || self.per_buffer(buffer).and_then(|p| p.get(i)).is_some()
    }
    pub(crate) fn clear_forwarded_local(&mut self, buffer: usize, i: u16) {
        if !PerBuffer::always_local(i) {
            self.per_buffer_mut(buffer).expect("buffer").clear_local(i);
        }
    }
    pub(crate) fn reset_forwarded_visit(&mut self, buffer: usize) {
        for i in VISIT_PLACES {
            self.per_buffer_mut(buffer).expect("buffer").clear_local(i);
        }
        self.per_buffer_mut(buffer).expect("buffer").reset_visit();
    }

    /// Only the undo list belongs to an indirect buffer's base, as GNU's
    /// `set_buffer_internal_2` hands the one list between them (Bug#18180).
    pub(super) fn per_buffer_owner(&self, buffer: usize, i: u16) -> usize {
        if i != UNDO_LIST_PLACE { return buffer; }
        match self.get(buffer) {
            Some(Object::Buffer(b)) if b.base != Value::NIL && b.state.live => b.base.index(0).expect("base buffer") - 1,
            _ => buffer,
        }
    }
    /// `bset_undo_list`.
    pub(crate) fn set_undo_list_of(&mut self, buffer: usize, value: Value) {
        let owner = self.per_buffer_owner(buffer, UNDO_LIST_PLACE);
        if let Some(fields) = self.per_buffer_mut(owner) { fields.set(UNDO_LIST_PLACE, value); }
    }
    /// A collection reads only the buffer's own slot, without initializing
    /// it or following an indirect buffer to its base (`Vm::undo_round`).
    pub(crate) fn own_undo_list(&self, buffer: usize) -> Value {
        self.per_buffer(buffer).and_then(|locals| locals.get(UNDO_LIST_PLACE)).unwrap_or(Value::NIL)
    }
}

impl crate::Vm {
    /// Only take the entry for writing after lookup established that
    /// a binding will change. Even a mutable borrow dirties the buffer.
    pub(crate) fn insert_local(&mut self, buffer: usize, slot: usize, at: usize, value: Value) {
        self.local_changed(buffer, slot);
        if let Some(fields) = self.objects.per_buffer_mut(buffer) {
            fields.locals.insert_at(at, Value::reference(slot + 1, 7), value);
        }
    }
    pub(crate) fn set_local(&mut self, local: LocalEntry, slot: usize, value: Value) {
        self.local_changed(local.buffer, slot);
        if let Some(fields) = self.objects.per_buffer_mut(local.buffer) {
            fields.locals.set_at(local.at, Value::reference(slot + 1, 7), value);
        }
    }
    pub(crate) fn remove_local(&mut self, buffer: usize, slot: usize) {
        self.local_changed(buffer, slot);
        if let Some(Ok(at)) = self.objects.local_at(buffer, slot)
            && let Some(fields) = self.objects.per_buffer_mut(buffer)
        {
            fields.locals.remove_at(at, Value::reference(slot + 1, 7));
        }
    }
}

impl PerBuffer {
    pub(super) fn of_mut(object: &mut Object) -> Option<&mut Self> {
        match object {
            Object::Buffer(b) => Some(&mut b.per_buffer),
            Object::ByteBuffer(b) => Some(&mut b.per_buffer),
            _ => None,
        }
    }

    /// Whether GNU's `PER_BUFFER_VALUE_P` holds for I in every buffer.
    #[inline]
    pub(crate) fn always_local(i: u16) -> bool {
        ALWAYS_LOCAL[usize::from(i)]
    }
    /// How many per-buffer variables it has a slot for, each at its
    /// forwarded place (`Fwd::Buffer`).
    pub(crate) fn slots(&self) -> usize {
        self.bindings.len()
    }
    pub(crate) fn editor_mark(&self) -> Option<Value> { self.editor_mark }
    /// Its Lisp locals.
    pub(crate) fn locals(&self) -> &LocalVars { &self.locals }
    /// The bytes its Lisp locals take (`LocalVars::storage_bytes`).
    pub(crate) fn locals_storage_bytes(&self, capacity: bool) -> usize { self.locals.storage_bytes(capacity) }
    /// A named file can require saving and unlocking when killing the buffer.
    pub(super) fn names_a_file(&self) -> bool {
        [FILE_NAME, FILE_TRUENAME].into_iter().any(|i| self.get(i).is_some_and(|v| v != Value::NIL))
    }

    /// Forget the visited file's identity and modification time, as a
    /// buffer that visits nothing has them.
    pub(crate) fn reset_visit(&mut self) {
        self.modtime = VisitedModtime::default();
        self.file_identity = None;
        self.truename = None;
    }
    pub(crate) fn set_editor_mark(&mut self, marker: Value) { self.editor_mark = Some(marker); }
    /// Its labeled restrictions, nil when it has none.
    pub(crate) fn labeled_restrictions(&self) -> Value { self.labeled_restrictions.unwrap_or(Value::NIL) }
    pub(crate) fn set_labeled_restrictions(&mut self, list: Value) { self.labeled_restrictions = (list != Value::NIL).then_some(list); }
    pub(crate) fn name_string(&self) -> Option<Value> { self.name_string }
    pub(crate) fn set_name_string(&mut self, name: Value) { self.name_string = Some(name); }
    /// buffer-swap-text: exchange the bindings at SLOTS and the mark
    /// marker with OTHER's, as GNU swaps them with the text.
    pub(crate) fn swap_text_slots(&mut self, other: &mut Self, slots: &[u16]) {
        for &i in slots {
            let i = i as usize;
            let len = (i + 1).max(self.bindings.len()).max(other.bindings.len());
            self.bindings.resize(len, None);
            other.bindings.resize(len, None);
            std::mem::swap(&mut self.bindings[i], &mut other.bindings[i]);
        }
        std::mem::swap(&mut self.editor_mark, &mut other.editor_mark);
    }
    pub(crate) fn get(&self, i: u16) -> Option<Value> {
        self.bindings.get(i as usize).copied().flatten()
    }
    /// The forwarded indices with local values, in slot order.
    pub(crate) fn set_indices(&self) -> impl Iterator<Item = u16> + '_ {
        (0..=u16::MAX).zip(&self.bindings).filter_map(|(i, value)| value.is_some().then_some(i))
    }
    pub(super) fn set(&mut self, i: u16, value: Value) {
        let i = i as usize;
        if self.bindings.len() <= i {
            // Allocate a slot for each built-in on the first write.
            self.bindings.resize((i + 1).max(ALWAYS_LOCAL.len()), None);
        }
        self.bindings[i] = Some(value);
    }
    /// Forget every binding but those at KEPT, every Lisp local and the
    /// name's string, keeping the visit metadata.
    pub(crate) fn retain_locals(&mut self, kept: &[u16]) {
        for (i, value) in (0..=u16::MAX).zip(&mut self.bindings) {
            if !kept.contains(&i) { *value = None; }
        }
        self.locals.clear();
        self.name_string = None;
    }
    /// Forget one binding without disturbing the other values or visit metadata.
    /// Absence is the local flag: removing the value also removes that flag.
    pub(crate) fn clear_local(&mut self, i: u16) {
        if let Some(value) = self.bindings.get_mut(i as usize) {
            *value = None;
        }
    }
    /// Every Value it holds, passing over slot SKIP.
    pub(crate) fn visit_values_but(&mut self, skip: Option<u16>, visit: &mut impl FnMut(&mut Value)) {
        if let Some(marker) = &mut self.editor_mark { visit(marker); }
        if let Some(list) = &mut self.labeled_restrictions { visit(list); }
        if let Some(name) = &mut self.name_string { visit(name); }
        self.locals.visit_values(visit);
        let skip = skip.map(usize::from);
        for (_, v) in self.bindings.iter_mut().enumerate().filter(|&(i, _)| Some(i) != skip) {
            if let Some(v) = v { visit(v); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ALWAYS_LOCAL, PerBuffer, Value};

    #[test]
    fn forwarded_slots_include_the_last_place_without_aliasing_the_first() {
        assert!(ALWAYS_LOCAL.len() <= usize::from(u16::MAX) + 1);
        let mut fields = PerBuffer::default();
        fields.set(0, Value::TRUE);
        fields.set(u16::MAX, Value::NIL);
        assert!(fields.set_indices().eq([0, u16::MAX]));
        fields.retain_locals(&[u16::MAX]);
        assert!(fields.set_indices().eq([u16::MAX]));
        assert_eq!(fields.get(0), None);
        assert_eq!(fields.get(u16::MAX), Some(Value::NIL));
        fields.retain_locals(&[0]);
        assert_eq!(fields.get(u16::MAX), None);
    }
}
