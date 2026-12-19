//! Running a primitive through the engine, from entry to a value, a
//! continuation, or a signal. Leaf calls cannot collect.

use super::{
    Body, Fault, GENERATED, Leaf, LeafBody, Out, PRIMITIVES, PrimDesc, Result, Step, Then, Value,
    Vm, generated, prims,
};

/// A reading primitive's OUTCOME, written where its caller reads it: the value
/// first in OUT, or a signal's condition and data after it. The condition
/// stays nil when the escape waits in `propagated_escape`. Whether it signalled.
pub(crate) fn land(vm: &mut Vm, out: &crate::gc::RootFrame, outcome: Out) -> bool {
    match outcome {
        Ok(value) => {
            vm.set_rooted(out, 0, value);
            false
        }
        Err(fault) => {
            if let Some((condition, data)) = vm.step_fault(fault) {
                vm.set_rooted(out, 1, condition);
                vm.set_rooted(out, 2, data);
            }
            true
        }
    }
}

/// A watcher that is a native leaf subr, which can run at a write point
/// without re-entering the engine. Symbols are resolved to their function.
pub(crate) fn native_watcher(vm: &Vm, mut watcher: Value) -> Option<&'static PrimDesc> {
    for _ in 0..64 {
        if let Some(d) = generated(watcher) { return matches!(d.body, Body::Leaf(_)).then_some(d); }
        let slot = watcher.index_if(7)?.checked_sub(1)?;
        watcher = vm.slots.get(slot)?.function;
    }
    None
}
/// `Leaf::alias_now`, for a write the watchers have heard (`Vm::perform_write`).
pub(crate) fn alias_now(vm: &mut Vm, new: usize, base: Value) -> std::result::Result<(), Fault> {
    Leaf::new(vm).alias_now(new, base)
}
/// `Leaf::clear_local_slot`, likewise.
pub(crate) fn clear_local_slot(vm: &mut Vm, slot: usize, buffer: Value) -> std::result::Result<(), Fault> {
    Leaf::new(vm).clear_local_slot(slot, buffer)
}
pub(crate) fn call_native_watcher(vm: &mut Vm, watcher: Value, args: &[Value]) -> crate::Result<()> {
    let Some(d) = native_watcher(vm, watcher) else { return Err("Romacs VM variable watcher is not a native subr".into()); };
    let Body::Leaf(f) = d.body else { unreachable!("native_watcher checks the body") };
    let (condition, data) = if let Err(signal) = vm.arity_check(d, watcher, args.len()) {
        signal
    } else {
        match vm.outside_quit_scope(|vm| no_collection(vm, |vm| f(&mut Leaf::new(vm), args))) {
            Ok(_) => return Ok(()),
            Err(Fault::Escape) => return Err(format!("variable watcher {} signalled", d.name)),
            Err(fault) => vm.fault(fault),
        }
    };
    // funcall_subr passes the watcher's own signal through the write.
    vm.mutator.propagated_escape = Some(crate::threaded::Escape::Signal(condition, data));
    Err(format!("variable watcher {} signalled", d.name))
}

/// Run `run` with the VM and assert, in debug builds, that it did not collect.
/// Every leaf body and T2 continuation goes through here: Values held in Rust
/// locals during the call are valid only because nothing in it can collect.
pub(super) fn no_collection<R>(vm: &mut Vm, run: impl FnOnce(&mut Vm) -> R) -> R {
    #[cfg(debug_assertions)]
    let before = vm.gc.stats.collections;
    let out = run(vm);
    #[cfg(debug_assertions)]
    assert_eq!(
        vm.gc.stats.collections, before,
        "a primitive leaf reached a collection point"
    );
    out
}

impl Vm {
    /// NAME under the user's home, as fileio.c expands `~' and `~/REST'
    /// (`get_homedir'): the home directory, joined to REST. None for any
    /// other name, `~user' included. No file name handler is asked.
    pub(crate) fn expand_home_name(&mut self, name: &str) -> crate::Result<Option<String>> {
        let Some(rest) = name.strip_prefix('~').filter(|rest| rest.is_empty() || rest.starts_with('/') || (cfg!(windows) && rest.starts_with('\\'))) else { return Ok(None) };
        let home = no_collection(self, |vm| prims::expand_file_name::home_directory(&mut Leaf::new(vm)));
        let home = match home {
            Ok(home) => home,
            Err(fault) => {
                let (condition, data) = self.fault(fault);
                self.mutator.propagated_escape = Some(crate::threaded::Escape::Signal(condition, data));
                return Err("expand-file-name signalled".into());
            }
        };
        let mut joined = String::from_utf8_lossy(&home).into_owned();
        if joined.is_empty() { joined.push('/'); }
        if joined.ends_with('/') && rest.starts_with(['/', '\\']) { joined.pop(); }
        joined.push_str(rest);
        Ok(Some(joined))
    }

    /// The legacy `expand-file-name` row (kept for its ordinal) runs the
    /// defsubr's expansion, refusing where a file name handler would be called.
    pub(crate) fn expand_file_name_legacy(&mut self, name: Value, default: Value) -> crate::Result<Value> {
        let expanded = no_collection(self, |vm| prims::expand_file_name::expand(&mut Leaf::new(vm), name, default));
        match expanded {
            Ok(Some(value)) => Ok(value),
            Ok(None) => Err("Romacs VM expand-file-name matching file name handler is unsupported".into()),
            Err(fault) => {
                let (condition, data) = self.fault(fault);
                self.mutator.propagated_escape = Some(crate::threaded::Escape::Signal(condition, data));
                Err("expand-file-name signalled".into())
            }
        }
    }
    /// load-with-code-conversion for a source without a coding cookie that
    /// is not UTF-8: the detection walk over the coding priority, as
    /// `insert-file-contents' decides, then the chosen system's decoding,
    /// as internal multibyte text (raw-text's bytes as raw-byte characters).
    /// `last-coding-system-used' is left as it was.
    pub(crate) fn detected_source(&mut self, bytes: &[u8]) -> crate::Result<Vec<u8>> {
        let decoded = no_collection(self, |vm| {
            let mut cx = Leaf::new(vm);
            let undecided = cx.intern("undecided");
            let spec = cx.coding_spec(undecided)?;
            if spec == Value::NIL { return Err(Fault::Error("no undecided coding system to detect with".into())) }
            let attrs = cx.vector_get(spec, Value::integer(0).unwrap())?;
            let found = cx.coding_detect(bytes, attrs)?.0.unwrap_or(undecided);
            let last = cx.intern("last-coding-system-used");
            let previous = cx.variable_value(last)?.unwrap_or(Value::NIL);
            let string = cx.make_string(bytes.to_vec(), false);
            let decoded = cx.coding_convert_string(string, found, Value::NIL, Value::NIL, false);
            cx.store_variable(last, previous)?;
            let view = cx.string_view(decoded?)?;
            if view.is_multibyte() { return Ok(view.bytes().to_vec()) }
            let mut out = Vec::with_capacity(view.bytes().len());
            for &byte in view.bytes() {
                let mut encoded = [0; 5];
                let code = if byte < 128 { u32::from(byte) } else { crate::lstring::BYTE8_OFFSET + u32::from(byte) };
                let n = crate::lstring::char_string(code, &mut encoded);
                out.extend_from_slice(&encoded[..n]);
            }
            Ok(out)
        });
        decoded.map_err(|fault| {
            let (condition, data) = self.fault(fault);
            let text = format!("source coding detection signalled {}", self.display(condition).unwrap_or_default());
            self.mutator.propagated_escape = Some(crate::threaded::Escape::Signal(condition, data));
            text
        })
    }
    /// Legacy fset shares the checked Leaf cell writer without exposing Vm to leaves.
    pub(crate) fn set_function_leaf(
        &mut self,
        symbol: Value,
        definition: Value,
    ) -> std::result::Result<Value, Fault> {
        no_collection(self, |vm| {
            Leaf::new(vm).set_symbol_function(symbol, definition)
        })
    }
    pub(crate) fn register_generated(&mut self) {
        for (i, d) in GENERATED.iter().enumerate() {
            let slot = self.slot(d.name);
            self.slots[slot].function = Value::reference(PRIMITIVES.len() + i, 6);
        }
    }
    /// Enter one generated primitive. Arity and every fault become GNU
    /// condition+data, except `Fault::Escape` (None), whose escape waits in
    /// `propagated_escape`. A leaf's value comes back as `Step::Done`.
    pub(crate) fn call_generated(
        &mut self,
        target: Value,
        start: usize,
        count: usize,
    ) -> std::result::Result<Step, Option<(Value, Value)>> {
        let d = generated(target).expect("generated primitive");
        debug_assert!(!self.mutator.native_quit, "{} entered inside a caller's quit scope", d.name);
        self.arity_check(d, target, count)?;
        // Copied off the register stack, which the body may widen; on the
        // native stack for the common argument counts.
        let mut small = [Value::NIL; 8];
        let heap;
        let args: &[Value] = if count <= small.len() {
            small[..count].copy_from_slice(&self.mutator.stack[start..start + count]);
            &small[..count]
        } else {
            heap = self.mutator.stack[start..start + count].to_vec();
            &heap
        };
        self.turn_claims.enter();
        let step = crate::gap_probe::within(self, move || d.name, |vm| no_collection(vm, |vm| {
            let mut cx = Leaf::new(vm);
            match d.body {
                Body::Leaf(f) => f(&mut cx, args).map(Step::Done),
                Body::Call(f) => f(&mut cx, args),
                Body::Reader(_) => unreachable!("a reading primitive is lent from its engine (`read_body`)"),
            }
        }));
        self.turn_claims.parks = false;
        self.entry_step(step, target, args)
    }
    /// A primitive TARGET's outcome at its entry with ARGS: a refused claim
    /// parks to call it again (`turn_claims::park_for_claim`).
    fn entry_step(&mut self, step: std::result::Result<Step, Fault>, target: Value, args: &[Value]) -> std::result::Result<Step, Option<(Value, Value)>> {
        match step {
            Err(Fault::Claim(buffer, written)) => Ok(crate::turn_claims::park_for_claim(buffer, written, target, args)),
            step => step.map_err(|fault| self.step_fault(fault)),
        }
    }
    /// The arity error D, the generated primitive TARGET, raises for ARGC
    /// arguments, if it does.
    fn arity_check(&mut self, d: &PrimDesc, target: Value, argc: usize) -> std::result::Result<(), (Value, Value)> {
        if d.accepts(argc) { return Ok(()); }
        let count = Value::integer(argc).unwrap();
        Err(self.fault(Fault::WrongNumberOfArguments(target, count)))
    }
    /// The reading primitive TARGET's index, for `reader_body`, once ARGC
    /// arguments pass its arity.
    pub(crate) fn reading_primitive(&mut self, target: Value, argc: usize) -> std::result::Result<usize, Option<(Value, Value)>> {
        let d = generated(target).expect("generated primitive");
        self.arity_check(d, target, argc)?;
        Ok(target.index_if(6).expect("a subr"))
    }
    /// F on ARGS, with no activation or `Step`: the value, or UNBOUND with
    /// FAULT set. ARGS are the caller's registers, read in place: no
    /// collection runs while F does, and Lisp F runs uses a stack set aside
    /// above them, so nothing writes them meanwhile.
    #[inline(never)]
    pub(crate) fn leaf_value(&mut self, f: LeafBody, args: &[Value], fault: &mut Option<Fault>) -> Value {
        debug_assert!(!self.mutator.native_quit, "a site leaf entered inside a caller's quit scope");
        self.turn_claims.enter();
        let value = no_collection(self, |vm| f(&mut Leaf::new(vm), args));
        self.turn_claims.parks = false;
        match value {
            Ok(value) => value,
            Err(failed) => {
                *fault = Some(failed);
                Value::UNBOUND
            }
        }
    }
    /// A leaf TARGET's fault with ARGS, as `call_generated` reports one.
    pub(crate) fn leaf_step(&mut self, fault: Fault, target: Value, args: &[Value]) -> std::result::Result<Step, Option<(Value, Value)>> {
        self.entry_step(Err(fault), target, args)
    }
    /// Run a T2 continuation with the callback's value and the saved registers.
    /// Like `leaf_value`, keep its indirect call separate from opcode dispatch.
    #[inline(never)]
    pub(crate) fn resume_generated(
        &mut self, then: Then, result: Value, saved: &[Value],
    ) -> std::result::Result<Step, Option<(Value, Value)>> {
        crate::gap_probe::within(self, move || "(continuation)", |vm| no_collection(vm, |vm| then(&mut Leaf::new(vm), result, saved)))
            .map_err(|fault| self.step_fault(fault))
    }
    fn step_fault(&mut self, fault: Fault) -> Option<(Value, Value)> {
        (!matches!(fault, Fault::Escape)).then(|| self.fault(fault))
    }
    fn take_watcher_signal(&mut self) -> (Value, Value) {
        match self.mutator.propagated_escape.take() {
            Some(crate::threaded::Escape::Signal(condition, data)) => (condition, data),
            Some(crate::threaded::Escape::Error { condition, object, .. }) => {
                (condition, self.cons_pair(object).expect("normalized signal object").1)
            }
            _ => {
                let text = self.make_lisp_string(b"Romacs VM variable watcher escape was lost".to_vec(), false);
                self.condition("error", &[text])
            }
        }
    }
    /// FAULT as condition+data. A pending `Fault::Escape` is taken and
    /// signalled afresh, by callers that cannot resume it.
    pub(crate) fn fault(&mut self, fault: Fault) -> (Value, Value) {
        match fault {
            Fault::Escape => self.take_watcher_signal(),
            // Raised only where it parks (`claim_write`'s `parks`).
            Fault::Claim(..) => {
                debug_assert!(false, "a refused claim reached no primitive's entry");
                let text = self.make_lisp_string(b"Buffer is busy".to_vec(), false);
                self.condition("error", &[text])
            }
            Fault::Wrong(pred, v) => {
                let p = self.intern(pred);
                self.condition("wrong-type-argument", &[p, v])
            }
            Fault::TypeMismatch(a, b) => self.condition("type-mismatch", &[a, b]),
            Fault::NotUnicode(v) => self.condition("not-unicode-string", &[v]),
            Fault::Error(message) => {
                let text = self.make_lisp_string(message.into_bytes(), true);
                self.condition("error", &[text])
            }
            Fault::EndOfFile => self.condition("end-of-file", &[]),
            Fault::Signal(condition, data) => (condition, data),
            Fault::ReadSyntax(message) => {
                let text = self.make_lisp_string(message.into_bytes(), true);
                self.condition("invalid-read-syntax", &[text])
            }
            Fault::Circular(v) => self.condition("circular-list", &[v]),
            Fault::Range1(a) => self.condition("args-out-of-range", &[a]),
            Fault::Range(a, b) => self.condition("args-out-of-range", &[a, b]),
            Fault::Range3(a, b, c) => self.condition("args-out-of-range", &[a, b, c]),
            Fault::VoidFunction(f) => self.condition("void-function", &[f]),
            Fault::VoidVariable(symbol) => self.condition("void-variable", &[symbol]),
            Fault::CyclicFunctionIndirection(symbol) => {
                self.condition("cyclic-function-indirection", &[symbol])
            }
            Fault::CyclicVariableIndirection(symbol) => {
                self.condition("cyclic-variable-indirection", &[symbol])
            }
            Fault::WrongNumberOfArguments(f, count) => {
                self.condition("wrong-number-of-arguments", &[f, count])
            }
            Fault::SettingConstant(symbol) => self.condition("setting-constant", &[symbol]),
        }
    }
    fn condition(&mut self, name: &str, data: &[Value]) -> (Value, Value) {
        let c = self.intern(name);
        (c, self.list_value(data))
    }
    /// Evaluate the VM's own Lisp (`prims::PRELUDES`) as the runtime tree
    /// holds it: callback loops written in Lisp over leaf cursors, so their
    /// state is registers, and the Lisp of the process, inotify, isolate and
    /// window-change primitives. Its definitions stand in for GNU's C, so no
    /// `load-history` entry names them. A world build records what it read;
    /// a file that signals, or a process with no runtime tree, gets an error
    /// naming the file or the reason, and none runs a copy compiled into the
    /// executable.
    pub(crate) fn install_lisp_prelude_raw(&mut self) -> Result<Value> {
        let mut value = Value::NIL;
        for &path in prims::PRELUDES {
            let file = crate::host::runtime_lisp(path)?;
            let source = crate::host::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            // REENTRY(eval_source_raw, boundary): VM setup: no caller Values
            value = self.eval_source_raw(&source).map_err(|e| format!("{}: {e}", file.display()))?;
        }
        Ok(value)
    }
}
