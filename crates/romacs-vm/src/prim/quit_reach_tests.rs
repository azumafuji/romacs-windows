//! C-g reaches each native loop (`Vm::native_poll`): a primitive Lisp calls,
//! entered with a press already counted, ends in `quit` at its first poll,
//! having changed nothing a quit there may not leave; under `inhibit-quit`
//! the same call runs to its end and the press stays pending.
//!
//! The primitive's body is called as the engine calls it once its entry poll
//! has passed (through `eval` the entry would take the press first), so each
//! test is deterministic: the poll, and nothing else, can have quit it.
use super::*;
use crate::quit::QuitSignal;
use std::sync::Arc;

#[cfg(all(test, unix))]
mod process_tests;
#[cfg(test)]
mod sequence_tests;
#[cfg(test)]
mod sqlite_tests;

/// A VM with the Lisp prelude, busy running a command, and the signal its
/// host's input thread holds.
pub(super) fn busy_vm() -> (Vm, Arc<QuitSignal>) {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let signal = Arc::new(QuitSignal::new());
    vm.share_quit_signal(signal.clone());
    vm.enter_busy();
    (vm, signal)
}

pub(super) fn eval(vm: &mut Vm, source: &str) -> Value {
    vm.eval_source_raw(source).unwrap_or_else(|e| panic!("{source}: {e}"))
}

/// The values the list FORM evaluates to, made before any press.
fn values_of(vm: &mut Vm, form: &str) -> Vec<Value> {
    let list = eval(vm, form);
    let cx = Leaf::new(vm);
    let mut values = Vec::new();
    let mut tail = list;
    while let Some((car, cdr)) = cx.pair(tail) {
        values.push(car);
        tail = cdr;
    }
    values
}

/// NAME's primitive and the values ARGS (a Lisp form making a list)
/// evaluates to, made before any press: an evaluation would quit at once.
/// Nothing collects between this and the call.
fn prepare(vm: &mut Vm, name: &str, args: &str) -> (&'static PrimDesc, Vec<Value>) {
    let subr = eval(vm, &format!("(symbol-function '{name})"));
    let desc = generated(subr).unwrap_or_else(|| panic!("{name} is a generated primitive"));
    (desc, values_of(vm, args))
}

/// The prepared call: a `Step` body only to its first step into Lisp, past
/// its loop, its parks waited on in place (`run_in_place`).
fn invoke(vm: &mut Vm, (desc, values): (&'static PrimDesc, Vec<Value>)) -> std::result::Result<Value, Fault> {
    match desc.body {
        Body::Leaf(f) => f(&mut Leaf::new(vm), &values),
        Body::Call(f) => run_in_place(vm, |cx| f(cx, &values)),
        // Lent from its engine, it runs through Lisp: the entry poll would
        // quit at once, so its test presses once the call waits.
        Body::Reader(_) => {
            let args = values.iter().rev().fold(Value::NIL, |list, &v| Leaf::new(vm).cons(v, list));
            let slot = vm.slot("quit-reach--args");
            vm.assign_variable(slot, args).unwrap();
            let outcome = eval(vm, &format!("(condition-case err (cons 'ok (apply '{} quit-reach--args)) (t err))", desc.name));
            let (head, rest) = Leaf::new(vm).pair(outcome).expect("a cons");
            if head == vm.intern("ok") { Ok(rest) } else { Err(Fault::Signal(head, rest)) }
        }
    }
}

/// A `Step` body run from a leaf, each park waited on in place, as a
/// nested engine's is (`threaded::block_parked`); its first step into Lisp
/// ends it, t.
fn run_in_place(vm: &mut Vm, start: impl FnOnce(&mut Leaf<'_>) -> crate::prim::Next) -> crate::prim::Out {
    let mut next = start(&mut Leaf::new(vm));
    loop {
        match next? {
            Step::Done(value) => return Ok(value),
            Step::Park { wait, then, saved } => {
                let woke = vm.block(&wait).map_err(|e| e.raw_os_error().unwrap_or(libc::EIO));
                let woke = crate::park::woke_value(vm, woke);
                next = then(&mut Leaf::new(vm), woke, &saved);
            }
            _ => return Ok(Value::TRUE),
        }
    }
}

pub(super) fn quit_signalled(vm: &mut Vm, outcome: &std::result::Result<Value, Fault>) -> bool {
    let quit = vm.intern("quit");
    matches!(outcome, Err(Fault::Signal(condition, _)) if *condition == quit)
}

/// SETUP, then NAME on ARGS with a press pending: it quits, and CHECK (a
/// Lisp form) is then t. Then, under `inhibit-quit`, it ends with a value
/// and the press waits for the next safepoint.
fn reaches(name: &str, setup: &str, args: &str, check: &str) {
    let (mut vm, signal) = busy_vm();
    eval(&mut vm, setup);
    let call = prepare(&mut vm, name, args);
    assert!(signal.interrupt(), "a busy evaluator takes the press");
    let outcome = invoke(&mut vm, call);
    let ended = match &outcome {
        Ok(_) => "a value".to_string(),
        Err(Fault::Signal(condition, _)) => format!("a signal {}", Leaf::new(&mut vm).symbol_name(*condition).unwrap_or_default()),
        Err(Fault::Error(message)) => format!("an error {message}"),
        Err(_) => "another fault".to_string(),
    };
    assert!(quit_signalled(&mut vm, &outcome), "{name} on {args}: no quit at its poll, but {ended}");
    assert!(!signal.due(), "{name}: the press was taken");
    vm.mutator.quit_unwinding = false;
    assert_eq!(vm.eval_source(check).unwrap().display().unwrap(), "t", "{name}: {check} after the quit");

    eval(&mut vm, "(setq inhibit-quit t)");
    let call = prepare(&mut vm, name, args);
    assert!(signal.interrupt());
    let outcome = invoke(&mut vm, call);
    assert!(outcome.is_ok(), "{name}: under inhibit-quit the call ends with a value");
    assert!(signal.due(), "{name}: inhibit-quit holds the press");
    eval(&mut vm, "(setq inhibit-quit nil)");
}

#[test]
fn json_parse_and_serialize_quit_between_values() {
    let setup = "(setq json-in (json-serialize (make-vector 5000 1)) json-v (make-vector 5000 1))";
    reaches("json-parse-string", setup, "(list json-in)", "t");
    reaches("json-serialize", setup, "(list json-v)", "t");
    reaches("json-parse-buffer", &format!("(progn {setup} (insert json-in) (goto-char 1))"), "nil", "(= (point) 1)");
}

#[test]
fn leaf_poll_file_name_handler_walk() {
    reaches("find-file-name-handler", "(setq file-name-handler-alist (make-list 20000 nil))",
            "(list \"file\" 'load)", "(= (length file-name-handler-alist) 20000)");
    reaches("find-file-name-handler",
            "(progn (setplist 'poll-handler (make-list 40000 nil))
                    (setq file-name-handler-alist '((nil . poll-handler))))",
            "(list \"file\" 'load)", "(= (length (symbol-plist 'poll-handler)) 40000)");
}

#[test]
fn a_digest_quits_between_chunks() {
    let setup = "(setq big (make-string (* 3 1024 1024) ?a))";
    reaches("romacs--secure-hash", setup, "(list 'sha256 big)", "t");
    reaches("romacs--secure-hash", setup, "(list 'sha3-256 big)", "t");
    reaches("buffer-hash", &format!("(progn {setup} (insert big))"), "nil", "t");
}

#[test]
fn a_line_scan_quits_between_chunks() {
    let setup = "(progn (setq big (mapconcat #'identity (make-list 200000 \"some line of text\") \"\\n\")) (insert big))";
    reaches("buffer-line-statistics", setup, "nil", "t");
}

/// The line plans read the buffer and change nothing, so a quit there
/// leaves it whole.
#[test]
fn line_plans_quit_at_their_poll() {
    let lines = "(dotimes (_ 40000) (insert \"ab\\n\"))";
    let check = "(= (buffer-size) 120000)";
    reaches("romacs--line-events", lines, "(list \"[a-z]\" 'keep 1 1 (point-max))", check);
    reaches("romacs--line-events", lines, "(list \"^$\" 'flush 1 nil (point-max))", check);
    reaches("romacs--duplicate-line-events", lines, "(list 1 (point-max) nil nil nil)", check);
}

/// A line far longer than a poll's budget: the pass quits at its poll, and
/// with the quit held it ends.
#[test]
fn line_plans_quit_and_end_on_one_long_line() {
    let long = "(progn (insert (make-string 10000000 ?a)) (insert \"\\nx\\nx\\n\"))";
    let check = "(= (buffer-size) 10000005)";
    reaches("romacs--line-events", long, "(list \"x\" 'keep 1 1 (point-max))", check);
    reaches("romacs--line-events", long, "(list \"x\" 'flush 1 nil (point-max))", check);
    reaches("romacs--duplicate-line-events", long, "(list 1 (point-max) nil nil nil)", check);
    reaches("romacs--duplicate-line-events", long, "(list 1 (point-max) t nil nil)", check);
}

/// A press while the pass is under way on a line full of matches quits at
/// its next poll: the pass, left alone, reads ten million of them.
#[test]
fn line_plans_quit_inside_a_line_full_of_matches() {
    let (mut vm, signal) = busy_vm();
    eval(&mut vm, "(insert (make-string 10000000 ?a))");
    let call = prepare(&mut vm, "romacs--line-events", "(list \"a\" 'keep 1 1 (point-max))");
    let press = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        signal.interrupt()
    });
    let outcome = invoke(&mut vm, call);
    assert!(press.join().unwrap(), "a busy evaluator takes the press");
    assert!(quit_signalled(&mut vm, &outcome), "the press ended the pass");
}

/// A syntax table where `;` starts a comment a newline ends and `'` is an
/// expression prefix, as Lisp's are.
const SYNTAX: &str = "(let ((st (copy-syntax-table))) (modify-syntax-entry ?\\; \"<\" st) \
    (modify-syntax-entry ?\\n \">\" st) (modify-syntax-entry ?' \"'\" st) (set-syntax-table st))";

#[test]
fn syntax_scans_quit_before_point_moves() {
    let text = format!("(progn {SYNTAX} (insert \"(\" (make-string 50000 ?a) \")\") (goto-char 1))");
    reaches("scan-lists", &text, "(list 1 1 0)", "(= (point) 1)");
    reaches("scan-lists", &text, "(list (point-max) -1 0)", "(= (point) 1)");
    reaches("parse-partial-sexp", &text, "(list 1 (point-max) most-positive-fixnum)", "(= (point) 1)");
    // Lists, each step a change of depth the scanner reads one at a time.
    let lists = format!("(progn {SYNTAX} (insert \"(\") (dotimes (_ 25000) (insert \"()\")) (insert \")\") (goto-char 1))");
    reaches("parse-partial-sexp", &lists, "(list 1 (point-max) most-positive-fixnum)", "(= (point) 1)");
    let comments = format!("(progn {SYNTAX} (dotimes (_ 5000) (insert \";; c\\n\")) (goto-char 1))");
    reaches("forward-comment", &comments, "(list 100000)", "(= (point) 1)");
    reaches("forward-comment", &format!("(progn {comments} (goto-char (point-max)))"), "(list -100000)", "(= (point) (point-max))");
    let quotes = format!("(progn {SYNTAX} (insert (make-string 50000 ?')))");
    reaches("backward-prefix-chars", &quotes, "nil", "(= (point) (point-max))");
}

#[test]
fn text_loops_quit_before_they_change_anything() {
    let text = "(progn (insert (make-string 50000 ?a)) (goto-char 1))";
    reaches("skip-chars-forward", text, "(list \"a\")", "(= (point) 1)");
    reaches("string-width", "(setq s (make-string 50000 ?a))", "(list s)", "t");
    reaches("upcase", "(setq s (make-string 50000 ?a))", "(list s)", "(string= s (make-string 50000 ?a))");
    reaches("subst-char-in-region", text, "(list 1 (point-max) ?a ?b)", "(string= (buffer-string) (make-string 50000 ?a))");
    // A unibyte buffer's scan polls too.
    let bytes = "(progn (set-buffer-multibyte nil) (insert (make-string 200000 ?a)) (goto-char 1))";
    reaches("subst-char-in-region", bytes, "(list 1 (point-max) ?a ?b)", "(string= (buffer-string) (make-string 200000 ?a))");
    reaches("string-distance", "(setq a (make-string 1100 ?a) b (make-string 1100 ?b))", "(list a b)", "t");
    let multibyte_indent = "(progn (insert (make-string 50000 ?\\s) \"x\") (goto-char 1))";
    reaches("current-indentation", multibyte_indent, "nil", "(= (point) 1)");
    let byte_buffer_setup = "(progn (set-buffer-multibyte nil) (insert (make-string 50000 ?\\s) \"x\") (goto-char 1))";
    reaches("current-indentation", byte_buffer_setup, "nil", "(= (point) 1)");
}

#[test]
fn a_property_walk_lisp_calls_quits() {
    let runs = "(progn (insert (make-string 8000 ?x)) \
      (let ((i 1)) (while (< i 8000) (put-text-property i (1+ i) 'face (if (= 0 (% i 2)) 'bold 'italic)) (setq i (1+ i)))))";
    reaches("next-single-char-property-change", runs, "(list 1 'display)", "t");
    reaches("previous-single-char-property-change", runs, "(list 8000 'display)", "t");
    let unibyte = "(progn (set-buffer-multibyte nil) (insert (make-string 8000 ?x)) \
      (let ((i 1)) (while (< i 8000) (put-text-property i (1+ i) 'face (if (= 0 (% i 2)) 'bold 'italic)) (setq i (1+ i)))))";
    reaches("previous-single-char-property-change", unibyte, "(list 8000 'display)", "t");
    let other = format!(r#"(progn (setq target (get-buffer-create "other"))
        (with-current-buffer target (set-buffer-multibyte nil) {runs}))"#);
    reaches("previous-single-char-property-change", &other, "(list 8001 'display target)",
            "(not (eq (current-buffer) target))");
}

#[test]
fn tree_sitter_visible_retry_keeps_the_callers_stop() {
    let (mut vm, _) = busy_vm();
    assert_eq!(eval(&mut vm, "(treesit-language-available-p 'c)"), Value::TRUE);
    eval(&mut vm, "(progn (dotimes (_ 20000) (insert \"int x;\n\")) (setq parser (treesit-parser-create 'c)))");
    let call = prepare(&mut vm, "treesit-parser-root-node", "(list parser)");
    // The first native stop has no Lisp quit to deliver, so parsing retries.
    let (outcome, polls) = crate::quit::query_polls::count_once(1, || invoke(&mut vm, call));
    assert!(outcome.is_ok(), "the visible parse retried successfully");
    assert!(polls > 1, "the visible parse retried with quit armed");
}

#[test]
fn tree_sitter_parse_and_query_quit() {
    let (mut vm, _) = busy_vm();
    // The system C grammar, as `tests/treesit.rs` finds it.
    assert_ne!(eval(&mut vm, "(treesit-language-available-p 'c)"), Value::NIL, "the system C grammar is available");
    let c = "(progn (insert \"int a[] = {\" (let (parts) (dotimes (i 30000) (push (number-to-string i) parts)) (mapconcat #'identity parts \", \")) \"};\") \
             (setq parser (treesit-parser-create 'c)))";
    reaches("treesit-parser-root-node", c, "(list parser)", "t");
    let parsed = format!("(progn {c} (setq root (treesit-parser-root-node parser)))");
    reaches("treesit-query-capture", &parsed, "(list root '((number_literal) @n))", "t");
    // A query that matches nothing (the text has no comments) stops in the
    // cursor's walk, at its progress callback.
    reaches("treesit-query-capture", &parsed, "(list root '((comment) @c))", "t");
}

/// Coding conversion stops between the chunks of its passes, before the
/// new string is made: a long non-ASCII encode, and a decode that carriage
/// returns keep off its fast path.
#[test]
fn coding_conversion_quits_between_chunks() {
    // `undecided', which the runtime defines itself, plus `utf-8-auto' over
    // a large BOM-less UTF-8 input hitting the detector and UTF-8 fast path.
    let setup = "(progn
                   (define-coding-system-internal 'utf-8 ?U 'utf-8 nil t nil nil nil nil 0 nil nil nil nil)
                   (define-coding-system-internal 'utf-8-with-signature ?U 'utf-8 nil t nil nil nil nil 0 nil nil nil t)
                   (define-coding-system-internal 'utf-8-auto ?U 'utf-8 nil t nil nil nil nil 0 nil nil nil '(utf-8-with-signature . utf-8))
                   (encode-coding-string \"é\" 'undecided) (decode-coding-string \"a\" 'undecided)
                   (setq s (make-string 50000 ?é))
                   (setq crlf (string-to-unibyte (make-string 50000 ?\\r)))
                   (setq utf8-bytes (encode-coding-string s 'utf-8)))";
    reaches("encode-coding-string", setup, "(list s 'undecided)", "t");
    reaches("decode-coding-string", setup, "(list crlf 'undecided)", "t");
    // call-process's output, decoded before it is inserted.
    reaches("romacs--decode-output", setup, "(list crlf 'undecided)", "t");
    reaches("decode-coding-string", setup, "(list utf8-bytes 'utf-8-auto)", "t");
    reaches("romacs--decode-output", setup, "(list utf8-bytes 'utf-8-auto)", "t");
}

#[test]
fn compare_buffer_substrings_quits_between_chunks() {
    let setup = "(progn (setq b1 (get-buffer-create \"cmp-1\") b2 (get-buffer-create \"cmp-2\")) \
                 (set-buffer b1) (insert (make-string 50000 ?a)) (set-buffer b2) (insert (make-string 50000 ?a)))";
    reaches("compare-buffer-substrings", setup, "(list b1 nil nil b2 nil nil)", "t");
}

/// A quit scope ends at any entry below the primitive that declared it.
/// Lisp entered from inside one (a predicate, a filter, a watcher) runs
/// outside it, so the primitives it calls start outside it too: a `puthash`
/// that rehashes an `equal` table under them cannot quit halfway. Each
/// generated primitive's entry asserts it starts outside a caller's scope;
/// `make-list` is one. The scope is the caller's again on return.
#[test]
fn a_quit_scope_ends_at_lisp_entry() {
    let (mut vm, _signal) = busy_vm();
    let witness = eval(&mut vm, "(symbol-function 'make-list)");
    assert!(generated(witness).is_some(), "make-list is a generated primitive");
    let predicate = eval(&mut vm, "(lambda ()
      (let ((h (make-hash-table :test 'equal)))
        (dotimes (i 3000) (puthash (make-list 40 i) i h))
        (hash-table-count h)))");
    // Inside a primitive's scope, as `Leaf::quittable` grants it.
    vm.mutator.native_quit = true;
    let count = vm.reader_call(predicate, &[]);
    assert_eq!(count.ok().and_then(Value::integer_value), Some(3000), "the Lisp ran to its end");
    assert!(vm.mutator.native_quit, "the scope is the caller's again once the Lisp returns");
}

/// A kernel the engine runs for a primitive whose failures are text polls
/// per chunk inside the scope the engine's call target grants: `append`'s
/// new list, `min` and `max` over their arguments, `format`'s print. Its
/// quit waits in `propagated_escape` behind `quit::ESCAPED` for the engine
/// to raise, so a `throw-on-input` throw would cross it whole. Under
/// `inhibit-quit` each runs to its end; so does each without the scope, as
/// a native caller with no escape channel calls it.
#[test]
fn kernels_the_engine_runs_quit_per_chunk() {
    use crate::Primitive::{Append, DeepEqual, Format, Max, Min};
    fn call(vm: &mut Vm, p: crate::Primitive, args: &[Value], scoped: bool) -> crate::Result<Value> {
        vm.with_kernel_stack(args, |vm, n| {
            if scoped { vm.inside_quit_scope(|vm| vm.primitive(p, 0, n)) } else { vm.primitive(p, 0, n) }
        })
    }
    for (p, args) in [(Append, "(list (make-list 50000 1) nil)"), (Append, "(list (make-string 50000 ?a) nil)"),
                      (Min, "(make-list 50000 1)"), (Max, "(make-list 50000 1)"), (Format, "(list \"%S\" (make-list 50000 'a))"),
                      (Format, "(list \"%S\" (make-string 50000 ?a))"), (Append, "(list (make-bool-vector 50000 t) nil)"),
                      (DeepEqual, "(list (make-list 50000 1) (make-list 50000 1))")] {
        let (mut vm, signal) = busy_vm();
        let list = eval(&mut vm, args);
        let mut values = Vec::new();
        let mut tail = list;
        while let Some((car, cdr)) = Leaf::new(&mut vm).pair(tail) {
            values.push(car);
            tail = cdr;
        }
        assert!(signal.interrupt(), "a busy evaluator takes the press");
        assert!(call(&mut vm, p, &values, false).is_ok(), "{p:?}: without the scope the call ends with a value");
        assert!(signal.due(), "{p:?}: without the scope the press stays pending");
        let consed = vm.allocation.consed.conses;
        let outcome = call(&mut vm, p, &values, true);
        assert_eq!(outcome.err().as_deref(), Some(crate::quit::ESCAPED), "{p:?}: no quit at its poll");
        // `append' quits in its walk of an argument, before the new list's
        // first cons: the walk polls, not only the build after it.
        if p == Append { assert_eq!(vm.allocation.consed.conses, consed, "{args}: a cons made before the quit"); }
        let quit = vm.intern("quit");
        assert!(matches!(vm.mutator.propagated_escape, Some(crate::threaded::Escape::Signal(c, _)) if c == quit), "{p:?}: the quit is pending");
        vm.mutator.propagated_escape = None;
        vm.mutator.quit_unwinding = false;
        eval(&mut vm, "(setq inhibit-quit t)");
        assert!(signal.interrupt());
        assert!(call(&mut vm, p, &values, true).is_ok(), "{p:?}: under inhibit-quit the call ends with a value");
        assert!(signal.due(), "{p:?}: inhibit-quit holds the press");
    }
}

/// A native poll quits while a form compiles and a macro expands, as the
/// engine's safepoint quits the expander: the compiler defers that quit to
/// the form's reach. Here the printer runs inside an expansion as the
/// compiler sets one up; under `inhibit-quit` it runs to its end.
#[test]
fn a_native_poll_quits_inside_a_compiling_macro_expansion() {
    let (mut vm, signal) = busy_vm();
    eval(&mut vm, "(setq l (make-list 50000 'a))");
    let call = prepare(&mut vm, "prin1-to-string", "(list l)");
    vm.mutator.compile_depth += 1;
    vm.mutator.expanding.push(0);
    assert!(signal.interrupt(), "a busy evaluator takes the press");
    let outcome = invoke(&mut vm, call);
    assert!(quit_signalled(&mut vm, &outcome), "the printer's poll did not quit inside the expansion");
    vm.mutator.quit_unwinding = false;
    let inhibit = vm.slot("inhibit-quit");
    vm.set_var(inhibit, Value::TRUE);
    let call = prepare(&mut vm, "prin1-to-string", "(list l)");
    assert!(signal.interrupt());
    assert!(invoke(&mut vm, call).is_ok(), "under inhibit-quit the print ends with a value");
    assert!(signal.due(), "inhibit-quit holds the press");
    vm.set_var(inhibit, Value::NIL);
    vm.mutator.expanding.pop();
    vm.mutator.compile_depth -= 1;
}

/// A C-g an `inhibit-quit` held, released before the call, leaves
/// `quit-flag` set and no press: a native poll quits for it at once, as GNU's
/// `maybe_quit` reads `Vquit_flag`, through the mutable poll (`append`'s
/// kernel) and the borrowed probe (base64's decoder) alike. Under
/// `inhibit-quit` the call runs to its end.
#[test]
fn a_native_poll_quits_for_a_latched_quit_flag() {
    use crate::Primitive::Append;
    let (mut vm, signal) = busy_vm();
    let list = eval(&mut vm, "(make-list 50000 1)");
    let (flag, inhibit) = (vm.slot("quit-flag"), vm.slot("inhibit-quit"));
    let append = |vm: &mut Vm| {
        vm.with_kernel_stack(&[list, Value::NIL], |vm, n| vm.inside_quit_scope(|vm| vm.primitive(Append, 0, n)))
    };
    vm.set_var(flag, Value::TRUE);
    assert!(!signal.due(), "no press, only the flag");
    assert_eq!(append(&mut vm).err().as_deref(), Some(crate::quit::ESCAPED), "append did not quit for quit-flag");
    assert_eq!(vm.var(flag), Value::NIL, "the quit took the flag");
    vm.mutator.propagated_escape = None;
    vm.mutator.quit_unwinding = false;
    let call = prepare(&mut vm, "base64-decode-string", "(list (base64-encode-string (make-string 100000 ?a) t))");
    vm.set_var(flag, Value::TRUE);
    let outcome = invoke(&mut vm, call);
    assert!(quit_signalled(&mut vm, &outcome), "base64's probe did not stop for quit-flag");
    vm.mutator.quit_unwinding = false;
    vm.set_var(inhibit, Value::TRUE);
    vm.set_var(flag, Value::TRUE);
    assert!(append(&mut vm).is_ok(), "under inhibit-quit append ends with a value");
    vm.set_var(inhibit, Value::NIL);
    vm.set_var(flag, Value::NIL);
}

/// A C-g that lands in a kernel's poll reaches Lisp as `quit`, never as an
/// error made of the poll's text: through `append` the engine runs, `apply`'s
/// spread, and the loader's read of one long form.
#[test]
fn a_kernel_s_or_the_loader_s_quit_reaches_lisp_as_quit() {
    let dir = std::env::temp_dir().join(format!("quit-kernel-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("long.el");
    std::fs::write(&file, format!("(setq long '({}))\n", (0..400_000).map(|i| i.to_string()).collect::<Vec<_>>().join(" "))).unwrap();
    // Each list is made before the press can come, outside the handler.
    for (setup, form) in [("(setq big (make-list 2000000 1))", "(condition-case nil (while t (append big nil)) (quit 'q))".to_string()),
                          ("(setq big (make-list 3000000 1))", "(condition-case nil (while t (apply #'max big)) (quit 'q))".to_string()),
                          ("nil", format!("(condition-case nil (while t (load {:?} nil t t)) (quit 'q))", file.display().to_string()))] {
        let (mut vm, signal) = busy_vm();
        vm.eval_source_raw(setup).unwrap();
        let presser = { let signal = signal.clone(); std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_millis(300)); signal.interrupt() }) };
        let outcome = vm.eval_source_raw(&form).map(|v| vm.display(v).unwrap());
        assert!(presser.join().unwrap(), "a busy evaluator takes the press");
        assert_eq!(outcome.as_deref(), Ok("q"), "{form}: the quit did not reach Lisp as `quit`");
    }
}

/// Region casing reads the region a chunk at a time before its change
/// starts (no undo and no hooks, so no Lisp runs first): a quit leaves the
/// text as it was and the buffer unmodified, on the fast path
/// (`upcase-region`, `downcase-region`) and the general one.
#[test]
fn region_casing_quits_before_its_change_starts() {
    let quiet = "(setq buffer-undo-list t before-change-functions nil after-change-functions nil first-change-hook nil)";
    for (name, from) in [("upcase-region", 'a'), ("downcase-region", 'A'), ("capitalize-region", 'a'), ("upcase-initials-region", 'a')] {
        let setup = format!("(progn {quiet} (insert (make-string 50000 ?{from})) (set-buffer-modified-p nil) (goto-char 1) (setq deactivate-mark nil))");
        let check = format!("(and (string= (buffer-string) (make-string 50000 ?{from})) (not (buffer-modified-p)) (not deactivate-mark))");
        reaches(name, &setup, "(list 1 (point-max))", &check);
    }
}

/// `json-parse-string` steps over a long run of whitespace a bounded skip
/// at a time, before a token, past `:`, `,`, `[` or `{`, or after the
/// value, and `json-serialize` counts a plist's repeated keys, which write
/// nothing: each is polled.
#[test]
fn json_whitespace_and_repeated_keys_quit() {
    for (before, after) in [("", "1"), ("{\\\"a\\\":", "1}"), ("[0,", "1]"), ("[", "1]"), ("{", "}"), ("1", "")] {
        let setup = format!("(setq s (concat \"{before}\" (make-string 5000000 ?\\s) \"{after}\"))");
        reaches("json-parse-string", &setup, "(list s)", "t");
    }
    reaches("json-serialize", "(setq p (let (l) (dotimes (_ 5000) (push 1 l) (push :a l)) l))", "(list p)", "t");
}

/// `romacs-pbkdf2-hmac` asks its quit probe between runs of iterations.
#[test]
fn pbkdf2_quits_between_iterations() {
    reaches("romacs-pbkdf2-hmac", "t", "(list 'sha1 \"password\" \"salt\" 20000)", "t");
}

/// Step 7's rows: each polls per chunk inside its own scope, before it
/// makes anything, and ends in `quit` with a press counted.
#[test]
fn chunked_rows_quit_before_they_make_anything() {
    reaches("base64-decode-string", "(setq s (base64-encode-string (make-string 100000 ?a) t))", "(list s)", "t");
    reaches("current-column", "(progn (insert (make-string 50000 ?a)) (goto-char (point-max)))", "nil", "(= (point) (point-max))");
    reaches("current-column", "(progn (insert (propertize \"x\" 'invisible t) (make-string 50000 ?a)) (goto-char (point-max)))", "nil", "(= (point) (point-max))");
    reaches("move-to-column", "(progn (insert (propertize \"x\" 'display \"y\") (make-string 50000 ?a)) (goto-char 1))", "(list 60000)", "t");
    let folds = "(progn (setq line-move-visual nil line-move-ignore-invisible t last-command nil track-eol nil) (set-buffer-multibyte nil) (insert \"a\\nb\" (make-string 4096 ?x) \"c\")
        (dotimes (i 4096) (put-text-property (+ i 4) (+ i 5) 'invisible (if (= 0 (% i 2)) 'even 'odd))) (goto-char 2))";
    reaches("romacs--line-move", folds, "(list 1 t)", "t");
    reaches("make-string", "nil", "(list 50000 ?a)", "t");
    reaches("string-to-multibyte", "(setq s (string-to-unibyte (make-string 50000 ?a)))", "(list s)", "(not (multibyte-string-p s))");
    reaches("find-coding-systems-region-internal", "(setq s (make-string 50000 ?é))", "(list s nil)", "t");
}

#[test]
fn coding_region_searches_quit_inside_an_ascii_prefix() {
    let setup = r#"(setq s (concat (make-string 50000 ?x) "é"))"#;
    let check = "(= (length s) 50001)";
    reaches("check-coding-systems-region", setup, "(list s nil '(undecided))", check);
    reaches("unencodable-char-position", setup, "(list 0 nil 'undecided nil s)", check);
}

/// Base64 encoding polls between 3-byte-aligned slices, before anything is
/// made; its text matches an unpolled encode across the slice edges.
#[test]
fn base64_encoding_quits_between_slices() {
    reaches("base64-encode-string", "(setq s (make-string 100000 ?a))", "(list s)", "t");
    reaches("base64url-encode-string", "(setq s (make-string 100000 ?a))", "(list s)", "t");
}

#[test]
fn row_matching_quits() {
    let setup = "(progn (setq rows (make-vector 500 nil) i 0) (while (< i 500) (aset rows i (vector i \"title\")) (setq i (1+ i))))";
    reaches("romacs-match-rows", setup, "(list rows \"title\" '(0 1))", "(= (length rows) 500)");
    reaches("romacs-match-rows", setup, "(list rows \"!zq\" '(0 1))", "(= (length rows) 500)");
}

const ROWS: &str = r#"(progn
  (setq rows (make-vector 500 nil) columns [[0 6 right nil] [1 nil nil (face bold)]] i 0)
  (while (< i 500) (aset rows i (vector i (concat "title " (number-to-string i)))) (setq i (1+ i)))
  (buffer-enable-undo)
  (insert "before\nafter\n")
  (put-text-property 1 5 'face 'italic)
  (undo-boundary)
  (goto-char 8)
  (setq marks (list (copy-marker 8) (copy-marker 8 t) (copy-marker 11)) over (list (make-overlay 3 8) (make-overlay 8 11)))
  (set-buffer-modified-p nil)
  (defalias 'state (lambda ()
    (list (buffer-string) (let ((at 1) out) (while at (setq out (cons (list at (text-properties-at at)) out) at (next-property-change at))) out)
          (point) (buffer-modified-p) (buffer-modified-tick) (mapcar 'marker-position marks)
          (mapcar (lambda (o) (list (overlay-start o) (overlay-end o))) over)
          (mapcar (lambda (e) (if (markerp (car-safe e)) (cons 'marker (cdr e)) e)) buffer-undo-list)))))"#;

/// A press at any of `romacs-insert-rows` polls, one each 64 rows and one
/// before the insertion, quits with the buffer as it was, and the same call
/// then inserts its rows; a stop that is no press prints them again.
#[test]
fn rows_insertion_quits_at_each_poll() {
    let args = "(list rows columns '((id . 0)))";
    let state = |vm: &mut Vm| vm.eval_source("(state)").unwrap().display().unwrap();
    let session = || {
        let (mut vm, signal) = busy_vm();
        eval(&mut vm, ROWS);
        let call = prepare(&mut vm, "romacs-insert-rows", args);
        (vm, signal, call)
    };
    let (mut vm, _, call) = session();
    let before = state(&mut vm);
    let (outcome, polls) = crate::quit::query_polls::count(None, || invoke(&mut vm, call));
    assert_eq!(outcome.ok().and_then(Value::integer_value), Some(500));
    assert_eq!(polls, 9, "eight for 500 rows, one once they are printed");
    let after = state(&mut vm);
    assert_ne!(before, after);
    for at in 1..=polls {
        let (mut vm, signal, call) = session();
        assert!(signal.interrupt(), "a busy evaluator takes the press");
        let (outcome, asked) = crate::quit::query_polls::count(Some(at), || invoke(&mut vm, call));
        assert!(quit_signalled(&mut vm, &outcome), "no quit at poll {at}");
        assert_eq!(asked, at, "it printed on past the press");
        assert!(!signal.due(), "the press was taken");
        vm.mutator.quit_unwinding = false;
        assert_eq!(state(&mut vm), before, "after a quit at poll {at}");
        let call = prepare(&mut vm, "romacs-insert-rows", args);
        assert_eq!(invoke(&mut vm, call).ok().and_then(Value::integer_value), Some(500));
        assert_eq!(state(&mut vm), after, "inserted after a quit at poll {at}");

        let (mut vm, _, call) = session();
        let (outcome, asked) = crate::quit::query_polls::count_once(at, || invoke(&mut vm, call));
        assert_eq!(outcome.ok().and_then(Value::integer_value), Some(500), "a stop that is no press at poll {at}");
        assert_eq!(asked, at + polls, "printed again whole");
        assert_eq!(state(&mut vm), after, "inserted after a stop at poll {at}");
    }
}

#[test]
fn window_navigation_quits_during_frame_scans_and_repeated_moves() {
    let setup = "(progn
                   (setq start-window (selected-window))
                   (let ((n 520) (args (list (cons 'parent-frame (selected-frame)))))
                     (while (> n 0) (romacs--create-frame args) (setq n (1- n)))))";
    let unchanged = "(eq start-window (selected-window))";
    reaches("window-list-1", setup, "(list nil t t)", unchanged);
    reaches("other-window", "(setq start-window (selected-window))", "(list 2048)", unchanged);
}
