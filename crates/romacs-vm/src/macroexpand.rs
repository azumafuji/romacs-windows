//! GNU eval.c Fmacroexpand: shallow, repeated expansion with an identity stop.
use super::{Form, HashSet, Primitive, Result, Value, Vm, macro_record::MacroUse, names::Names};

enum MacroHead {
    Ordinary,
    Expander(Value),
    /// A named definition or a literal head such as `((macro lambda ...) ...)`.
    Definition { symbol: Option<Value>, value: Value },
}

fn macro_symbol_slot(names: &Names, symbol: Value) -> Option<usize> {
    match symbol {
        Value::NIL => names.get("nil").copied(),
        Value::TRUE => names.get("t").copied(),
        _ => symbol.index_if(7)?.checked_sub(1),
    }
}

impl Vm {
    fn macroexpand_fault<T>(&mut self, name: &str, data: &[Value]) -> Result<T> {
        Err(self.signal_error(name, data, format!("{name} in macroexpand")))
    }

    // Fassq ignores non-cons entries, stops at the first match, and reports
    // the original improper list rather than its final tail.
    fn macro_environment_entry(
        &mut self,
        symbol: Value,
        environment: Value,
    ) -> Result<Option<Value>> {
        let mut tail = environment;
        let mut seen = HashSet::default();
        while tail != Value::NIL {
            if !seen.insert(tail.0) {
                return self.macroexpand_fault("circular-list", &[environment]);
            }
            let Ok((entry, next)) = self.cons_pair(tail) else {
                let listp = self.intern("listp");
                return self.macroexpand_fault("wrong-type-argument", &[listp, environment]);
            };
            if let Ok((key, expander)) = self.cons_pair(entry)
                && self.lisp_eq(key, symbol) {
                return Ok(Some(expander));
            }
            tail = next;
        }
        Ok(None)
    }

    /// Shared with `source_cache`'s compiler expansion. Call the resolved
    /// function object, not the head symbol (and never `macroexpand` itself).
    /// Keep quoted argument objects intact and make the wrapper request-owned.
    pub(super) fn call_macro_expander(&mut self, function: Value, args: &[Value]) -> Result<Value> {
        let lambda = self.intern("lambda");
        if self.cons_pair_if(function).is_some_and(|(head, _)| head == lambda) {
            let form = self.expansion_form(function, 0)?;
            let form = Form::List(vec![Form::Sym("function".into()), form]);
            // REENTRY(compile_request, held): an open compiler builder holds collection
            let entry = self.compile_request(&form)?.0;
            // ARGS are rooted across making the closure and read back.
            let frame = self.root_frame(args);
            self.mutator.propagate_next = true;
            // REENTRY(execute_raw, rooted): ARGS are a frame across making the closure, read back
            let result = self.execute_raw(entry);
            self.release_request_entry(entry);
            self.mutator.propagate_next = false;
            let args = self.rooted_values(&frame).to_vec();
            self.drop_frame(frame);
            // REENTRY(reader_call, clean): FUNCTION and ARGS are the call's own, rooted by it
            return self.reader_call(result?, &args);
        }
        // REENTRY(reader_call, clean): FUNCTION and ARGS are the call's own, rooted by it
        self.reader_call(function, args)
    }

    pub(super) fn macroexpand_primitive(&mut self, args: &[Value]) -> Result<Value> {
        if args.is_empty() || args.len() > 2 {
            let name = Primitive::Macroexpand.value();
            let count = Value::integer(args.len())?;
            return self.macroexpand_fault("wrong-number-of-arguments", &[name, count]);
        }
        // REENTRY(macroexpand_value, clean): ARGS are not used after the expansion
        self.macroexpand_value(args[0], args.get(1).copied().unwrap_or(Value::NIL))
    }

    /// Resolve aliases in order, looking for a local binding before reading
    /// each global cell. No Lisp runs until the caller has the definition.
    fn macro_head(&mut self, head: Value, environment: Value, cells: &mut Vec<MacroUse>) -> Result<MacroHead> {
        let mut value = self.sympos_bare(head);
        let mut symbol = None;
        let mut aliases = HashSet::default();
        while value.tag_is(7) || matches!(value, Value::NIL | Value::TRUE) {
            symbol = Some(value);
            if !aliases.insert(value.0) {
                return self.macroexpand_fault("cyclic-function-indirection", &[value]);
            }
            if let Some(binding) = self.macro_environment_entry(value, environment)? {
                return Ok(if binding == Value::NIL { MacroHead::Ordinary } else { MacroHead::Expander(binding) });
            }
            let Some(slot) = macro_symbol_slot(&self.names, value) else {
                return Ok(MacroHead::Ordinary);
            };
            let cell = &self.slots[slot];
            cells.push((slot, cell.version));
            if self.is_macro(slot) {
                return Ok(MacroHead::Expander(cell.function));
            }
            value = self.sympos_bare(cell.function);
            if matches!(value, Value::NIL | Value::UNBOUND) {
                return Ok(MacroHead::Ordinary);
            }
        }
        Ok(MacroHead::Definition { symbol, value })
    }

    /// The load may have installed an alias to a native macro. Keep the
    /// earlier alias links and replace the autoload cell with its new chain.
    fn loaded_expander(
        &self, symbol: Option<Value>, loaded: Value, marker: Value, cells: &mut Vec<MacroUse>,
    ) -> Option<Value> {
        if let Some(slot) = symbol.and_then(|s| macro_symbol_slot(&self.names, s)) {
            cells.pop();
            cells.extend(self.alias_cells(slot));
            let &(end, _) = cells.last()?;
            if self.is_macro(end) {
                return Some(self.slots[end].function);
            }
        }
        let (kind, function) = self.cons_pair_if(loaded)?;
        (kind == marker).then_some(function)
    }

    /// A step can run Lisp twice. The frame holds the current form and
    /// environment until success or error, including an identity stop.
    fn macroexpand_value(&mut self, form: Value, environment: Value) -> Result<Value> {
        let frame = self.root_frame(&[form, environment]);
        let result = self.macroexpand_steps(&frame);
        let [form, _] = self.release_frame(frame);
        result.map(|()| form)
    }

    fn macroexpand_steps(&mut self, frame: &crate::gc::RootFrame) -> Result<()> {
        for _ in 0..4096 {
            let Some((head, _)) = self.cons_pair_if(self.rooted(frame, 0)) else {
                return Ok(());
            };
            let mut cells = Vec::new();
            let expander = match self.macro_head(head, self.rooted(frame, 1), &mut cells)? {
                MacroHead::Ordinary => None,
                MacroHead::Expander(function) => Some(function),
                MacroHead::Definition { symbol, value } => {
                    let marker = self.intern("macro");
                    // REENTRY(autoload_do_load, rooted): the frame holds form and environment. Only symbol identities cross.
                    let loaded = self.autoload_do_load(value, symbol.unwrap_or(value), marker)?;
                    self.loaded_expander(symbol, loaded, marker, &mut cells)
                }
            };
            let Some(expander) = expander else { return Ok(()) };
            self.macro_record.record_uses(&cells, self.mutator.expanding.len());
            // apply1 validates the argument spine only after a macro is found.
            let arguments = self.cons_pair(self.rooted(frame, 0))?.1;
            let Ok(args) = self.list_values(arguments) else {
                let listp = self.intern("listp");
                return self.macroexpand_fault("wrong-type-argument", &[listp, arguments]);
            };
            // REENTRY(call_macro_expander, rooted): the frame holds the form and environment, both read back
            let newform = self.call_macro_expander(expander, &args)?;
            if newform == self.rooted(frame, 0) {
                return Ok(());
            }
            self.set_rooted(frame, 0, newform);
        }
        Err("macro expansion limit exceeded".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(setup: &str, expression: &str, expected: &str) {
        let mut vm = Vm::new();
        if !setup.is_empty() {
            vm.eval_source_raw(setup).unwrap();
        }
        let result = vm.eval_source_raw(expression).unwrap();
        assert_eq!(vm.display(result).unwrap(), expected, "{expression}");
    }

    // GNU 32.0.50, commit 45b0f7699df36b3849edc3bdef37d4cb9e75b9ea,
    // eval.c:1283-1349. All expressions are also replayed by the optional
    // live-pin test below; no dumped Lisp helper implementation is substituted.
    const CASES: &[(&str, &str, &str)] = &[
        (
            "",
            "(list (fboundp 'macroexpand) (functionp 'macroexpand))",
            "(t t)",
        ),
        (
            "(defmacro mx-a (x) (list 'quote x))",
            "(macroexpand '(list (mx-a payload)))",
            "(list (mx-a payload))",
        ),
        (
            "(defun mx-helper (x) (list 'quote x)) (defalias 'mx-helper-alias 'mx-helper)",
            "(macroexpand '(mx-env 31) '((mx-env . mx-helper-alias)))",
            "(quote 31)",
        ),
        (
            "",
            "(macroexpand '(nil 31) '((nil . (lambda (x) (list 'quote x)))))",
            "(quote 31)",
        ),
        (
            "",
            "(macroexpand '((macro lambda (x) (list 'quote x)) 31))",
            "(quote 31)",
        ),
        (
            "",
            "(list (macroexpand 17 'bad) (macroexpand '(unknown 1)) (funcall 'macroexpand '(unknown 2)))",
            "(17 (unknown 1) (unknown 2))",
        ),
        (
            "(defmacro mx-a (x) (list 'mx-b x)) (defmacro mx-b (x) (list 'quote x))",
            "(macroexpand '(mx-a payload))",
            "(quote payload)",
        ),
        (
            "(defmacro mx-a (x) (list 'quote x))",
            "(macroexpand '(mx-a payload) '((mx-a)))",
            "(mx-a payload)",
        ),
        (
            "(defmacro mx-a (x) (list 'quote x)) (defalias 'mx-alias 'mx-a)",
            "(macroexpand '(mx-alias payload) '((mx-a . (lambda (x) (list 'quote (list 'override x))))))",
            "(quote (override payload))",
        ),
        (
            "(defmacro mx-a (x) (list 'quote x)) (defalias 'mx-alias 'mx-a)",
            "(macroexpand '(mx-alias payload) '((mx-alias) (mx-a . (lambda (x) 42))))",
            "(mx-alias payload)",
        ),
        (
            "",
            "(macroexpand '(mx-local 8) '((ignored . nil) mx-local (mx-local . (lambda (x) (list 'quote x))) (mx-local)))",
            "(quote 8)",
        ),
        (
            "",
            "(let ((f '(mx-self 1))) (eq f (macroexpand f (list (cons 'mx-self (lambda (&rest xs) f))))))",
            "t",
        ),
        (
            "",
            "(let ((x (list 'unknown (list 1)))) (eq x (macroexpand x)))",
            "t",
        ),
        (
            "",
            "(let ((x (list 1))) (eq x (macroexpand (list 'mx-id x) '((mx-id . (lambda (x) x))))))",
            "t",
        ),
        (
            "",
            "(condition-case e (macroexpand '(mx-bad) '((mx-bad . 42))) (error e))",
            "(invalid-function 42)",
        ),
        (
            "",
            "(condition-case e (macroexpand '(unknown) 'bad) (error e))",
            "(wrong-type-argument listp bad)",
        ),
        (
            "",
            "(condition-case e (macroexpand '(unknown) '((other) . bad)) (error e))",
            "(wrong-type-argument listp ((other) . bad))",
        ),
        (
            "",
            "(condition-case e (macroexpand '(mx-error) '((mx-error . (lambda () (signal 'arith-error '(payload)))))) (error e))",
            "(arith-error payload)",
        ),
        (
            "",
            "(catch 'done (macroexpand '(mx-throw) '((mx-throw . (lambda () (throw 'done 93))))))",
            "93",
        ),
        (
            "",
            "(condition-case e (funcall 'macroexpand) (error (list (car e) (functionp (car (cdr e))) (car (cdr (cdr e))))))",
            "(wrong-number-of-arguments t 0)",
        ),
        (
            "",
            "(condition-case e (macroexpand '(mx-dot . 7) '((mx-dot . (lambda (&rest xs) xs)))) (error e))",
            "(wrong-type-argument listp 7)",
        ),
        (
            "",
            "(macroexpand '((lambda (x) x) 1) 'bad)",
            "((lambda (x) x) 1)",
        ),
    ];

    #[test]
    fn macroexpand_gnu_contract() {
        for &(setup, expression, expected) in CASES {
            check(setup, expression, expected);
        }
    }

    #[test]
    fn a_failing_expander_releases_its_roots_after_collection() {
        let mut vm = Vm::new();
        vm.set_gc_stress(1);
        let before = vm.heap_stats().collections;
        let value = vm.eval_source_raw(
            "(let ((x (list 'payload)))
               (condition-case e
                   (macroexpand (list 'mx-first x)
                     '((mx-first . (lambda (x) (garbage-collect) (list 'mx-next x)))
                       (mx-next . (lambda (x) (signal 'arith-error (list x))))))
                 (arith-error (eq x (car (cdr e))))))",
        ).unwrap();
        assert_eq!(value, Value::TRUE);
        assert!(vm.heap_stats().collections > before + 1);
        assert!(vm.mutator.external_roots.is_empty());
        assert!(vm.mutator.propagated_escape.is_none());
    }

    #[test]
    fn macroexpand_autoload_and_shadow() {
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path();
        std::fs::write(dir.join("mx-load.el"), "(defmacro mx-loaded (x) (list 'quote (list 'loaded x)))\n(defalias 'mx-auto 'mx-loaded)\n").unwrap();
        let mut vm = Vm::new();
        vm.set_load_path(&[dir.to_owned()]).unwrap();
        let setup =
            "(autoload 'mx-auto \"mx-load\" nil nil 'macro) (defalias 'mx-auto-alias 'mx-auto)";
        let expression = "(list (macroexpand '(mx-auto-alias 9) '((mx-auto))) (car (symbol-function 'mx-auto)) (macroexpand '(mx-auto-alias 9)) (macroexpand '(mx-auto-alias 10)))";
        vm.eval_source_raw(setup).unwrap();
        let value = vm.eval_source_raw(expression).unwrap();
        let expected = "((mx-auto-alias 9) autoload (quote (loaded 9)) (quote (loaded 10)))";
        assert_eq!(vm.display(value).unwrap(), expected);
        if let Ok(oracle) = std::env::var("ROMACS_GNU_ORACLE") {
            let source = format!(
                "(let ((print-quoted nil) (load-path (cons {dir:?} load-path))) {setup} (prin1 {expression}))"
            );
            let output = std::process::Command::new(oracle)
                .args(["--batch", "-Q", "--eval", &source])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(String::from_utf8_lossy(&output.stdout), expected);
        }
    }

    #[test]
    fn macroexpand_live_pin() {
        let Ok(oracle) = std::env::var("ROMACS_GNU_ORACLE") else {
            return;
        };
        assert!(
            oracle.contains("45b0f7699df36b3849edc3bdef37d4cb9e75b9ea"),
            "wrong GNU pin: {oracle}"
        );
        for &(setup, expression, expected) in CASES {
            // Compare structure without GNU's quote-printing shorthand.
            let output = std::process::Command::new(&oracle)
                .args([
                    "--batch",
                    "-Q",
                    "--eval",
                    &format!("(let ((print-quoted nil)) {setup} (prin1 {expression}))"),
                ])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{expression}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                String::from_utf8_lossy(&output.stdout),
                expected,
                "{expression}"
            );
        }
    }
}
