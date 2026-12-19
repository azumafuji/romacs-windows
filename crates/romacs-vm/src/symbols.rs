//! Symbol slot allocation, initial obarray membership, function cell
//! definition, and special-variable declaration.
use crate::{GeneratedName, Name, Result, Slot, SpecialKind, Value, Vm, data, known, names, obarray, prim, slots};
pub(crate) mod with_pos;

/// Whether a function cell's definition is a macro, and its `(macro .
/// EXPANDER)` cons, which `symbol-function` returns (`Vm::define_function`).
#[derive(Clone, Copy)]
pub(crate) enum MacroCell {
    /// Not a macro.
    No,
    /// A macro whose cons its definer was given (`fset`, `defalias`), kept
    /// as GNU's function cell keeps it.
    Given(Value),
    /// A macro defined natively (`defmacro`): its cons is made once, here.
    Made,
}

impl Vm {
    /// Publish a semantic function-cell write atomically with both invalidators.
    /// Slot stamps retain precise source-macro dependencies; the world epoch
    /// guards speculative dispatch, including intervening writes to other slots.
    /// VALUE is the callable or the macro's expander; `MACRO_CELL` its cons.
    pub(crate) fn define_function(&mut self, slot: usize, value: Value, macro_cell: MacroCell) -> Result<()> {
        let macro_cell = match macro_cell {
            MacroCell::No => Value::NIL,
            MacroCell::Given(cell) => cell,
            MacroCell::Made => {
                let tag = self.known_symbol(known::Known::Macro);
                self.alloc_cons(tag, value)
            }
        };
        if self.tracking.is_some() {
            self.tracked_function(slot);
        }
        let world = self
            .world_version
            .checked_add(1)
            .ok_or("world version overflow")?;
        let version = self.slots[slot]
            .version
            .checked_add(1)
            .ok_or("function version overflow")?;
        let old = std::mem::replace(&mut self.slots[slot].function, value);
        let (old, new) = (self.cell_code(old), self.cell_code(value));
        self.request_code.charge_definition(&self.functions, old, new);
        let previous = std::mem::replace(&mut self.slots[slot].version, version);
        self.slots[slot].macro_cell = macro_cell;
        self.world_version = world;
        self.command_set.changed(slot);
        if self.macro_record.named(slot) {
            self.log_macro_write(slot, previous);
        }
        Ok(())
    }

    /// The function a function cell's VALUE runs: a private closure's,
    /// also as a macro's `(macro . CLOSURE)`.
    fn cell_code(&self, value: Value) -> Option<usize> {
        let value = match self.cons_pair_if(value) {
            Some((head, tail)) if head == Value::reference(self.names.get("macro").copied()? + 1, 7) => tail,
            _ => value,
        };
        if Self::image_value(value) {
            return None;
        }
        let closure = value.index_if(4)?;
        Some(self.closures.get(closure)?.function)
    }

    /// SLOT lost its name in the initial obarray, but code still owns it.
    pub(crate) fn detach_initial_symbol(&mut self, slot: usize) {
        self.slots.assign_identity(slot, crate::expand::generated_id());
        self.slots.set_home(slot, slots::Home::Kept);
        // A void symbol's interning changes no command.
        if self.slots.get(slot).is_some_and(|s| !matches!(s.function, Value::NIL | Value::UNBOUND)) {
            self.command_set.changed(slot);
        }
    }

    /// Whether SLOT's symbol is interned in the initial obarray: whether
    /// SLOT's own name names it (`names`), found without hashing the name.
    pub(crate) fn in_initial_obarray(&self, slot: usize) -> bool {
        self.slots.get(slot).is_some_and(|s| s.home == slots::Home::Initial)
    }

    /// Whether SLOT's symbol is one the collector reclaims once unreached:
    /// of an obarray of its own, or uninterned.
    #[inline]
    pub(crate) fn reclaimable(&self, slot: usize) -> bool {
        self.slots.get(slot).is_some_and(|s| s.home.reclaimable())
    }

    /// The VM's own symbol NAME (`names::is_private`), made if need be:
    /// what Rust hands its own state by, where `intern` gives Lisp's.
    pub(crate) fn own_symbol(&mut self, name: &str) -> Value {
        debug_assert!(names::is_private(name), "{name:?} is no VM name");
        Value::reference(self.slot(name) + 1, 7)
    }

    /// Whether SYMBOL is one of the VM's own, which Lisp must not be handed.
    pub(crate) fn vm_symbol(&self, symbol: Value) -> bool {
        symbol.index_if(7).and_then(|n| n.checked_sub(1)).is_some_and(|slot| self.own_slot(slot))
    }
    /// Whether SLOT is one of the VM's own symbols: its private name names it.
    pub(crate) fn own_slot(&self, slot: usize) -> bool {
        self.symbol_names.get(slot).is_some_and(|name| names::is_private(name) && self.names.get(name) == Some(&slot))
    }
    /// Whether SLOT's symbol is found by its name on any VM of this build:
    /// interned in the initial obarray, or one of the VM's own. A transfer
    /// names such a symbol (`named_symbol`), and makes any other afresh.
    pub(crate) fn named_slot(&self, slot: usize) -> bool {
        self.in_initial_obarray(slot) || self.own_slot(slot)
    }
    /// The symbol key text NAME names here (`named_slot`): Lisp's by `intern`,
    /// or the VM's own.
    pub(crate) fn named_symbol(&mut self, name: &str) -> Value {
        if names::is_private(name) { self.own_symbol(name) } else { self.intern(name) }
    }

    pub(crate) fn slot(&mut self, name: &str) -> usize {
        match self.names.get(name) {
            Some(&i) => i,
            None => self.new_slot(name, names::text_key(name)),
        }
    }

    /// The slot of a new symbol named NAME (key text) whose key (names.rs) is
    /// KEY: no name names it yet. It is interned in the initial obarray, or,
    /// one of the VM's own (`names::is_private`), kept in none.
    pub(crate) fn new_slot(&mut self, name: &str, key: Box<[u8]>) -> usize {
        let i = self.slots.len();
        let home = if names::is_private(name) {
            self.names.insert_private(name, i);
            if name.starts_with("#:vm2-buffer:") { slots::Home::BufferName } else { slots::Home::Kept }
        } else {
            self.names.insert_key(key, i);
            slots::Home::Initial
        };
        self.symbol_names.push(name.to_owned());
        self.slots.push(Slot::with_home(home));
        let was_unmade = self.specials.unmade.remove(name);
        if was_unmade { self.slots.set_special(i, true); }
        self.initialize_variable_redirect(name, i);
        self.initialize_annotation_slot(name, i);
        self.initialize_case_table_slot(name, i);
        prim::Leaf::new(self).initialize_face_slot(name, i);
        self.initialize_environment_slot(name);
        self.initialize_c_special(name, i);
        if name == "charset-list" { self.ensure_charsets(); }
        prim::Leaf::new(self).initialize_coding_slot(name);
        if was_unmade && name == "features" {
            // fns.c:6827: `features' starts as `(emacs)', materialized on
            // first intern so `Vm::new' leaves the heap empty.
            let emacs = self.intern("emacs");
            let list = self.alloc_cons(emacs, Value::NIL);
            self.declare_special_raw("features", list);
        }
        // The first `obarray' is the variable, its slot kept as GNU's
        // `Vobarray' is its symbol's; one interned after it was uninterned
        // is a plain symbol, as in GNU.
        if name == "obarray" && self.slots.known[known::Known::Obarray as usize] == usize::MAX {
            self.slots.known[known::Known::Obarray as usize] = i;
            let cell_value = self.allocate_object(data::Object::Obarray(Box::new(obarray::Obarray::new(3, true))));
            self.set_var(i, cell_value);
            self.slots.set_special(i, true);
        }
        i
    }

    pub(crate) fn name_slot(&mut self, name: &Name) -> usize {
        match name {
            Name::Source(source) => self.slot(source),
            Name::Generated(id) => self.intern_generated(*id),
        }
    }

    /// Retain the identity of an uninterned symbol, even when its spelling
    /// matches an interned one. Compiler temporaries acquire a slot on demand.
    pub(crate) fn intern_generated(&mut self, id: GeneratedName) -> usize {
        if let Some(slot) = self.slots.generated_slot(id) {
            return slot;
        }
        let slot = self.slots.len();
        self.symbol_names.push(format!("#:vm2-temp-{id}"));
        self.slots.push(Slot::new());
        self.slots.assign_identity(slot, id);
        slot
    }

    pub(crate) fn generated_symbol(&mut self, id: GeneratedName) -> Value {
        Value::reference(self.intern_generated(id) + 1, 7)
    }

    /// How the compiler treats NAME, for cache validity: the two kinds of
    /// special compile differently (a global special binds lambda parameters
    /// dynamically, a file-local one only `let`, VM2-VD1), so a cache key must
    /// tell them apart.
    pub(crate) fn special_kind(&self, name: &str) -> SpecialKind {
        if self.special_name(name) {
            SpecialKind::Global
        } else if self.mutator.file_specials.contains(name) {
            SpecialKind::FileLocal
        } else {
            SpecialKind::Lexical
        }
    }

    /// Declare before compilation; only these names get dynamic let bindings.
    pub(crate) fn declare_special_raw(&mut self, name: &str, value: Value) {
        let i = self.slot(name);
        self.declare_special_slot(i, true);
        self.set_var(i, value);
    }
}
