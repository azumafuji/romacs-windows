//! The VM's symbol slots, and which of them were written since the last
//! collection.
//!
//! A minor collection reads no slot but those: one written may name what
//! was made since, and every other names only what a collection promoted.
//! Slots are written by plain field assignment all over the VM, so the
//! table hands out `&mut Slot` through nothing but `IndexMut`, which marks
//! the card of the slot it reaches, one byte for `CARD` slots, and takes a
//! new slot through `push`, which marks its card: a write that marks no
//! card does not compile. The collector's own rewrite (`collector_iter_mut`) changes where
//! values are, not which, and marks nothing. Mutable slot access also sets
//! the symbol's written-since-restore bit, which outlives collections.
use crate::{GeneratedName, HashMap, Value, known};

/// Slots to a card.
const CARD: usize = 64;

/// A symbol's slot. Its value cell is this module's: every read and write of
/// it goes through the funnel below (`Vm::var`, `Vm::set_var` and the
/// current buffer's); the collector, the image and the restore read it raw
/// (`Slot::raw_value`, registered in `tests/no_remote_references.rs`'s
/// `PAST_THE_BARRIER`, which holds every name past the funnel).
#[derive(romacs_snapshot::Snapshot)]
pub(crate) struct Slot {
    value: Value,
    pub(crate) function: Value,
    pub(crate) version: u64,
    /// GNU `u.s.plist` (lisp.h): the symbol's own property list, owned by the
    /// symbol OBJECT, never by its name. A moving heap Value: a collector
    /// root, marked and forwarded with the slot (gc.rs).
    pub(crate) plist: Value,
    /// Whether and how the variable may have buffer-local values, which
    /// each buffer keeps in its own store (`local_vars.rs`).
    pub(crate) localness: crate::Localness,
    /// GNU `u.s.declared_special`: `special-variable-p`, and a `let` of the
    /// variable binds it dynamically.
    pub(crate) declared_special: bool,
    pub(crate) written_since_restore: bool,
    /// The `(macro . EXPANDER)` cons returned by `symbol-function`, or
    /// nil for a non-macro. Its cdr is `function` (see `Vm::define_function`).
    pub(crate) macro_cell: Value,
    /// A built-in symbol whose initial properties aren't on `plist` yet
    /// (`Vm::observe_builtin_plist`).
    pub(crate) builtin_plist_pending: bool,
    /// Which obarray holds the symbol, and so whether the collector may
    /// reclaim it.
    pub(crate) home: Home,
}

/// A symbol's obarray (GNU `SYMBOL_INTERNED_P`, with the initial obarray
/// told apart). Only custom and uninterned symbols are reclaimable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, romacs_snapshot::Snapshot)]
pub(crate) enum Home {
    /// Interned in the initial obarray.
    Initial,
    /// In no obarray, and kept: uninterned from the initial obarray, or a
    /// compiler temporary.
    Kept,
    /// Kept in the private buffer registry. Writes maintain name occupancy.
    BufferName,
    /// Made by `intern` into an obarray of its own, even once removed.
    Custom,
    /// Made by `make-symbol`.
    Uninterned,
}
impl Home {
    /// Whether the collector reclaims the symbol once unreached.
    #[inline]
    pub(crate) fn reclaimable(self) -> bool {
        matches!(self, Home::Custom | Home::Uninterned)
    }
}
impl Slot {
    /// Whether the stored definition is a macro, even when expansion is inhibited.
    #[inline]
    pub(crate) fn is_macro(&self) -> bool {
        self.macro_cell != Value::NIL
    }

    pub(crate) const fn new() -> Self {
        Self {
            value: Value::UNBOUND,
            function: Value::UNBOUND,
            version: 1,
            plist: Value::NIL,
            localness: crate::Localness::Never,
            declared_special: false,
            written_since_restore: false,
            macro_cell: Value::NIL,
            builtin_plist_pending: false,
            home: Home::Kept,
        }
    }
    /// A new slot whose symbol HOME holds.
    pub(crate) const fn with_home(home: Home) -> Self {
        Self { home, ..Self::new() }
    }
}

impl Slot {
    /// The value cell as stored, past the funnel: what the collector
    /// reads (`PAST_THE_BARRIER` holds its files).
    #[inline]
    pub(crate) fn raw_value(&self) -> Value {
        self.value
    }
    /// As `raw_value`, to rewrite in place (the collector's forwarding, the
    /// restore's relocation).
    #[inline]
    pub(crate) fn raw_value_mut(&mut self) -> &mut Value {
        &mut self.value
    }
}

impl crate::Vm {
    /// SLOT's value cell: the stored value, no buffer-local, forwarding or
    /// watcher (`Vm::variable_value` reads those on top of it). Every read of
    /// a value cell enters here.
    #[inline]
    pub(crate) fn var(&self, slot: usize) -> Value {
        self.slots[slot].value
    }
    /// Store VALUE in SLOT's value cell, through the slot's write handout
    /// (its card, its written bit). Every write enters here.
    #[inline]
    pub(crate) fn set_var(&mut self, slot: usize, value: Value) {
        self.replace_var(slot, value);
    }
    /// Direct assignment is reserved for plain writable cells. Registration
    /// slots need the index update in `replace_var` and never get this redirect.
    #[inline]
    pub(crate) fn try_set_plain_var(&mut self, slot: usize, value: Value) -> bool {
        if !matches!(self.variable_redirects.get(slot), Some(Some(crate::VariableRedirect::PlainWritable))) {
            return false;
        }
        let Some(cell) = self.slots.write_handout(slot) else { return false };
        debug_assert_ne!(cell.home, Home::BufferName);
        cell.value = value;
        true
    }
    /// Store VALUE in SLOT's value cell, as `set_var`; the value it held.
    #[inline]
    pub(crate) fn replace_var(&mut self, slot: usize, value: Value) -> Value {
        let cell = &mut self.slots[slot];
        let old = std::mem::replace(&mut cell.value, value);
        if cell.home == Home::BufferName { self.update_buffer_suffix(slot); }
        old
    }
    /// The current buffer's cell: the buffer its slot holds, nil before the
    /// first one.
    #[inline]
    pub(crate) fn buffer_cell(&self) -> Value {
        self.var(self.known_captured(crate::known::Known::CurrentBuffer))
    }
    /// Make VALUE the current buffer's cell's value.
    #[inline]
    pub(crate) fn set_buffer_cell(&mut self, value: Value) {
        self.set_var(self.known_captured(crate::known::Known::CurrentBuffer), value);
    }
    /// As `set_buffer_cell`; the value it held.
    #[inline]
    pub(crate) fn replace_buffer_cell(&mut self, value: Value) -> Value {
        self.replace_var(self.known_captured(crate::known::Known::CurrentBuffer), value)
    }
    /// Whether SLOT's function cell holds a macro expander, while user macros
    /// are not temporarily inhibited (`annotations.rs`).
    #[inline]
    pub(crate) fn is_macro(&self, slot: usize) -> bool {
        !self.macros_inhibited && self.slots.get(slot).is_some_and(Slot::is_macro)
    }
}

#[derive(romacs_snapshot::Snapshot)]
pub(crate) struct Slots {
    list: Vec<Slot>,
    /// Slots reserved for reuse by a custom obarray or `make-symbol`.
    free: Vec<usize>,
    /// Rust's built-in names, resolved on first use (`usize::MAX` until then).
    pub(crate) known: [usize; known::KNOWN_COUNT],
    /// `nil` and `t` have no slot. Their names are unconditional roots.
    pub(crate) constant_names: [Value; 2],
    by_id: HashMap<GeneratedName, usize>,
    by_slot: HashMap<usize, GeneratedName>,
    /// By slot, the Lisp string its symbol was made with or `symbol-name`
    /// kept (UNBOUND for none yet): a heap value of the slot, under its
    /// card, marked and moved with it.
    names: Vec<Value>,
    /// One byte for each `CARD` slots: nonzero when one of them may have
    /// been written since the last collection.
    cards: Vec<u8>,
}

impl Default for Slots {
    fn default() -> Self {
        Self {
            list: Vec::new(),
            free: Vec::new(),
            known: [usize::MAX; known::KNOWN_COUNT],
            constant_names: [Value::UNBOUND; 2],
            by_id: HashMap::default(),
            by_slot: HashMap::default(),
            names: Vec::new(),
            cards: Vec::new(),
        }
    }
}

impl std::ops::Deref for Slots {
    type Target = [Slot];
    #[inline]
    fn deref(&self) -> &[Slot] {
        &self.list
    }
}
impl std::ops::Index<usize> for Slots {
    type Output = Slot;
    #[inline]
    fn index(&self, i: usize) -> &Slot {
        &self.list[i]
    }
}
impl std::ops::IndexMut<usize> for Slots {
    #[inline]
    fn index_mut(&mut self, i: usize) -> &mut Slot {
        self.write_handout(i).expect("a slot and its write card")
    }
}
impl<'a> IntoIterator for &'a Slots {
    type Item = &'a Slot;
    type IntoIter = std::slice::Iter<'a, Slot>;
    fn into_iter(self) -> Self::IntoIter {
        self.list.iter()
    }
}

impl Slots {
    /// Syntax retained for future expansion must keep naming this symbol
    /// after a new symbol takes its spelling in the initial obarray.
    pub(crate) fn assign_identity(&mut self, slot: usize, id: GeneratedName) {
        self.by_id.insert(id, slot);
        self.by_slot.insert(slot, id);
    }
    pub(crate) fn identity(&self, slot: usize) -> Option<GeneratedName> {
        self.by_slot.get(&slot).copied()
    }
    pub(crate) fn generated_slot(&self, id: GeneratedName) -> Option<usize> {
        self.by_id.get(&id).copied()
    }
    pub(crate) fn has_generated(&self) -> bool {
        !self.by_slot.is_empty()
    }
    pub(crate) fn free_slots(&self) -> &[usize] {
        &self.free
    }
    pub(crate) fn reuse(&mut self, home: Home) -> Option<usize> {
        let slot = self.free.pop()?;
        self.set_home(slot, home);
        Some(slot)
    }
    /// Invalidate cached calls and both directions of the old identity
    /// before the collector makes this slot available for reuse.
    pub(crate) fn collector_reclaim_symbol(&mut self, slot: usize) {
        let version = self[slot].version.checked_add(1).expect("symbol version exhausted");
        self[slot] = Slot { version, ..Slot::new() };
        self.set_name(slot, Value::UNBOUND);
        if let Some(id) = self.by_slot.remove(&slot) {
            self.by_id.remove(&id);
        }
        self.free.push(slot);
    }
    /// Slot I, about to be written: its card set and its symbol marked
    /// written since the world's restore (`romacs--written-p`). Every
    /// handout of a writable slot ends here.
    #[inline]
    fn write_handout(&mut self, i: usize) -> Option<&mut Slot> {
        let slot = self.list.get_mut(i)?;
        *self.cards.get_mut(i / CARD)? = 1;
        slot.written_since_restore = true;
        Some(slot)
    }
    /// Slot I as the VM's own startup state writes it (a built-in
    /// symbol's, `Vm::observe_builtin_plist`): its card set, as for any
    /// write, but no write since the restore, which only Lisp makes.
    pub(crate) fn startup_slot_mut(&mut self, i: usize) -> &mut Slot {
        self.cards[i / CARD] = 1;
        &mut self.list[i]
    }
    /// Slot I's symbol declared special or not by the VM itself: no value,
    /// so no card, and no Lisp write.
    pub(crate) fn set_special(&mut self, i: usize, special: bool) {
        self.list[i].declared_special = special;
    }
    /// Slot I's obarray: no value, so no card, and no Lisp write.
    pub(crate) fn set_home(&mut self, i: usize, home: Home) {
        self.list[i].home = home;
    }
    /// The name slot I's symbol keeps, if any.
    pub(crate) fn name(&self, i: usize) -> Option<Value> {
        self.names.get(i).copied().filter(|&name| name != Value::UNBOUND)
    }
    /// Keep NAME as slot I's symbol's name: its card set, as for any value
    /// of the slot, but no Lisp write.
    pub(crate) fn set_name(&mut self, i: usize, name: Value) {
        self.cards[i / CARD] = 1;
        self.names[i] = name;
    }
    /// Every slot's name, by slot, UNBOUND for none.
    pub(crate) fn names(&self) -> &[Value] {
        &self.names
    }
    /// SLOT as a new slot, written.
    pub(crate) fn push(&mut self, slot: Slot) {
        let i = self.list.len();
        if i / CARD >= self.cards.len() {
            self.cards.push(0);
        }
        self.cards[i / CARD] = 1;
        self.list.push(slot);
        self.names.push(Value::UNBOUND);
    }
    pub(crate) fn reserve(&mut self, additional: usize) {
        self.list.reserve(additional);
        self.names.reserve(additional);
        self.cards.reserve(additional / CARD + 1);
    }
    /// The ranges of slots that may have been written since the last
    /// collection, a card each.
    pub(crate) fn written(&self) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
        let len = self.list.len();
        self.cards.iter().enumerate().filter(|&(_, &card)| card != 0).map(move |(i, _)| i * CARD..((i + 1) * CARD).min(len))
    }
    pub(crate) fn mark_written_since_restore(&mut self, i: usize) {
        self.list[i].written_since_restore = true;
    }
    /// Start the image's write history with every slot clear.
    pub(crate) fn clear_written_since_restore(&mut self) {
        for slot in &mut self.list {
            slot.written_since_restore = false;
        }
    }
    /// A collection ended: every slot's values are old.
    pub(crate) fn settle(&mut self) {
        self.cards.fill(0);
    }
    /// Whether no slot counts as written: what a completed collection leaves.
    #[cfg(test)]
    pub(crate) fn settled(&self) -> bool {
        self.cards.iter().all(|&card| card == 0)
    }
    /// Every slot, for the collector to rewrite the values of: it marks
    /// nothing.
    pub(crate) fn collector_iter_mut(&mut self) -> std::slice::IterMut<'_, Slot> {
        self.list.iter_mut()
    }
    /// All name roots, including `nil` and `t`, for the collector to rewrite.
    pub(crate) fn collector_names_mut(&mut self) -> impl Iterator<Item = &mut Value> {
        self.names.iter_mut().chain(&mut self.constant_names)
    }
}

#[cfg(test)]
mod tests {
    use super::Slot;
    use crate::{Value, Vm};

    /// The macro cons adds one word to the four cells and the version.
    #[test]
    fn slot_size_holds_its_cells_and_a_macros_cons() {
        assert_eq!(std::mem::size_of::<Slot>(), 48);
    }

    #[test]
    fn reclaimed_obarray_macro_slot_resets_is_macro() {
        let mut vm = Vm::new();
        vm.eval_source("(defvar c5-temp-sym (let ((s (make-symbol \"m\"))) (fset s '(macro . (lambda (x) x))) s))")
            .unwrap();
        let temp = vm.slot("c5-temp-sym");
        let slot = vm.var(temp).index_if(7).unwrap() - 1;
        assert!(vm.is_macro(slot));
        let old_id = vm.slots.identity(slot).unwrap();
        assert_eq!(vm.slots.generated_slot(old_id), Some(slot));
        vm.eval_source("(setq c5-temp-sym nil)").unwrap();
        vm.collect_garbage();
        assert!(!vm.is_macro(slot));
        assert_eq!(vm.slots.identity(slot), None);
        assert_eq!(vm.slots.generated_slot(old_id), None);
        vm.eval_source("(setq c5-temp-sym (make-symbol \"fresh\"))").unwrap();
        let fresh_slot = vm.var(temp).index_if(7).unwrap() - 1;
        assert_eq!(fresh_slot, slot);
        let fresh_id = vm.slots.identity(slot).unwrap();
        assert_ne!(fresh_id, old_id);
        assert_eq!(vm.slots.generated_slot(fresh_id), Some(slot));
        assert!(!vm.is_macro(fresh_slot));
        assert_eq!(vm.slots[fresh_slot].function, Value::UNBOUND);
        assert_eq!(vm.eval_source("(symbol-function c5-temp-sym)").unwrap().display().unwrap(), "nil");
    }

    #[test]
    fn annotation_intern_inhibits_user_macros_and_restores_them() {
        let mut vm = Vm::new();
        assert!(!vm.names.contains_key("kill-region"));
        vm.eval_source(
            "(progn (defvar c5-expanded 0)
                    (defmacro kill-new (&rest _args)
                      (setq c5-expanded (1+ c5-expanded))
                      (list 'quote 'user-macro-ran)))",
        )
        .unwrap();
        let kill_new = vm.slot("kill-new");
        assert!(vm.is_macro(kill_new));
        // Interning `kill-region` compiles its built-in annotation body, which
        // mentions `kill-new`, without expanding the user macro.
        let kill_region = vm.slot("kill-region");
        assert!(!vm.is_macro(kill_region));
        assert_ne!(vm.slots[kill_region].function, Value::UNBOUND);
        assert_eq!(vm.eval_source("c5-expanded").unwrap().display().unwrap(), "0");
        assert!(vm.is_macro(kill_new));
        let expanded = vm.eval_source("(macroexpand '(kill-new 1))").unwrap().display().unwrap();
        assert_eq!(expanded, "(quote user-macro-ran)");
        assert_eq!(vm.eval_source("c5-expanded").unwrap().display().unwrap(), "1");
    }
}
