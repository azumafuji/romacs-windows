//! The active keymaps for `prims/keymap.rs` (`src/active_keymaps.rs`).
use super::{Fault, Leaf, Value};

type Out = std::result::Result<Value, Fault>;

impl Leaf<'_> {
    /// keymap.c's flush of where_is_cache (`Vm::note_keymap_change').
    pub(crate) fn note_keymap_change(&mut self) {
        self.vm.note_keymap_change();
    }
    pub(crate) fn keymap_generation(&self) -> u64 {
        self.vm.keymap_generation()
    }

    /// GNU `get_keymap (OBJECT, 0, 0)` (keymap.c:178): OBJECT if it is a
    /// keymap, else the keymap at the end of its function chain, else
    /// None. Autoloaded keymaps stay unloaded (ledger/divergences/VM2-AUTOLOAD1.md).
    pub fn keymap(&self, v: Value) -> Option<Value> {
        if v == Value::NIL { return None; }
        self.vm.resolve_keymap(v)
    }
    pub fn use_global_map(&mut self, map: Value) -> std::result::Result<Value, Fault> {
        self.vm.ensure_keymaps();
        let map = self.vm.resolve_keymap(map).ok_or_else(|| Fault::Wrong("keymapp", map))?;
        let slot = self.vm.names["#:vm2-global-keymap"];
        self.vm.set_var(slot, map);
        Ok(Value::NIL)
    }
    pub fn current_local_map(&mut self) -> std::result::Result<Value, Fault> {
        let index = self.vm.buffer_index().map_err(Fault::Error)?;
        Ok(*self.vm.local_keymap(index))
    }

    pub fn dense_keymap(&mut self, prompt: Value) -> Value {
        self.vm.ensure_keymaps();
        self.vm.dense_keymap(prompt)
    }

    /// `current-active-maps`.
    pub(crate) fn current_active_maps(&mut self, olp: bool, position: Value) -> Out {
        self.vm.current_active_maps(olp, position)
    }
    /// The keymaps of the current buffer's active minor modes, highest
    /// priority first; with MODES, each as (MODE . KEYMAP).
    pub(crate) fn current_minor_mode_maps(&mut self, modes: bool) -> Out {
        let found = self.vm.current_minor_mode_maps()?;
        let items: Vec<Value> = found.into_iter().map(|(mode, map)| if modes { self.vm.alloc_cons(mode, map) } else { map }).collect();
        Ok(self.vm.list_value(&items))
    }
    /// PROPERTY's keymap at point, as the active keymaps take it.
    pub(crate) fn keymap_at_point(&mut self, property: Value) -> Out {
        self.vm.keymap_at_point(property)
    }
    /// Whether OBJECT is a keymap, a symbol whose function is one, or one's
    /// autoload.
    pub(crate) fn keymapp(&self, object: Value) -> bool {
        self.keymap(object).is_some() || self.vm.autoloaded_keymap(object)
    }
}
