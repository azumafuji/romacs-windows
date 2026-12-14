//! Ordinary primitives first exercised by the unmodified bundled loadup.
use super::{Primitive, Result, Value, Vm, prim, symbols::MacroCell};

impl Vm {
    pub(super) fn bootstrap_primitive(&mut self, p: Primitive, start: usize, n: usize) -> Result<Value> {
        use Primitive as Op;
        match (p, &self.mutator.stack[start..start + n]) {
            (Op::List, _) => Ok(self.list_from_stack(start, n)),
            (Op::Max, _) => self.min_max::<false>(start, n, std::cmp::Ordering::Greater),
            (Op::BareSymbol, &[value]) => {
                if value.tag_is(7) || value == Value::NIL || value == Value::TRUE {
                    Ok(value)
                } else {
                    Err("symbol required".into())
                }
            }
            (Op::Fset, &[symbol, value]) => self.set_function_leaf(symbol, value).map_err(|fault| match fault {
                prim::Fault::CyclicFunctionIndirection(_) => "fset cyclic function indirection".into(),
                prim::Fault::SettingConstant(_) => "fset setting constant".into(),
                _ => "fset symbol required".into(),
            }),
            (Op::Defalias, [symbol, raw, doc @ ..]) if doc.len() <= 1 => {
                self.bootstrap_defalias(*symbol, *raw, doc.first().copied().unwrap_or(Value::NIL))
            }
            (Op::Boundp, &[Value::NIL | Value::TRUE]) => Ok(Value::TRUE),
            (Op::Boundp, &[value]) => {
                let slot = value.index(7)?.checked_sub(1).ok_or("symbol required")?;
                Ok(Value::from_bool(self.tracked_and_bound(slot) || self.variable_value(slot)? != Value::UNBOUND))
            }
            (Op::Stringp, &[value]) => Ok(Value::from_bool(self.str_view(value).is_some())),
            (Op::Member, &[item, list]) => self.bootstrap_member(item, list),
            (Op::ExpandFileName, [name, dir @ ..]) if dir.len() <= 1 => {
                self.expand_file_name_legacy(*name, dir.first().copied().unwrap_or(Value::NIL))
            }
            (Op::FileDirectoryP, &[name]) => Ok(Value::from_bool(crate::host::probe(
                crate::host::Probe::IsDir, self.source_string(name)?,
            ))),
            _ => Err("wrong primitive arity".into()),
        }
    }

    fn bootstrap_member(&self, item: Value, mut tail: Value) -> Result<Value> {
        let mut steps = 0;
        while tail != Value::NIL {
            let (car, cdr) = self.cons_pair(tail)?;
            if self.equal_text(item, car)? { return Ok(tail); }
            tail = cdr;
            steps += 1;
            if steps > self.list_limit() { return Err("circular list".into()); }
        }
        Ok(Value::NIL)
    }

    fn bootstrap_defalias(&mut self, symbol: Value, raw: Value, documentation: Value) -> Result<Value> {
        let slot = symbol.index(7)?.checked_sub(1).ok_or("symbol required")?;
        if slot >= self.slots.len() { return Err("invalid symbol".into()); }
        // data.c:993 automatic advice activation: a symbol's
        // `defalias-fset-function' stores the definition instead of
        // Ffset (nadvice keeps an autoloaded function's advice so).
        let property = self.intern("defalias-fset-function");
        let hook = self.symbol_property(symbol, property)?;
        if hook != Value::NIL {
            self.autoload_note_defalias(slot);
            let tail = self.alloc_cons(raw, documentation);
            let value = self.alloc_cons(hook, tail);
            let write = crate::watchers::NativeWrite { kind: crate::watchers::WriteKind::Defalias, slot, value };
            // REENTRY(write_from_native, held): defalias-fset-function: queued for the legacy call's engine, which always runs here, so the hook runs at the drain; with no engine it would run at once, the list rooted in `perform_write`'s frame
            self.write_from_native(write).map_err(crate::watchers::fault_text)?;
            return Ok(symbol);
        }
        let (definition, cell) = self.bootstrap_definition(raw)?;
        self.autoload_note_defalias(slot);
        self.check_defalias_chain(symbol, raw)?;
        self.define_function(slot, definition, cell)?;

        // GNU data.c defalias attaches (defun . SYMBOL) for symbol-file.
        let defun = self.intern("defun");
        let entry = self.alloc_cons(defun, symbol);
        self.attach_load_history(entry)?;
        if documentation != Value::NIL {
            let property = self.intern("function-documentation");
            self.put_symbol_property(symbol, property, documentation)?;
        }
        Ok(symbol)
    }

    /// Ffset (data.c:928) keeps lists other than macro descriptors intact.
    fn bootstrap_definition(&self, raw: Value) -> Result<(Value, MacroCell)> {
        if raw.tag_is(3) && self.resolve_keymap(raw).is_none() {
            let (head, tail) = self.cons_pair(raw)?;
            if let Some(index) = head.index_if(7)
                && self.symbol_names.get(index.saturating_sub(1)).is_some_and(|name| name == "macro")
            {
                return Ok((tail, MacroCell::Given(raw)));
            }
        }
        Ok((raw, MacroCell::No))
    }

    fn check_defalias_chain(&mut self, symbol: Value, mut target: Value) -> Result<()> {
        // defalias stores through Ffset (data.c:997), which refuses a
        // symbol chain reaching SYMBOL before writing (data.c:910-913).
        // Only a symbol DEFINITION is walked; `(macro . S)` is a cons.
        let mut seen = std::collections::HashSet::new();
        while target != Value::NIL && (target == Value::TRUE || target.tag_is(7)) {
            if target == symbol || !seen.insert(target.0) {
                return Err("defalias cyclic function indirection".into());
            }
            let next = if target == Value::TRUE {
                self.slot("t")
            } else {
                target.index(7)?.checked_sub(1).ok_or("symbol required")?
            };
            target = self.slots.get(next).map_or(Value::NIL, |s| s.function);
            if target == Value::UNBOUND {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Primitive, Result, Value, Vm};

    fn defalias(vm: &mut Vm, args: &[Value]) -> Result<Value> {
        vm.mutator.stack.enter_kernel(args);
        let result = vm.bootstrap_primitive(Primitive::Defalias, 0, args.len());
        vm.mutator.stack.leave_kernel();
        result
    }

    #[test]
    fn defalias_checks_the_raw_chain_and_preserves_a_macro_cell() {
        let mut vm = Vm::new();
        let symbol = vm.intern("bootstrap-target");
        let slot = vm.slot("bootstrap-target");
        let alias = vm.intern("bootstrap-alias");
        assert_eq!(defalias(&mut vm, &[alias, symbol]), Ok(alias));
        let tag = vm.intern("macro");
        let cell = vm.alloc_cons(tag, alias);
        assert_eq!(defalias(&mut vm, &[symbol, cell, Value::TRUE]), Ok(symbol));
        let doc = vm.intern("function-documentation");
        assert_eq!(vm.symbol_property(symbol, doc), Ok(Value::TRUE));
        for (args, message) in [
            (&[symbol][..], "wrong primitive arity"),
            (&[symbol, alias][..], "defalias cyclic function indirection"),
        ] {
            assert_eq!(defalias(&mut vm, args), Err(message.into()));
            assert_eq!(vm.slots[slot].macro_cell, cell);
            assert_eq!(vm.slots[slot].function, alias);
        }
    }
}
