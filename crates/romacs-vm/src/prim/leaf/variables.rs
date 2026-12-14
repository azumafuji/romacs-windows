//! Value cells, dynamic bindings, aliasing and watched writes.
use super::*;

impl Leaf<'_> {
    /// WRITE from this leaf (`Vm::write_from_native'). A failure comes back
    /// only from a write made at once: with no engine to complete the
    /// leaf, a watcher's signal stays pending as itself and a `throw',
    /// which the leaf cannot carry out, is refused by name.
    pub(crate) fn write(&mut self, write: crate::watchers::NativeWrite) -> std::result::Result<(), Fault> {
        // REENTRY(write_from_native, held): a native writer: queued for its engine's completion, or, with no engine to complete it, its watchers hold collection (rooted_write unset)
        self.vm.write_from_native(write).map_err(|fault| match fault {
            Fault::Error(text) => self.watcher_fault(text),
            fault => fault,
        })
    }
    fn watcher_fault(&mut self, text: String) -> Fault {
        match self.vm.mutator.propagated_escape {
            Some(crate::threaded::Escape::Signal(..) | crate::threaded::Escape::Error { .. }) => Fault::Escape,
            Some(crate::threaded::Escape::Throw(..)) => {
                self.vm.mutator.propagated_escape = None;
                Fault::Error("VM2 throw out of a variable watcher of a native write is unsupported".into())
            }
            _ => Fault::Error(text),
        }
    }
    /// A VM-owned Lisp value kept in the internal symbol NAME's value
    /// cell ("#:vm2-..."), rooted like every symbol value; None unset.
    pub(crate) fn internal_value(&mut self, name: &str) -> Option<Value> {
        let slot = self.vm.slot(name);
        Some(self.vm.var(slot)).filter(|&v| v != Value::UNBOUND)
    }
    pub(crate) fn set_internal_value(&mut self, name: &str, value: Value) {
        let slot = self.vm.slot(name);
        self.vm.set_var(slot, value);
    }

    pub fn hidden_value(&mut self, name: &str) -> Value {
        let slot = self.vm.slot(name);
        match self.vm.var(slot) { Value::UNBOUND => Value::NIL, value => value }
    }
    pub fn set_hidden_value(&mut self, name: &str, value: Value) {
        let slot = self.vm.slot(name);
        self.vm.set_var(slot, value);
    }

    /// Findirect_variable: the end of SYMBOL's variable alias chain.
    pub(crate) fn indirect_variable_symbol(&self, symbol: Value) -> std::result::Result<Value, Fault> {
        let slot = self.symbol_slot(symbol)?;
        Ok(Value::reference(self.vm.indirect_variable(slot) + 1, 7))
    }
    pub(crate) fn trapped_variable(&self, symbol: Value) -> std::result::Result<bool, Fault> {
        let slot = self.symbol_slot(symbol)?;
        Ok(self.vm.variable_trapped(self.vm.indirect_variable(slot)))
    }

    pub(crate) fn trap_variable(&mut self, symbol: Value, trapped: bool) -> std::result::Result<(), Fault> {
        let slot = self.symbol_slot(symbol)?;
        let base = self.vm.indirect_variable(slot);
        self.vm.set_variable_trapped(base, trapped);
        Ok(())
    }

    /// Outermost saved default, before alias resolution (GNU eval.c:747).
    /// `None` means no saved binding; a saved void value is a condition.
    pub fn saved_default_cell(&mut self, v: Value) -> std::result::Result<Option<Value>, Fault> {
        if v == Value::NIL || v == Value::TRUE { return Ok(None); }
        let slot = self.symbol_slot(v)?;
        let Some(binding) = self.vm.default_toplevel_binding(slot) else { return Ok(None) };
        self.vm.tracked_saved(slot, binding, crate::world::Access::SavedRead);
        // HOST(dynamic:saved): saved-binding accessor: checks the tracking on the entry first (F2)
        let value = self.vm.mutator.dynamic[binding].1;
        if value == Value::UNBOUND { Err(Fault::VoidVariable(v)) } else { Ok(Some(value)) }
    }
    /// Update only the oldest saved default, leaving all active cells intact.
    pub fn saved_default_cell_set(&mut self, v: Value, value: Value) -> std::result::Result<bool, Fault> {
        if v == Value::NIL || v == Value::TRUE { return Ok(false); }
        let slot = self.symbol_slot(v)?;
        let Some(binding) = self.vm.default_toplevel_binding(slot) else { return Ok(false) };
        self.vm.tracked_saved(slot, binding, crate::world::Access::SavedWrite);
        self.vm.check_boolean_default(slot, value).map_err(Fault::Error)?;
        // HOST(dynamic:saved): saved-binding accessor: checks the tracking on the entry first (F2)
        self.vm.mutator.dynamic[binding].1 = value;
        Ok(true)
    }

    /// The value saved by the oldest local let of V in BUFFER, if any.
    pub fn local_toplevel_cell(&mut self, v: Value, buffer: Value) -> std::result::Result<Option<Value>, Fault> {
        if v == Value::NIL || v == Value::TRUE { return Ok(None); }
        let slot = self.symbol_slot(v)?;
        let Some(binding) = self.vm.local_toplevel_binding(slot, buffer) else { return Ok(None) };
        self.vm.tracked_saved(slot, binding, crate::world::Access::SavedRead);
        // HOST(dynamic:saved): saved-binding accessor: checks the tracking on the entry first (F2)
        let value = self.vm.mutator.dynamic[binding].1;
        if value == Value::UNBOUND { Err(Fault::VoidVariable(v)) } else { Ok(Some(value)) }
    }
    /// Replace that saved value; false when there is no such let.
    pub fn local_toplevel_cell_set(&mut self, v: Value, buffer: Value, value: Value) -> std::result::Result<bool, Fault> {
        if v == Value::NIL || v == Value::TRUE { return Ok(false); }
        let slot = self.symbol_slot(v)?;
        let Some(binding) = self.vm.local_toplevel_binding(slot, buffer) else { return Ok(false) };
        self.vm.tracked_saved(slot, binding, crate::world::Access::SavedWrite);
        // HOST(dynamic:saved): saved-binding accessor: checks the tracking on the entry first (F2)
        self.vm.mutator.dynamic[binding].1 = value;
        Ok(true)
    }
    /// Resolve the current buffer's binding, including dynamic/local redirects.
    pub fn effective_cell(&mut self, v: Value) -> std::result::Result<Value, Fault> {
        if v == Value::NIL || v == Value::TRUE { return Ok(v); }
        let slot = self.symbol_slot(v)?;
        let value = self.vm.variable_value(slot).map_err(Fault::Error)?;
        if value == Value::UNBOUND { Err(Fault::VoidVariable(v)) } else { Ok(value) }
    }
    /// Raw/default value cell, not buffer-local variable resolution.
    pub fn default_cell(&mut self, v: Value) -> std::result::Result<Value, Fault> {
        if v == Value::NIL || v == Value::TRUE {
            return Ok(v);
        }
        let base = self.vm.indirect_variable(self.symbol_slot(v)?);
        let value = self.vm.default_value(base).map_err(Fault::Error)?;
        if value == Value::UNBOUND {
            Err(Fault::VoidVariable(v))
        } else {
            Ok(value)
        }
    }
    pub fn default_cell_set(
        &mut self,
        v: Value,
        value: Value,
    ) -> std::result::Result<Value, Fault> {
        if v == Value::NIL || v == Value::TRUE {
            return Err(Fault::SettingConstant(v));
        }
        let slot = self.vm.indirect_variable(self.symbol_slot(v)?);
        if self.vm.protected_variable_slot(slot) || self.vm.interned_keyword_slot(slot) {
            return Err(Fault::SettingConstant(v));
        }
        self.write(crate::watchers::NativeWrite { kind: crate::watchers::WriteKind::SetDefault, slot, value })?;
        Ok(value)
    }
    /// GNU `SYMBOL_CONSTANT_P` (lisp.h): nil, t, keywords and the
    /// read-only built-ins Romacs protects.
    pub fn variable_constant(&self, v: Value) -> std::result::Result<bool, Fault> {
        if v == Value::NIL || v == Value::TRUE {
            return Ok(true);
        }
        let slot = self.symbol_slot(v)?;
        Ok(self.vm.protected_variable_slot(slot) || self.vm.interned_keyword_slot(slot))
    }
    /// GNU `SYMBOL_FORWARDED`: V is a built-in variable. Not followed
    /// through aliases (an alias is `SYMBOL_VARALIAS`).
    pub fn variable_forwarded(&mut self, v: Value) -> std::result::Result<bool, Fault> {
        if v == Value::NIL || v == Value::TRUE {
            return Ok(false);
        }
        let slot = self.symbol_slot(v)?;
        Ok(self.vm.forwarding(slot).is_some())
    }
    /// One step of GNU's `SYMBOL_VARALIAS` redirect; `None` if V is not
    /// an alias. nil and t are never aliases.
    pub fn variable_alias(&self, v: Value) -> std::result::Result<Option<Value>, Fault> {
        if v == Value::NIL || v == Value::TRUE {
            return Ok(None);
        }
        let slot = self.symbol_slot(v)?;
        Ok(match self.vm.variable_redirects.get(slot) {
            Some(Some(VariableRedirect::Alias(base))) => Some(Value::reference(base + 1, 7)),
            _ => None,
        })
    }
    /// GNU `SYMBOL_LOCALIZED`: V itself has buffer-local bindings
    /// (made local, or automatically buffer-local). Not followed through
    /// aliases: an alias is `SYMBOL_VARALIAS`, never localized.
    pub fn variable_localized(&mut self, v: Value) -> std::result::Result<bool, Fault> {
        if v == Value::NIL || v == Value::TRUE {
            return Ok(false);
        }
        let slot = self.symbol_slot(v)?;
        Ok(self.vm.localized(slot))
    }
    /// A live dynamic (`let`) binding of V, GNU's `specpdl` scan in
    /// `Fdefvaralias`. Bindings record the variable at the chain's end.
    pub fn variable_let_bound(&self, v: Value) -> std::result::Result<bool, Fault> {
        if v == Value::NIL || v == Value::TRUE {
            return Ok(false);
        }
        let slot = self.vm.indirect_variable(self.symbol_slot(v)?);
        // HOST(dynamic:saved): reads the bound variable, owner or flag, not the saved value
        Ok(self.vm.mutator.dynamic.iter().any(|(bound, ..)| *bound == slot))
    }
    /// GNU `find_symbol_value`: the current binding through aliases,
    /// `None` when void. nil and t are their own values.
    pub fn variable_value(&mut self, v: Value) -> std::result::Result<Option<Value>, Fault> {
        if v == Value::NIL || v == Value::TRUE {
            return Ok(Some(v));
        }
        let slot = self.symbol_slot(v)?;
        let value = self.vm.variable_value(slot).map_err(Fault::Error)?;
        Ok((value != Value::UNBOUND).then_some(value))
    }
    /// GNU `set_internal (..., SET_INTERNAL_BIND)` of an unbound variable.
    pub fn variable_bound(&mut self, v: Value, value: Value) -> std::result::Result<(), Fault> {
        let slot = self.symbol_slot(v)?;
        self.write(crate::watchers::NativeWrite { kind: crate::watchers::WriteKind::Bound, slot, value })
    }
    /// GNU `Fset`.
    pub fn variable_set(&mut self, v: Value, value: Value) -> std::result::Result<(), Fault> {
        if v == Value::NIL || v == Value::TRUE {
            return Err(Fault::SettingConstant(v));
        }
        let slot = self.symbol_slot(v)?;
        self.write(crate::watchers::NativeWrite::set(slot, value))
    }
    /// GNU C's `Vname = value`, which no watcher hears (`variable_set` is
    /// `Fset`): a variable C assigns directly, or Romacs's own state.
    pub fn store_variable(&mut self, v: Value, value: Value) -> std::result::Result<(), Fault> {
        let slot = self.symbol_slot(v)?;
        self.vm.assign_variable(slot, value).map_err(Fault::Error)
    }
    /// Publish NEW as an alias of BASE once `defvaralias` has validated
    /// it. nil and t are immediates in Romacs, so an alias of either targets
    /// the named slot, holding its own constant value.
    pub fn make_variable_alias(&mut self, new: Value, base: Value) -> std::result::Result<(), Fault> {
        let slot = self.symbol_slot(new)?;
        self.write(crate::watchers::NativeWrite { kind: crate::watchers::WriteKind::Alias, slot, value: base })
    }
    /// `make_variable_alias` once NEW's watchers have been told.
    pub(in crate::prim) fn alias_now(&mut self, new: usize, base: Value) -> std::result::Result<(), Fault> {
        let base = if base == Value::NIL || base == Value::TRUE {
            let slot = self.vm.slot(if base == Value::NIL { "nil" } else { "t" });
            self.vm.set_var(slot, base);
            slot
        } else {
            let slot = self.symbol_slot(base)?;
            // GNU binds an interned keyword to itself (lread.c intern);
            // Romacs self-evaluates keywords without a value cell, so give
            // the cell its GNU value before an alias can read it.
            if self.vm.interned_keyword_slot(slot) && self.vm.var(slot) == Value::UNBOUND {
                self.vm.set_var(slot, base);
            }
            slot
        };
        self.vm.make_variable_alias(new, base);
        Ok(())
    }
    /// Mark SYMBOL itself special, without following its value redirect.
    /// GNU eval.c:908 also permits constant symbols; this does not write
    /// their value cells. Compiled lexical bindings, unlike interpreter
    /// environments, are not visible to GNU's lexbound_p.
    pub fn declare_variable_special(&mut self, symbol: Value) -> std::result::Result<(), Fault> {
        self.set_declared_special(symbol, true)
    }
    /// Clear the symbol's declaration without following a variable alias.
    pub fn make_variable_non_special(&mut self, symbol: Value) -> std::result::Result<(), Fault> {
        self.set_declared_special(symbol, false)
    }
    /// SYMBOL's own declaration, a Lisp write of it: nil and t are
    /// special whatever is declared (`special-variable-p`).
    fn set_declared_special(&mut self, symbol: Value, special: bool) -> std::result::Result<(), Fault> {
        if symbol == Value::NIL || symbol == Value::TRUE { return Ok(()); }
        let slot = self.symbol_slot(symbol)?;
        if self.vm.slots[slot].declared_special != special {
            self.vm.slots[slot].declared_special = special;
            self.vm.special_changes += 1;
        }
        Ok(())
    }

    /// Fset or Fset_default of a plain global variable.
    pub fn store_variable_named(&mut self, name: &str, value: Value) -> std::result::Result<(), Fault> {
        let symbol = self.intern(name);
        self.store_variable(symbol, value)
    }

    /// SYMBOL, an alias, made plain and void.
    pub fn delete_variable_alias(&mut self, symbol: Value) {
        if let Some(slot) = symbol.index_if(7).and_then(|n| n.checked_sub(1)) { self.vm.delete_variable_alias(slot); }
    }
}
