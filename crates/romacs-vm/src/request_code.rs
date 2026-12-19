//! Request-owned code uses stable slots. Explicit compile handles remain pinned.
use super::{Arc, Binding, Form, Function, LocalSpecials, Name, NameMap, Node, Result, Value, Vm, functions::Functions};

#[derive(Default, romacs_snapshot::Snapshot)]
pub(super) struct RequestCode {
    pub(super) permanent: Vec<bool>,
    pub(super) live: Vec<bool>,
    free: Vec<usize>,
    /// Stable ids whose original instructions may still be on the stack.
    obsolete: Vec<usize>,
    compiling: bool,
    compiled: Vec<usize>,
    /// Request functions that may have become garbage since the last
    /// collection, which only a collection can retire (`counted`).
    since_collection: usize,
    /// By function, whether it counts in `since_collection`. An install
    /// counts until its entry is released as its request returns
    /// (`release_request_entry`) or it becomes a definition (with the
    /// closures its code makes), which its symbol keeps live; a lazily held
    /// body never counts, being live with its function. A definition
    /// another one replaces counts again (`charge_definition`).
    counted: Vec<bool>,
    /// Request entries released by a continuation of the engine that ran
    /// them (Lisp's `eval`), freed by that engine at its next step
    /// (`threaded::release_requests`), which drops its own lowering first.
    pub(super) released: Vec<usize>,
}

impl RequestCode {
    /// The function ids free for a request to take.
    pub(super) fn free_ids(&self) -> &[usize] {
        &self.free
    }

    /// Replaced bodies whose original instructions may still be on a stack.
    pub(super) fn obsolete_ids(&self) -> &[usize] {
        &self.obsolete
    }

    pub(super) fn require_live(&self, id: usize) -> Result<()> {
        if self.live.get(id) == Some(&true) {
            Ok(())
        } else {
            Err("invalid function".into())
        }
    }

    /// Explicit handles and reader trampolines are permanent. Only a
    /// request may reuse a slot whose previous function has died.
    pub(super) fn install_compiled(&mut self, functions: &mut Functions, function: Function) -> usize {
        if self.compiling {
            self.install_request(functions, function)
        } else {
            self.install_slot(functions, function, true)
        }
    }

    /// Artifacts and replacements are request-owned even outside a compile.
    pub(super) fn install_request(&mut self, functions: &mut Functions, function: Function) -> usize {
        let id = self.install_slot(functions, function, false);
        if self.compiling {
            self.compiled.push(id);
        }
        self.count(id);
        id
    }

    fn install_slot(&mut self, functions: &mut Functions, function: Function, permanent: bool) -> usize {
        #[cfg(test)]
        INSTALLS.set(INSTALLS.get() + 1);
        let function = Arc::new(function);
        if !permanent && let Some(id) = self.free.pop() {
            functions.set(id, function);
            self.live[id] = true;
            return id;
        }
        let id = functions.push(function);
        self.permanent.push(permanent);
        self.live.push(true);
        self.counted.push(false);
        id
    }

    /// Keep a replaced anchor's original instructions until the stack is at
    /// rest. Further replacements leave the same anchor pointing to new code.
    pub(super) fn publish_replacement(&mut self, functions: &mut Functions, id: usize, next: usize) {
        let anchor = Arc::make_mut(functions.change(id));
        if anchor.current.replace(next).is_none() {
            self.obsolete.push(id);
        }
        anchor.source = None;
    }

    /// Nested requests report their own ids and leave them for their caller.
    /// Even a failed compile can have installed functions before it stopped.
    fn finish_compilation(&mut self, start: usize, outer: bool, failed: bool) -> Vec<usize> {
        if failed {
            self.since_collection += 1;
        }
        self.compiling = outer;
        let compiled = self.compiled[start..].to_vec();
        if !outer {
            self.compiled.clear();
        }
        compiled
    }

    /// A definition or a released entry no longer needs a collection.
    fn uncount(&mut self, id: usize) {
        if std::mem::replace(&mut self.counted[id], false) {
            self.since_collection -= 1;
        }
    }

    /// A request function that could become garbage by the next collection.
    fn count(&mut self, id: usize) {
        if self.live[id] && !self.permanent[id] && !std::mem::replace(&mut self.counted[id], true) {
            self.since_collection += 1;
        }
    }

    /// A collection at rest retired the garbage. Nothing left counts.
    pub(super) fn reset_count(&mut self) {
        self.counted.fill(false);
        self.since_collection = 0;
    }

    /// Retirable code and the threshold for a full collection. Let the
    /// budget grow with installed code, as the heap budget does for objects.
    pub(super) fn budget(&self) -> (usize, usize) {
        let installed = self.live.len() - self.free.len();
        (self.since_collection, (installed / 4).max(1024))
    }

    pub(super) fn collection_due(&self) -> bool {
        let (used, limit) = self.budget();
        used >= limit
    }

    /// What placed code adds while held and gives back on collection.
    pub(super) fn live_requests(&self) -> usize {
        self.live.iter().zip(&self.permanent).filter(|&(&live, &permanent)| live && !permanent).count()
    }

    /// A symbol keeps its new definition and its nested closures alive.
    /// The old definition may now be garbage. Repeated redefinition must
    /// eventually collect even when it allocates few heap objects.
    pub(super) fn charge_definition(&mut self, functions: &Functions, old: Option<usize>, new: Option<usize>) {
        let request = |&id: &usize| self.permanent.get(id) == Some(&false);
        let (old, new) = (old.filter(request), new.filter(request));
        if old == new {
            return;
        }
        if let Some(function) = new {
            for id in functions.code_tree(function) {
                self.uncount(id);
            }
        }
        if let Some(function) = old {
            for id in functions.code_tree(function) {
                self.count(id);
            }
        }
    }

    /// The caller moves a fresh body to its stable closure id. Keep its
    /// child function ids and cache ordinals intact.
    pub(super) fn take_compiled(&mut self, functions: &mut Functions, id: usize) -> Function {
        let function = std::mem::take(Arc::get_mut(functions.change(id)).expect("fresh code is private"));
        if self.live[id] && !self.permanent[id] {
            self.uncount(id);
            self.free_slot(id);
        }
        function
    }

    fn free_slot(&mut self, id: usize) {
        self.live[id] = false;
        self.free.push(id);
    }

    pub(super) fn retire_unmarked(&mut self, functions: &mut Functions, marks: &[bool]) {
        for (id, &marked) in marks.iter().enumerate() {
            if !marked && self.live[id] {
                self.retire(functions, id);
            }
        }
    }

    /// Free only what this function owns. Its nested closures may escape.
    fn retire(&mut self, functions: &mut Functions, id: usize) {
        self.uncount(id);
        let f = functions.collector_change(id);
        f.discard_instructions();
        f.capture_mutations = Vec::new();
        f.lazy = None;
        f.source = None;
        f.current = None;
        f.pending = None;
        self.free_slot(id);
    }
}

impl Function {
    /// An obsolete version keeps its header and link to the current body.
    fn discard_instructions(&mut self) {
        self.code = Vec::new();
        self.sites = Vec::new();
        self.macros = Box::default();
        self.late = Box::default();
    }
}

impl Vm {
    /// Run BUILD outside any request's compilation: what it installs is
    /// permanent, owned by no request.
    pub(super) fn compile_permanent<T>(&mut self, build: impl FnOnce(&mut Self) -> T) -> T {
        let compiling = std::mem::replace(&mut self.request_code.compiling, false);
        let result = build(self);
        self.request_code.compiling = compiling;
        result
    }

    pub(super) fn compile_request<'n>(&mut self, node: impl Into<Node<'n>>) -> Result<(usize, Vec<usize>)> {
        // REENTRY(compile_node, held): an open compiler builder holds collection
        let (entry, compiled) = self.request_compilation(|vm| vm.compile_node(node.into()));
        Ok((entry?, compiled))
    }

    pub(super) fn compile_eval_request(
        &mut self, form: &Form, outer: &NameMap<Name, Binding>, specials: LocalSpecials,
    ) -> Result<(usize, Vec<Name>)> {
        self.request_compilation(|vm| vm.compile_entry(Node::F(form), outer, specials)).0
    }

    fn request_compilation<T>(&mut self, compile: impl FnOnce(&mut Self) -> Result<T>) -> (Result<T>, Vec<usize>) {
        let previous = std::mem::replace(&mut self.request_code.compiling, true);
        let start = self.request_code.compiled.len();
        // REENTRY(compile, held): an open compiler builder holds collection
        let result = compile(self);
        let compiled = self.request_code.finish_compilation(start, previous, result.is_err());
        (result, compiled)
    }

    /// Expander Lisp reads the source dialect, even if a different buffer
    /// or a dynamically bound caller caused this body to be compiled.
    fn with_source_dialect<T>(&mut self, build: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let lexical = !self.mutator.dynamic_scope;
        if lexical && self.buffer_cell() == Value::NIL {
            return build(self);
        }
        let slot = self.known_slot(crate::known::Known::LexicalBinding);
        let value = if lexical { Value::TRUE } else { Value::NIL };
        if self.variable_value(slot)? == value {
            return build(self);
        }
        let mark = self.mutator.dynamic.len();
        // REENTRY(bind_variable, held): compile_lazy_request holds collection across watchers
        let result = self.bind_variable(slot, value).and_then(|()| build(self));
        let count = self.mutator.dynamic.len() - mark;
        if result.is_ok() {
            // REENTRY(unbind, held): compile_lazy_request holds collection across watchers
            self.unbind(count)?;
        } else {
            // REENTRY(unwind, held): compile_lazy_request holds collection across watchers
            self.unwind(count);
        }
        result
    }

    /// Compile a lazily held body (R215) as request-owned code, so its nested
    /// closures are retired by the collector like any other request's.
    pub(super) fn compile_lazy_request(
        &mut self,
        args: &[Form],
        body: &[crate::node::Node<'_>],
        outer: &NameMap<Name, Binding>,
        local_specials: &LocalSpecials,
    ) -> Result<(usize, Vec<Name>)> {
        // Watchers on lexical-binding can run before the builder opens
        // and after it closes. Keep the borrowed lazy body fixed throughout.
        self.mutator.gc_holds += 1;
        let (result, compiled) = self.request_compilation(|vm| {
            vm.with_source_dialect(|vm| vm.function(args, body, outer, local_specials))
        });
        self.mutator.gc_holds -= 1;
        // The body is live with the function that held it, including any
        // nested functions compiled before an error.
        for id in compiled {
            self.request_code.uncount(id);
        }
        result
    }

    /// Evaluate a single-use form. Unlike `compile`, this does not create a
    /// permanent executable handle.
    ///
    /// This call may mark/compact even after a short request, including on error.
    /// Only the returned `Value` is rewritten. Inside the crate, any other raw
    /// heap `Value` must be passed to `execute_rooted`/`collect` as a root or not
    /// reused; embedders hold `Local`/`Rooted` (handle.rs) and cannot get one.
    pub(crate) fn eval_form_raw(&mut self, form: &Form) -> Result<Value> {
        // REENTRY(compile_request, held): an open compiler builder holds collection
        let outcome = self.compile_request(form).and_then(|(id, _)| {
            // REENTRY(execute_raw, clean): FORM's objects are rooted
            let outcome = self.execute_raw(id);
            // A top-level request entry is never wrapped in a Closure. Its
            // children may escape, but the entry itself has a single owner.
            self.release_request_entry(id);
            outcome
        });
        // REENTRY(finish_request, collector): the request's result is its root
        self.finish_request(outcome)
    }

    /// Evaluate FORM, a datum evaluated again and again (a mode-line
    /// `:eval`), through its cached code (`cached_datum`). One with no
    /// structural key is compiled for this use alone, as `eval_form_raw`.
    pub(crate) fn eval_datum_raw(&mut self, form: &Form) -> Result<Value> {
        // REENTRY(cached_datum, held): an open compiler builder holds collection
        match self.cached_datum(form) {
            Ok(Some(function)) => {
                // REENTRY(execute_raw, clean): the cached code roots its constants
                let outcome = self.execute_raw(function);
                // REENTRY(finish_request, collector): the request's result is its root
                self.finish_request(outcome)
            }
            // REENTRY(eval_form_raw, clean): FORM's objects are rooted
            Ok(None) => self.eval_form_raw(form),
            // REENTRY(finish_request, collector): the request's result is its root
            Err(error) => self.finish_request(Err(error)),
        }
    }

    pub(super) fn release_request_entry(&mut self, id: usize) {
        // A compiled-Lisp entry whose run failed before its first call still
        // holds its body pending.
        self.request_code.retire(&mut self.functions, id);
        for program in self.programs_mut() {
            program.release_entry(id);
        }
    }

    pub(super) fn finish_request(&mut self, mut outcome: Result<Value>) -> Result<Value> {
        if self.mutator.eval_depth == 0 {
            self.mutator.propagated_escape = None;
            self.mutator.propagated_escape_hooked = false;
            self.mutator.propagated_eval_depth = None;
            self.drop_deferred_escapes();
        }
        // A request boundary: no engine's registers are live here, and any
        // suspended frame or caller below holds its Values in traced storage
        // unless it holds collection (`Vm::may_collect`).
        if self.may_collect(0) && self.mutator.stack.is_empty() && (self.collection_due() || self.code_collection_due()) {
            match &mut outcome {
                Ok(value) => self.collect(std::slice::from_mut(value)),
                // REENTRY(collect, collector): at a request boundary, when may_collect(0)
                Err(_) => self.collect(&mut []),
            }
            // A nested request's caller polls soon for what this left.
            if self.mutator.eval_depth > 0 && self.aftermath_pending() { self.allocation.request_poll(); }
        }
        // An embedder's request ends here: a safe point for what collections
        // left pending, its result rooted (VM2-GC-FINALIZER). The run's
        // failures are its own (its finalizers' are logged).
        debug_assert!(self.mutator.eval_depth > 0 || !self.aftermath_held(), "no engine runs at a request's end");
        if self.mutator.eval_depth == 0 && let Some(runner) = self.safe_runner(0) {
            let frame = self.root_frame(&[*outcome.as_ref().unwrap_or(&Value::NIL)]);
            // REENTRY(run_aftermath, rooted): the outcome's value is a RootFrame across the run, read back
            let _ = self.run_aftermath(runner, false);
            let [value] = self.release_frame(frame);
            if let Ok(kept) = &mut outcome { *kept = value; }
        }
        outcome
    }

    /// A peer can retire unused request code while other turns are parked.
    pub(super) fn code_collection_due(&self) -> bool {
        self.request_code.collection_due() && self.mutator.stack.at_rest()
    }

    /// Release obsolete code before full marking only at rest, when
    /// no frame or handler can still need it.
    pub(super) fn release_obsolete_bodies(&mut self) {
        if self.request_code.obsolete.is_empty() || !self.mutator.stack.at_rest() || !self.owner_turns.none_parked() {
            return;
        }
        for id in std::mem::take(&mut self.request_code.obsolete) {
            Arc::make_mut(self.functions.change(id)).discard_instructions();
            for program in self.programs_mut() {
                program.release_entry(id);
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Functions installed on this thread, request-owned or not.
    pub(super) static INSTALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod parked_tests;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::threaded;
    fn form(text: &str) -> Form {
        Form::from_json(serde_json::from_str(text).unwrap()).unwrap()
    }

    #[test]
    fn permanent_code_skips_free_slots_and_reuse_records_the_write() {
        let mut code = RequestCode::default();
        let mut functions = Functions::default();
        let slot = code.install_request(&mut functions, Function::default());
        functions.settle();
        code.retire_unmarked(&mut functions, &[false]);
        code.reset_count();
        assert_eq!(functions.changed().unwrap(), [slot]);
        let pinned = code.install_compiled(&mut functions, Function::default());
        assert_ne!(pinned, slot);
        assert_eq!(code.live_requests(), 0);
        functions.settle();
        let replacement = code.install_request(&mut functions, Function::default());
        assert_eq!(replacement, slot);
        assert_eq!(functions.changed().unwrap(), [slot]);
        assert_eq!(code.live_requests(), 1);
        assert_eq!(code.budget(), (1, 1024));
    }

    #[test]
    fn the_collection_budget_tracks_live_slots_and_counts_a_definition_once() {
        let mut code = RequestCode::default();
        let mut functions = Functions::default();
        for _ in 0..4104 {
            code.install_request(&mut functions, Function::default());
        }
        code.reset_count();
        for id in 0..1024 {
            code.charge_definition(&functions, Some(id), None);
        }
        code.charge_definition(&functions, Some(0), None);
        assert_eq!(code.budget(), (1024, 1026));
        assert!(!code.collection_due());
        for id in 4096..4104 {
            code.take_compiled(&mut functions, id);
        }
        assert_eq!(code.budget(), (1024, 1024));
        assert!(code.collection_due());
        code.charge_definition(&functions, None, Some(0));
        assert!(!code.collection_due());
    }

    #[test]
    fn a_reader_trampoline_first_compiled_during_a_failed_request_stays_permanent() {
        let mut vm = Vm::new();
        vm.set_gc_stress(0);
        let add = vm.intern("+");
        let args = [Value::expect_fixnum(20), Value::expect_fixnum(22)];
        let (failed, ids) = vm.request_compilation(|vm| {
            assert_eq!(vm.reader_call(add, &args)?.as_integer()?, 42);
            vm.compile_node(Node::F(&Form::Int(1)))?;
            Err::<(), _>("failed request".into())
        });
        assert_eq!(failed.unwrap_err(), "failed request");
        assert_eq!(ids.len(), 1);
        let trampoline = vm.reader_trampolines[2].unwrap();
        assert_ne!(ids[0], trampoline);
        assert_eq!(vm.request_code.since_collection, 2, "one install and one failed compile");
        vm.collect(&mut []);
        assert!(vm.request_code.require_live(ids[0]).is_err());
        assert_eq!(vm.reader_call(add, &args).unwrap().as_integer().unwrap(), 42);
        assert_eq!(vm.reader_trampolines[2], Some(trampoline));
    }

    #[test]
    fn a_permanent_closure_can_replace_its_body_more_than_once() {
        let mut vm = Vm::new();
        vm.set_gc_stress(0);
        vm.eval_source_raw("(defmacro version-probe () 1)").unwrap();
        let entry = vm.compile_source("(setq pinned (lambda () (version-probe)))").unwrap();
        let closure = vm.execute_raw(entry).unwrap();
        let anchor = vm.closures[closure.index(4).unwrap()].function;
        assert!(vm.request_code.permanent[anchor]);
        let call = vm.compile_source("(funcall pinned)").unwrap();
        assert_eq!(vm.execute_raw(call).unwrap().as_integer().unwrap(), 1);
        let mut version = anchor;
        for n in 2..=3 {
            vm.eval_source_raw(&format!("(defmacro version-probe () {n})")).unwrap();
            assert_eq!(vm.execute_raw(call).unwrap().as_integer().unwrap(), n);
            let next = vm.current_code(anchor);
            assert_ne!(next, version);
            assert!(!vm.request_code.permanent[next]);
            version = next;
        }
        assert_eq!(vm.request_code.obsolete, [anchor]);
        vm.collect(&mut []);
        assert!(vm.functions[anchor].code.is_empty());
        assert_eq!(vm.current_code(anchor), version);
        assert_eq!(vm.execute_raw(call).unwrap().as_integer().unwrap(), 3);
    }

    #[test]
    fn retired_function_ids_are_rejected() {
        let name = "request_code::tests::retired_function_ids_are_rejected";
        if std::env::var("VM2_GC_PROBE_CHILD").as_deref() != Ok(name) {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name, "--nocapture"])
                .env("VM2_GC_PROBE_CHILD", name)
                .status()
                .unwrap();
            assert!(status.success(), "retired-ID probe failed: {status}");
            return;
        }
        let mut vm = Vm::new();
        vm.eval_form_raw(&form(r#"["+",1,2]"#)).unwrap();
        let id = vm.request_code.live.iter().position(|live| !live).unwrap();
        assert_eq!(vm.execute_raw(id).unwrap_err(), "invalid function");
        assert_eq!(
            vm.execute_rooted(id, &mut []).unwrap_err(),
            "invalid function"
        );
        assert_eq!(
            threaded::execute_args(&mut vm, id, &[])
                .unwrap_err(),
            "invalid function"
        );
        assert_eq!(vm.dump_ir(id).unwrap_err(), "invalid function");
        assert_eq!(
            vm.execute_raw(usize::MAX).unwrap_err(),
            "invalid function"
        );
        let live = vm.compile(&form(r#"["+",20,22]"#)).unwrap();
        assert_eq!(vm.execute_raw(live).unwrap().as_integer().unwrap(), 42);
    }
    /// A mode-line `:eval` form compiles once, not at every redisplay, and
    /// again only when a macro it expanded is redefined.
    #[test]
    fn repeated_mode_line_eval_forms_compile_once() {
        let mut vm = Vm::new();
        // Counts collections, so no forced ones (`ROMACS_GC_STRESS`).
        vm.set_gc_stress(0);
        vm.set_frame_geometry(80, 25, 1, 1).unwrap();
        vm.eval_source_raw("(defmacro ml-probe () \"one\") (setq ml-format '(:eval (concat (ml-probe) \"!\")))").unwrap();
        let shown = |vm: &mut Vm| {
            let value = vm.eval_source_raw("(format-mode-line ml-format)").unwrap();
            vm.display(value).unwrap()
        };
        assert_eq!(shown(&mut vm), "\"one!\"");
        let compiled = (vm.request_code.since_collection, vm.heap_stats().collections);
        for _ in 0..50 {
            assert_eq!(shown(&mut vm), "\"one!\"");
        }
        let now = (vm.request_code.since_collection, vm.heap_stats().collections);
        assert_eq!(now, compiled, "a redisplay compiled the :eval form again");
        vm.eval_source_raw("(defmacro ml-probe () \"two\")").unwrap();
        assert_eq!(shown(&mut vm), "\"two!\"");
    }
    /// A native caller's prepared call is made once and reused.
    #[test]
    fn prepared_source_calls_are_made_once() {
        let mut vm = Vm::new();
        vm.eval_source_raw("(defun prepared-probe (a b) (+ a b))").unwrap();
        let call = "(lambda (a b) (prepared-probe a b))";
        let args = |n| [Value::integer(n).unwrap(), Value::integer(2).unwrap()];
        assert_eq!(vm.call_prepared_source_raw(call, &args(0)).unwrap().as_integer().unwrap(), 2);
        let (functions, requests) = (vm.functions.len(), vm.request_code.since_collection);
        for n in 1..100 {
            assert_eq!(vm.call_prepared_source_raw(call, &args(n)).unwrap().as_integer().unwrap(), n + 2);
        }
        assert_eq!((vm.functions.len(), vm.request_code.since_collection), (functions, requests), "a call compiled code");
    }
    /// The first call prepares its lambda, which runs Lisp; a moving
    /// collection there must not leave the caller's arguments stale.
    #[test]
    fn a_first_prepared_call_keeps_its_arguments_across_collection() {
        let mut vm = Vm::new();
        vm.eval_source_raw("(defun prepared-pair (a b) (list (car a) (aref b 0)))").unwrap();
        // Garbage below the arguments, so a collection moves them.
        vm.eval_source_raw("(dotimes (_ 100) (list 1 2) (make-vector 2 0))").unwrap();
        let pair = vm.eval_source_raw("(cons (list 'first (make-string 3 ?a)) (vector 'second))").unwrap();
        let (a, b) = vm.cons_pair(pair).unwrap();
        vm.set_gc_stress(1);
        let before = vm.heap_stats().collections;
        let value = vm.call_prepared_source_raw("(lambda (a b) (prepared-pair a b))", &[a, b]).unwrap();
        assert!(vm.heap_stats().collections > before, "the preparation collected");
        assert_eq!(vm.display(value).unwrap(), "(first second)");
    }
    /// Entries released as their requests return need no collection: they
    /// do not count toward the one the 1024th retirable function forces.
    #[test]
    fn released_request_entries_do_not_force_collections() {
        let mut vm = Vm::new();
        // Counts collections, so no forced ones (`ROMACS_GC_STRESS`).
        vm.set_gc_stress(0);
        vm.eval_source_raw("(defun released-probe (n) (eval (list '+ n 1)))").unwrap();
        let before = vm.heap_stats().collections;
        vm.eval_source_raw("(dotimes (i 5000) (released-probe i))").unwrap();
        assert_eq!(vm.heap_stats().collections, before, "5000 released eval entries forced a collection");
        assert!(vm.request_code.since_collection < 16, "{} retirable functions counted", vm.request_code.since_collection);
    }
    /// A loaded file's top-level entries go as they return and its
    /// definitions are live: the load leaves no code a collection must
    /// retire, and its function slots grow by the definitions only.
    #[test]
    fn a_load_counts_no_code_toward_a_collection() {
        use std::fmt::Write;
        let path = std::env::temp_dir().join(format!("romacs-load-count-{}.el", std::process::id()));
        let mut text = String::new();
        for i in 0..400 {
            writeln!(text, "(defvar load-count-v{i} (list {i}))\n(put 'load-count-v{i} 'probe (list {i} {i}))").unwrap();
            writeln!(text, "(defun load-count-f{i} (x) (funcall (lambda (y) (+ x y {i})) x))").unwrap();
        }
        std::fs::write(&path, text).unwrap();
        let mut vm = Vm::new();
        // Counts collections, so no forced ones (`ROMACS_GC_STRESS`).
        vm.set_gc_stress(0);
        let live = |vm: &Vm| vm.request_code.live.iter().filter(|&&live| live).count();
        let (before, collections) = (live(&vm), vm.heap_stats().collections);
        vm.load_file(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(vm.request_code.since_collection, 0, "the load left code counted toward a collection");
        assert_eq!(vm.heap_stats().collections, collections);
        let grown = live(&vm) - before;
        assert!(grown <= 800, "{grown} functions live after loading 400 definitions");
        let value = vm.eval_source_raw("(load-count-f399 1)").unwrap();
        assert_eq!(value.as_integer().unwrap(), 401);
    }
    /// A definition another replaces may be garbage: redefining a function
    /// again and again brings code collections, so the old bodies do not
    /// pile up, and a closure still holding an old body runs it.
    #[test]
    fn superseded_definitions_count_toward_a_collection() {
        let mut vm = Vm::new();
        // Counts collections, so no forced ones (`ROMACS_GC_STRESS`).
        vm.set_gc_stress(0);
        let define = |n: i64| form(&format!(r#"["defalias",["quote","redef-probe"],["function",["lambda",[],{n}]]]"#));
        vm.eval_form_raw(&define(0)).unwrap();
        vm.eval_form_raw(&form(r#"["setq","redef-keeper",["symbol-function",["quote","redef-probe"]]]"#)).unwrap();
        let collections = vm.heap_stats().collections;
        for n in 1..5000 {
            vm.eval_form_raw(&define(n)).unwrap();
        }
        assert!(vm.heap_stats().collections > collections, "5000 redefinitions brought no collection");
        assert!(vm.functions.len() < 2500, "{} function slots after 5000 redefinitions", vm.functions.len());
        assert_eq!(vm.eval_form_raw(&form(r#"["funcall","redef-keeper"]"#)).unwrap().as_integer().unwrap(), 0);
        assert_eq!(vm.eval_form_raw(&form(r#"["redef-probe"]"#)).unwrap().as_integer().unwrap(), 4999);
    }
    /// Retiring code frees its sites where they are: rounds of dropped
    /// definitions take them back, the tables stay flat, and a function
    /// that lives through it keeps its code and its warm call.
    #[test]
    fn retired_code_gives_its_sites_back() {
        let mut vm = Vm::new();
        vm.set_gc_stress(0);
        vm.eval_source_raw("(defun retire-callee (x) (1+ x)) (defun retire-keeper (x) (retire-callee x))").unwrap();
        let mut sizes = vec![];
        for round in 0..6 {
            for i in 0..200 {
                let value = 1000 * round + i;
                vm.eval_source_raw(&format!("(defun retire-probe (x) (retire-callee (+ x {value}))) (retire-probe 0)")).unwrap();
            }
            assert_eq!(vm.eval_source_raw("(retire-keeper 1)").unwrap().as_integer().unwrap(), 2);
            vm.collect(&mut []);
            sizes.push(vm.mutator_rest.execution.sites());
        }
        // Natural collections land anywhere in a round; kept code would grow sites every round.
        assert!(sizes[5] < sizes[1] * 2, "sites grew across rounds: {sizes:?}");
        assert_eq!(vm.eval_source_raw("(retire-keeper 2)").unwrap().as_integer().unwrap(), 3);
        vm.gc.stress.verify = true;
        vm.collect(&mut []);
    }
    /// A native call into Lisp (a macro expander, a reader hook, a watcher)
    /// enters a permanent trampoline: no call installs a function, and a
    /// macro call's expansion installs only its own request's code.
    #[test]
    fn native_calls_into_lisp_install_no_function() {
        let mut vm = Vm::new();
        vm.eval_source_raw("(defun native-probe (&rest args) (length args)) (defmacro native-twice (x) (list 'progn x x))").unwrap();
        let probe = vm.intern("native-probe");
        for n in [0, 3, 8, 9, 12] {
            let args: Vec<Value> = (0..n).map(|i| Value::integer(i).unwrap()).collect();
            vm.reader_call(probe, &args).unwrap();
            let installs = INSTALLS.get();
            for _ in 0..50 {
                assert_eq!(vm.reader_call(probe, &args).unwrap().as_integer().unwrap(), n);
            }
            assert_eq!(INSTALLS.get(), installs, "a native call with {n} arguments installed a function");
        }
        vm.eval_form_raw(&form(r#"["native-twice",1]"#)).unwrap();
        let installs = INSTALLS.get();
        for n in 0..20 {
            let value = vm.eval_form_raw(&form(&format!(r#"["native-twice",{n}]"#))).unwrap();
            assert_eq!(value.as_integer().unwrap(), n);
        }
        assert_eq!(INSTALLS.get(), installs + 20, "an expansion installed more than its request's entry");
    }
    #[test]
    fn short_distinct_requests_reuse_code_slots_without_collecting() {
        let mut vm = Vm::new();
        // Counts collections, so no forced ones (`ROMACS_GC_STRESS`).
        vm.set_gc_stress(0);
        for n in 0..100_000 {
            let form = Form::List(vec![Form::Sym("+".into()), Form::Int(n), Form::Int(2)]);
            assert_eq!(vm.eval_form_raw(&form).unwrap().as_integer().unwrap(), n + 2);
        }
        // Each entry is released as its request returns: its slot is reused
        // at once, with nothing left for a collection to retire.
        assert_eq!(vm.heap_stats().collections, 0);
        assert!(vm.functions.len() <= 1024, "function high-water slots grow");
        vm.collect(&mut []);
        assert!(vm.request_code.live.iter().all(|live| !live));
        assert!(vm.mutator_rest.execution.code_is_empty());
    }
    #[test]
    fn request_roots_preserve_definitions_closures_literals_and_warm_calls() {
        let mut vm = Vm::new();
        vm.set_collection_floor(64);
        vm.eval_source_raw("(defun target () '(41)) (defun caller () (car (target))) (setq keeper (let ((x '(42))) (lambda () (car x))))").unwrap();
        let pinned = vm.compile(&form(r#"["caller"]"#)).unwrap();
        assert_eq!(vm.execute_raw(pinned).unwrap().as_integer().unwrap(), 41);
        let garbage = form(r#"["progn",["cons",0,"nil"],0]"#);
        for _ in 0..100_000 {
            assert_eq!(vm.eval_form_raw(&garbage).unwrap().as_integer().unwrap(), 0);
        }
        vm.clear_source_cache();
        vm.collect(&mut []);
        assert_eq!(vm.execute_raw(pinned).unwrap().as_integer().unwrap(), 41);
        assert_eq!(
            vm.eval_source_raw("(funcall keeper)")
                .unwrap()
                .as_integer()
                .unwrap(),
            42
        );
        vm.eval_source_raw("(defun target () '(99))").unwrap();
        vm.collect(&mut []);
        assert_eq!(vm.execute_raw(pinned).unwrap().as_integer().unwrap(), 99);
        assert_eq!(
            vm.eval_source_raw("(catch 'tag (throw 'tag 17))")
                .unwrap()
                .as_integer()
                .unwrap(),
            17
        );
        assert_eq!(
            vm.eval_source_raw("(condition-case e (car 1) (error 23))")
                .unwrap()
                .as_integer()
                .unwrap(),
            23
        );
        vm.eval_source_raw("(setq timer-list (cons keeper nil))")
            .unwrap();
        vm.clear_source_cache();
        vm.collect(&mut []);
        assert_eq!(
            vm.eval_source_raw("(funcall (car timer-list))")
                .unwrap()
                .as_integer()
                .unwrap(),
            42
        );
        vm.eval_source_raw("(setq timer-list (cdr timer-list))")
            .unwrap();
        vm.clear_source_cache();
        vm.collect(&mut []);
        assert_eq!(vm.eval_source_raw("timer-list").unwrap(), Value::NIL);
        assert!(vm.heap_stats().collections > 1000);
        assert!(vm.functions.len() < 100, "dead request code retained");
    }
    #[test]
    fn distinct_source_requests_bound_existing_cache_roots() {
        let mut vm = Vm::new();
        for n in 0..10_000 {
            assert_eq!(
                vm.eval_source_raw(&format!("(let ((x {n})) (+ x 1))"))
                    .unwrap()
                    .as_integer()
                    .unwrap(),
                n + 1
            );
        }
        let mut roots = Vec::new();
        vm.source_code_roots(&mut roots);
        assert!(roots.len() <= 256);
        assert!(vm.functions.len() <= 1280);
        assert!(vm.heap_stats().collections > 0);
    }
}
