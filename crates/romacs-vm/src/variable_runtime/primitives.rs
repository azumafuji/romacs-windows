//! The legacy variable primitives. A declaration belongs to the named
//! symbol, while a value normally belongs to the end of its alias chain.
use crate::{Localness, Primitive as Op, Result, Value, VariableRedirect, Vm, forwarded, watchers, world::Access};

impl Vm {
    pub(crate) fn variable_primitive(&mut self, p: Op, start: usize, n: usize) -> Result<Value> {
        let arity = if matches!(p, Op::DefvarSetDefault | Op::Set) { 2 } else { 1 };
        if n != arity { return Err("wrong primitive arity".into()); }
        let symbol = self.mutator.stack[start];
        if p == Op::SymbolValue { return self.symbol_value(symbol); }
        if matches!(symbol, Value::NIL | Value::TRUE) {
            return match p {
                Op::SpecialVariableP => Ok(Value::TRUE),
                Op::Fboundp | Op::CustomVariableP => Ok(Value::NIL),
                _ => Err("setting constant".into()),
            };
        }
        let slot = symbol.index_if(7).and_then(|i| i.checked_sub(1)).ok_or("symbol required")?;
        match p {
            Op::Fboundp => Ok(Value::from_bool(!matches!(self.slots[slot].function, Value::UNBOUND | Value::NIL))),
            Op::SpecialVariableP => Ok(Value::from_bool(self.slot_is_special(slot))),
            Op::CustomVariableP => {
                let property = self.intern("standard-value");
                Ok(Value::from_bool(self.symbol_property(symbol, property)? != Value::NIL))
            }
            Op::DefvarFileLocal => self.defvar_file_local(slot, symbol),
            Op::Set | Op::Makunbound => {
                let value = (p == Op::Set).then(|| self.mutator.stack[start + 1]);
                self.set_or_unbind(slot, symbol, value)
            }
            Op::MakeLocalVariable => {
                self.make_local_variable(self.indirect_variable(slot))?;
                Ok(symbol)
            }
            Op::MakeVariableBufferLocal => self.make_automatic_local(self.indirect_variable(slot), start),
            Op::DefvarBoundp | Op::DefvarSetDefault => self.defvar_default(self.indirect_variable(slot), p, start, n),
            _ => Err("invalid variable primitive".into()),
        }
    }

    fn set_or_unbind(&mut self, original: usize, symbol: Value, value: Option<Value>) -> Result<Value> {
        // An alias inherits its target's constness (GNU trapped_write).
        if self.protected_variable_slot(original) { return Err("setting constant".into()); }
        if value.is_none() && matches!(self.variable_redirects.get(original), Some(Some(VariableRedirect::Alias(_)))) {
            // GNU data.c:782-786: makunbound undoes the alias and leaves its base alone.
            self.unalias_void(original);
            return Ok(symbol);
        }
        let slot = self.indirect_variable(original);
        if self.interned_keyword_slot(slot) { return Err("setting constant".into()); }
        let stored = value.unwrap_or(Value::UNBOUND);
        if self.mutator.deferred_writes.is_empty() && !self.variable_trapped(slot) {
            self.assign_variable(slot, stored)?;
        } else {
            // REENTRY(write_from_native, held): set and makunbound queue watchers for the legacy call's engine to drain. Without an engine they run at once with collection held.
            self.write_from_native(watchers::NativeWrite::set(slot, stored)).map_err(watchers::fault_text)?;
        }
        Ok(value.unwrap_or(symbol))
    }

    fn make_automatic_local(&mut self, slot: usize, start: usize) -> Result<Value> {
        match self.access_forwarding(slot) {
            Some(forwarded::Fwd::Buffer(_)) => {}
            Some(forwarded::Fwd::Tracked(_)) => {
                return self.tracked(slot, Access::Write, |vm| vm.variable_primitive(Op::MakeVariableBufferLocal, start, 1));
            }
            Some(_) => self.promote_forwarded_local(slot, false)?,
            None => {
                // GNU Fmake_variable_buffer_local: a plain void variable's
                // default becomes nil. A localized one keeps its default.
                if !self.localized(slot) && self.var(slot) == Value::UNBOUND { self.set_var(slot, Value::NIL); }
                if self.slots[slot].localness != Localness::Automatic { self.slots[slot].localness = Localness::Automatic; }
                self.declare_local(slot, Localness::Automatic);
            }
        }
        Ok(self.mutator.stack[start])
    }

    /// GNU Fdefvar (eval.c:944) tests the default before evaluating the
    /// initializer and finds its storage again afterwards.
    fn defvar_default(&mut self, slot: usize, p: Op, start: usize, n: usize) -> Result<Value> {
        let read = p == Op::DefvarBoundp;
        let fwd = self.native_forwarding(slot);
        if matches!(fwd, Some(forwarded::Fwd::Tracked(_))) {
            let access = if read { Access::SavedRead } else { Access::SavedWrite };
            return self.tracked(slot, access, |vm| vm.variable_primitive(p, start, n));
        }
        if read {
            // Built-ins are always bound. A let may hide a void toplevel value.
            let bound = fwd.is_some() || (self.var(slot) != Value::UNBOUND && self.void_saved_default(slot).is_none());
            return Ok(Value::from_bool(bound));
        }
        let value = self.mutator.stack[start + 1];
        if let Some(fwd) = fwd {
            self.set_forwarded_default(slot, fwd, value, forwarded::SetFlag::Set).map_err(forwarded::fault_text)?;
        } else if self.var(slot) != Value::UNBOUND && let Some(old) = self.void_saved_default(slot) {
            // Leave a current let intact. Only the saved default changes.
            *old = value;
        } else {
            // REENTRY(notify_watchers_at, held): defvar writes in place. A tracked variable records its saved write here, which queuing would repeat as a plain write.
            self.notify_watchers_at(slot, value, "set", Some(Value::NIL))?;
            self.set_var(slot, value);
        }
        Ok(value)
    }

    fn void_saved_default(&mut self, slot: usize) -> Option<&mut Value> {
        let at = self.default_toplevel_binding(slot)?;
        // HOST(dynamic:saved): saved-binding accessor: defvar_default checks a tracked variable first (F2)
        let old = &mut self.mutator.dynamic[at].1;
        (*old == Value::UNBOUND).then_some(old)
    }

    /// A declaration without a value at file level affects the rest of the
    /// file. Record it in macroexp--dynvars as macroexpand--all-toplevel does.
    fn defvar_file_local(&mut self, slot: usize, symbol: Value) -> Result<Value> {
        if self.mutator.file_specials.insert(self.symbol_names[slot].clone()) {
            let dynvars = self.slot("macroexp--dynvars");
            let declared = self.variable_value(dynvars)?;
            let declared = self.keymap_cons(symbol, declared);
            // REENTRY(set_variable_value, held): the file-local defvar's macroexp--dynvars in place. Its engine is not suspended, so nothing collects.
            self.set_variable_value(dynvars, declared)?;
        }
        Ok(symbol)
    }
}
