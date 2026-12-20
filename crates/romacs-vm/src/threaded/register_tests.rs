use super::*;
use super::program::EntryTarget;

#[test]
fn traversal_calls_have_specialized_handlers() {
    for name in [
        "car",
        "cdr",
        "null",
        "not",
        "assq",
        "plist-get",
        "nth",
        "setcar",
    ] {
        let mut vm = Vm::new();
        let slot = vm.slot(name);
        let argc = if matches!(name, "car" | "cdr" | "null" | "not") {
            1
        } else {
            2
        };
        let direct = code::Code::for_test(vec![lower(&vm, Op::Direct(0, slot, 1, argc))]);
        let (direct, direct_cold) = direct.each().next().unwrap();
        assert!(
            std::ptr::fn_addr_eq(direct.handler, audited::t_direct_kernel as Handler),
            "{name} still uses generic dispatch"
        );
        if name == "plist-get" {
            continue;
        }
        // A sealed call of a typed op takes the typed handler, its other
        // cases the kernel's general path, once validated (`kernel_bytes`).
        let sealed = code::Code::for_test(vec![lower(&vm, Op::Sealed(0, slot, 1, argc))]);
        let (sealed, sealed_cold) = sealed.each().next().unwrap();
        if let Some((typed, other)) = code::typed_kernel(sealed_cold.target, argc) {
            assert!(std::ptr::fn_addr_eq(sealed.handler, typed), "{name} takes its typed handler");
            assert!(std::ptr::fn_addr_eq(sealed_cold.kernel, other), "{name}'s other cases");
        } else {
            assert!(!matches!(name, "car" | "cdr" | "null"), "{name} has a typed handler");
            assert!(std::ptr::fn_addr_eq(direct_cold.kernel, sealed.handler), "HEAD_ORDER_SPECIALIZATION_LOST: {name}");
        }
    }
}

#[test]
fn entry_cache_accepts_optional_and_captured_functions_by_function_id() {
    let mut vm = Vm::new();
    vm.eval_source_raw("(defun mk (x) (lambda (a b c &optional d) (+ x a))) (defvar f (mk 7)) (funcall f 1 2 3)").unwrap();
    let target = vm.var(vm.names["f"]);
    let function = vm.current_code(vm.closures[target.payload()].function);
    assert!(
        vm.mutator_rest.execution
            .entries
            .iter()
            .any(|entry| matches!(entry.cached, EntryTarget::Lowered(id) if id == function)
                && entry.target == Value::UNBOUND),
        "captured/optional function must be cached without retaining a closure identity"
    );
}

#[test]
fn cached_primitive_redefinition_and_restoration_use_authoritative_cells() {
    let mut vm = Vm::new();
    vm.eval_source_raw("(defun caller () (+ 1 2 3)) (defun replacement (a b c) 42)")
        .unwrap();
    let function = vm.compile_source("(caller)").unwrap();
    assert_eq!(vm.execute_raw(function).unwrap().as_integer().unwrap(), 6);
    let plus = vm.names["+"];
    let primitive = vm.slots[plus].function;
    vm.define_function(plus, vm.slots[vm.names["replacement"]].function, crate::symbols::MacroCell::No)
        .unwrap();
    assert_eq!(vm.execute_raw(function).unwrap().as_integer().unwrap(), 42);
    vm.define_function(plus, primitive, crate::symbols::MacroCell::No).unwrap();
    assert_eq!(vm.execute_raw(function).unwrap().as_integer().unwrap(), 6);
}

#[test]
fn primitive_calls_populate_the_entry_cache() {
    let mut vm = Vm::new();
    vm.eval_source_raw("(defvar f (lambda () 1)) (+ 1 2 3) (funcall '+ 1 2 3)")
        .unwrap();
    let target = Value::reference(Primitive::Add as usize, 6);
    assert!(
        vm.mutator_rest.execution
            .entries
            .iter()
            .any(|entry| entry.target == target),
        "ordinary primitives must populate call-site entries"
    );
}

/// SOURCE's value, and how far below this thread's start its polls ran, on
/// a stack deep enough that compiling it is never the limit.
fn poll_depth(source: String) -> (i64, usize) {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || {
            let top = eval_depth::stack_pointer();
            let mut vm = Vm::new();
            let value = vm.eval_source(&source).unwrap().as_integer().unwrap();
            assert!(POLLS.with(std::cell::Cell::get) > 1, "the loop polled");
            (value, top - POLL_LOW.with(std::cell::Cell::get))
        })
        .unwrap()
        .join()
        .unwrap()
}

/// Tail dispatch keeps the native stack flat however long a loop runs:
/// its polls sit as deep after 200,000 iterations as after 20,000, at any
/// opt level, by sibling calls in optimized builds and the trampoline in
/// debug ones. A dispatch that stopped being a tail call would deepen with
/// every instruction it ran.
#[test]
fn funcall_and_apply_tail_dispatch_has_bounded_native_stack() {
    let run = |n: i64| {
        let (value, depth) = poll_depth(format!(
            "(let ((f #'abs) (g (lambda (&rest xs) (car xs))) (n 0) (i 0))
               (while (< i {n})
                 (setq n (+ (funcall f i) (apply #'+ (list i 1)) (apply g i nil)
                            (length (apply #'concat (list \"a\" \"b\"))))
                       i (1+ i)))
               n)"
        ));
        assert_eq!(value, 3 * (n - 1) + 1 + 2);
        depth
    };
    let (short, long) = (run(20_000), run(200_000));
    assert!(
        long.abs_diff(short) <= 4096,
        "native stack at the polls: {short} bytes after 20,000 iterations, {long} after 200,000"
    );
}

/// The named calls a loop makes most, each in a loop of its own: a
/// generated primitive's site leaf (`symbol-name`), an ordinary
/// primitive through its cached entry (`format`), `apply` and `funcall`
/// of closures and primitives, a `&rest` closure, T2 continuations'
/// callbacks (`romacs--t2-assoc`), calls through aliases, lambda lists,
/// `eval` and debugger stops. Each keeps its polls at one depth however
/// long it runs, so no dispatch on its way is a call.
#[test]
fn named_calls_dispatch_in_constant_native_stack() {
    let bodies = [
        ("leaf", "(symbol-name 'x)"),
        ("primitive", "(format \"%d\" i)"),
        ("apply", "(apply #'+ (list i 1))"),
        ("funcall", "(funcall (lambda (x) (+ x 1)) i)"),
        ("rest", "(apply (lambda (&rest xs) (car xs)) i nil)"),
        ("T2 closure callback", "(romacs--t2-assoc 2 '((1 . a) (2 . b)) (lambda (x k) (= x k)))"),
        // A call through an alias resolves its target in `invoke_full`:
        // elisp-benchmarks' eieio member (`slot-value' is an alias of
        // `eieio-oref') overflowed the native stack there.
        ("alias of a primitive", "(nd-car nil)"),
        ("alias of a function", "(nd-id i)"),
        // The hot paths of functions ALLOWED a break on their lend paths
        // (`threaded/dispatch_tests.rs`): `apply' of a closure, and a
        // site whose closure changes every call (`resolve_entry`).
        ("apply of a closure", "(apply #'nd-identity i nil)"),
        ("alternating closures", "(funcall (if (= (% i 2) 0) #'nd-identity (lambda (x) x)) i)"),
        // A T2 continuation's primitive callback (`t2_dispatch`), and a
        // return through a dynamic binding (`return_unbind`).
        ("T2 primitive callback", "(romacs--t2-assoc 2 '((1 . a) (2 . b)) #'eql)"),
        ("dynamic binding", "(nd-bind i)"),
        // Paths that resume a run after a lend: `eval' (`primitive`), a
        // `(lambda ...)' list called by name (`invoke_slow`) and as a T2
        // callback (`t2_dispatch`). Beta's gate build overflowed on both
        // lambda-list loops.
        ("eval", "(eval '(+ 1 2))"),
        ("lambda list by name", "(nd-list i)"),
        ("funcall of a lambda list", "(funcall '(lambda (x) x) i)"),
        ("T2 lambda-list callback", "(romacs--t2-assoc 2 '((1 . a) (2 . b)) '(lambda (x k) (= x k)))"),
        // A debugger stop resumes the run after its lend, and Lisp can
        // repeat one: `debug-on-next-call' on entry, `backtrace-debug'
        // on exit, under a debugger that returns.
        ("debugger entry stop", "(progn (setq debug-on-next-call t) (nd-identity i))"),
        ("debugger exit stop", "(nd-exit i)"),
    ];
    let aliases = "(defalias 'nd-car #'car) (defun nd-identity (x) x) (defalias 'nd-id #'nd-identity) \
                   (defvar nd-dynamic nil) (defun nd-bind (x) (let ((nd-dynamic x)) nd-dynamic)) \
                   (fset 'nd-list '(lambda (x) x)) \
                   (setq debugger (lambda (&rest args) (car (cdr args)))) (defun nd-exit (x) (backtrace-debug 0 t) x)";
    for (what, body) in bodies {
        let run = |n: i64| {
            let (value, depth) =
                poll_depth(format!("(progn {aliases} (let ((i 0)) (while (< i {n}) {body} (setq i (1+ i))) i))"));
            assert_eq!(value, n);
            depth
        };
        let (short, long) = (run(20_000), run(200_000));
        assert!(
            long.abs_diff(short) <= 4096,
            "{what}: native stack at the polls: {short} bytes after 20,000 iterations, {long} after 200,000"
        );
    }
}

/// The control: nesting that does take native stack, a macro expansion
/// inside a macro expansion (`eval` runs in its caller's engine), with a
/// polling loop at the bottom, shows deeper polls the deeper it goes.
#[test]
fn poll_depth_sees_native_nesting() {
    let run = |n: i64| {
        let (value, depth) = poll_depth(format!(
            "(progn (defmacro pd-nest (n)
                      (if (> n 0) (macroexpand (list 'pd-nest (1- n)))
                        (let ((i 0)) (while (< i 200000) (setq i (1+ i))) i)))
                    (macroexpand '(pd-nest {n})))"
        ));
        assert_eq!(value, 200_000);
        depth
    };
    let (shallow, deep) = (run(4), run(40));
    assert!(deep > shallow + 4096, "36 more `eval' levels: {shallow} bytes, then {deep}");
}

/// A continuation's callee whose width is known only once forced: `sort`
/// calls a lazy predicate wider than a new file through `t2_enter_closure`,
/// which must make its room after forcing, not before.
#[test]
fn a_continuation_grows_the_file_for_a_lazy_callee() {
    let mut vm = Vm::new();
    let bindings: String = (0..5000).map(|i| format!("(v{i} {i})")).collect::<Vec<_>>().join(" ");
    let source = format!("(sort (list 3 1 2) (eval '(lambda (a b) (let* ({bindings}) (< a b)))))");
    let value = vm.eval_source(&source).unwrap().display().unwrap();
    assert_eq!(value, "(1 2 3)");
    let grown = vm.mutator_rest.execution.registers.len();
    assert!(grown > FILE_START, "the predicate's frame grew the file: {grown}");
    assert!(vm.mutator_rest.execution.at_rest());
    vm.collect(&mut []);
    assert!(vm.mutator_rest.execution.cleared());
}

/// What a returned call left in its registers is not a root: they lie
/// above the top, and the collection clears them.
#[test]
fn registers_above_the_top_are_not_roots() {
    let mut vm = Vm::new();
    vm.set_gc_verify(true);
    let value = vm.eval_source("(progn
        (defun rt-fill (h n) (if (> n 0) (rt-fill h (1- n)) (puthash (list 'k) t h) nil))
        (let ((h (make-hash-table :weakness 'key))) (rt-fill h 40) (garbage-collect) (hash-table-count h)))")
        .unwrap();
    assert_eq!(value.as_integer().unwrap(), 0, "the key only a returned frame held was freed");
}

/// A continuation runs no function's code, so its top is its layout's: a
/// moving collection inside its callee keeps and rewrites what it saved.
#[test]
fn a_continuation_keeps_its_layout_across_a_moving_collection() {
    let mut vm = Vm::new();
    vm.set_gc_verify(true);
    vm.set_gc_moving(true);
    let value = vm
        .eval_source("(let ((xs (list 5 3 4 1 2))) (sort xs (lambda (a b) (garbage-collect) (< a b))))")
        .unwrap()
        .display()
        .unwrap();
    assert_eq!(value, "(1 2 3 4 5)");
}

/// `apply` of an autoload: the load runs, and collects, moving everything,
/// while the spread is pending, and the retried call reads its arguments
/// from the spread afterwards.
#[test]
fn an_autoloaded_apply_keeps_its_spread_across_a_moving_collection() {
    let path = std::env::temp_dir().join(format!("romacs-spread-autoload-{}.el", std::process::id()));
    std::fs::write(&path, "(garbage-collect)\n(defun sp-f (x y) (list x y))\n").unwrap();
    let mut vm = Vm::new();
    vm.set_gc_verify(true);
    vm.set_gc_moving(true);
    let source = format!(
        "(progn (fset 'sp-f '(autoload \"{}\" nil nil nil)) (apply #'sp-f (list (list 'a) (list 'b))))",
        path.display().to_string().replace('\\', "/")
    );
    let value = vm.eval_source(&source).map(|v| v.display().unwrap());
    std::fs::remove_file(&path).unwrap();
    assert_eq!(value.unwrap(), "((a) (b))");
}

/// A deep excursion's registers are cleared by the first collection after
/// it, and by no later one: a resumed engine does not bring back the high
/// slot it had before the collection.
#[test]
fn a_dead_tail_is_cleared_once() {
    let mut vm = Vm::new();
    CLEARED.with(|log| log.borrow_mut().clear());
    vm.eval_source("(progn (defun dt-deep (n) (if (> n 0) (dt-deep (1- n)) 0))
                      (dt-deep 500) (garbage-collect) (garbage-collect) (garbage-collect))")
        .unwrap();
    let log = CLEARED.with(|log| log.borrow().clone());
    let last = &log[log.len().saturating_sub(3)..];
    assert!(last.len() == 3 && last[0] >= 500 && last[1] == 0 && last[2] == 0, "slots cleared per collection: {log:?}");
}

/// A file grown past the cap is cut back when its engine ends.
#[test]
fn a_spare_file_past_the_cap_is_cut_back() {
    let mut vm = Vm::new();
    let bindings: String = (0..600).map(|i| format!("(v{i} {i})")).collect::<Vec<_>>().join(" ");
    vm.eval_source_raw(&format!("(defun cap-probe (n) (let* ({bindings}) (if (> n 0) (cap-probe (1- n)) v599)))"))
        .unwrap();
    assert_eq!(vm.eval_source("(cap-probe 300)").unwrap().as_integer().unwrap(), 599);
    assert_eq!(vm.mutator_rest.execution.registers.len(), FILE_START, "a 180,000-slot file was kept");
    assert!(vm.mutator_rest.execution.at_rest());
    vm.collect(&mut []);
    assert!(vm.mutator_rest.execution.cleared());
}

#[test]
fn registers_stay_grown_and_nil_across_runs() {
    let mut vm = Vm::new();
    vm.eval_source_raw("(defun register-probe (n) (let ((a 1) (b 2) (c 3) (d 4) (e 5) (f 6))
                          (if (> n 0) (1+ (register-probe (1- n))) (+ a b c d e f))))")
        .unwrap();
    vm.eval_source_raw("(register-probe 800)").unwrap();
    let widened = vm.mutator_rest.execution.registers.len();
    assert!(widened > FILE_START, "the recursion grew the file: {widened}");
    assert!(vm.mutator_rest.execution.at_rest());
    vm.collect(&mut []);
    assert!(vm.mutator_rest.execution.cleared());
    vm.eval_source_raw("(register-probe 1)").unwrap();
    assert_eq!(vm.mutator_rest.execution.registers.len(), widened);
    assert!(vm.mutator_rest.execution.at_rest());
    vm.collect(&mut []);
    assert!(vm.mutator_rest.execution.cleared());
}

#[test]
fn reader_call_preserves_identity_roots_and_suspended_registers() {
    let mut vm = Vm::new();
    vm.eval_source_raw("(defun reader-probe (x) (garbage-collect) (setcar x 42) x)")
        .unwrap();
    let function = vm.intern("reader-probe");
    let value = vm.list_value(&[Value::NIL]);
    vm.mutator.external_roots.push(value);
    *vm.mutator.stack.test_vec() = vec![value, function];
    let registers = vm.mutator.stack.as_ptr();
    let collections = vm.gc.stats.collections;
    let result = vm.reader_call(function, &[value]).unwrap();
    assert_eq!(vm.cons_pair(result).unwrap().0.as_integer().unwrap(), 42);
    assert_eq!(vm.mutator.external_roots, vec![result]);
    assert_eq!(*vm.mutator.stack, [result, function]);
    assert_eq!(vm.mutator.stack.as_ptr(), registers);
    assert!(vm.gc.stats.collections > collections);
}

#[test]
fn reader_call_preserves_exact_signal_and_throw() {
    let mut vm = Vm::new();
    vm.eval_source_raw("(defun reader-signal (x) (signal 'arith-error x)) (defun reader-throw (x) (throw 'reader-tag x))")
        .unwrap();
    let data = vm.list_value(&[Value::TRUE]);
    let signal = vm.intern("reader-signal");
    assert!(vm.reader_call(signal, &[data]).is_err());
    let (condition, actual) = vm.pending_eval_escape().unwrap();
    assert_eq!(condition, vm.intern("arith-error"));
    assert_eq!(actual, data);
    let throw = vm.intern("reader-throw");
    assert!(vm.reader_call(throw, &[data]).is_err());
    let Some(Escape::Throw(tag, actual)) = vm.mutator.propagated_escape.as_ref() else {
        panic!("callback throw was flattened");
    };
    let (tag, actual) = (*tag, *actual);
    assert_eq!(tag, vm.intern("reader-tag"));
    assert_eq!(actual, data);
}

#[test]
fn retained_registers_are_zeroed_on_success_error_and_apply() {
    let mut vm = Vm::new();
    vm.set_collection_floor(1);
    for (index, source) in [
        "(let ((x (cons 1 2))) (funcall (lambda (a) (cons a x)) 3))",
        "(apply (lambda (a b c) (cons a (cons b c))) '(1 2 3))",
        "(funcall (lambda (x) (car 1)) (cons 1 2))",
        "(condition-case nil (apply (lambda (&rest x) (car 1)) '(1 2 3)) (error 42))",
    ]
    .into_iter()
    .enumerate()
    {
        let f = vm.compile_source(source).unwrap();
        let result = vm.execute_raw(f);
        assert_eq!(result.is_err(), index == 2, "{source}: {result:?}");
        assert!(vm.mutator.stack.is_empty(), "idle storage must not be a root set");
        assert!(!vm.mutator_rest.execution.registers.is_empty());
        // Stale references may stay below the extent the run reports,
        // never past the next collection, which clears them first.
        assert!(vm.mutator_rest.execution.at_rest(), "retained storage holds a value past its run's extent: {source}");
        vm.collect(&mut []);
        assert!(vm.mutator_rest.execution.cleared(), "retained storage must not hold stale moving references: {source}");
    }
    let f = vm.compile_source("42").unwrap();
    vm.execute_raw(f).unwrap();
    let allocation = vm.mutator_rest.execution.registers.as_ptr();
    let capacity = vm.mutator_rest.execution.registers.capacity();
    for _ in 0..8 {
        assert_eq!(vm.execute_raw(f).unwrap().as_integer().unwrap(), 42);
        assert_eq!(vm.mutator_rest.execution.registers.as_ptr(), allocation);
        assert_eq!(vm.mutator_rest.execution.registers.capacity(), capacity);
    }
}

/// Redefining a warm named call (both a closure site and a primitive
/// `direct_kernel` site) to a compiled macro — including wrapping the same
/// primitive in a macro cons — signals GNU's `(invalid-function SYMBOL)`
/// without running the expander, and restoring the function resumes calls.
#[test]
fn redefining_warm_direct_and_kernel_sites_to_macros_signals_invalid_function() {
    let mut vm = Vm::new();
    let out = vm
        .eval_source_raw(
            "(progn
               (setq a1-effects 0)
               (defun a1-fn (x) (+ x 10))
               (defun a1-call-fn (x) (a1-fn x))
               (fset 'a1-kern (symbol-function 'car))
               (defun a1-call-kern (x) (a1-kern x))
               (let* ((warm-fn (a1-call-fn 5))
                      (warm-kern (a1-call-kern '(7 . 8)))
                      (saved-fn (symbol-function 'a1-fn))
                      (saved-kern (symbol-function 'a1-kern)))
                 (fset 'a1-fn (cons 'macro (lambda (x) (setq a1-effects (1+ a1-effects)) (list '+ x 99))))
                 (let ((err-fn (condition-case e (a1-call-fn 5) (invalid-function e))))
                   (fset 'a1-kern (cons 'macro (lambda (x) (setq a1-effects (1+ a1-effects)) x)))
                   (let ((err-kern-closure (condition-case e (a1-call-kern '(7 . 8)) (invalid-function e))))
                     (fset 'a1-kern (cons 'macro saved-kern))
                     (let ((err-kern-prim (condition-case e (a1-call-kern '(7 . 8)) (invalid-function e))))
                       (fset 'a1-fn saved-fn)
                       (fset 'a1-kern saved-kern)
                       (list warm-fn warm-kern err-fn err-kern-closure err-kern-prim a1-effects (a1-call-fn 6) (a1-call-kern '(9 . 10))))))))",
        )
        .unwrap();
    assert_eq!(
        vm.display(out).unwrap(),
        "(15 7 (invalid-function a1-fn) (invalid-function a1-kern) (invalid-function a1-kern) 0 16 9)"
    );
}
