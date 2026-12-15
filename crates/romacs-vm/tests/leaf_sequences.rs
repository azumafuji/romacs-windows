use romacs_vm::Vm;
include!("support/eval.rs");

fn check(name: &str, source: &str, expected: &str) {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_collection_floor(1);
    let expression = if expected.starts_with('"') {
        format!("(equal {source} {expected})")
    } else {
        source.to_owned()
    };
    let expected = if expected.starts_with('"') {
        "t"
    } else {
        expected
    };
    let actual = match vm.eval_source(&expression) {
        Ok(value) => value.display().unwrap(),
        Err(error) => format!("ERROR: {error}"),
    };
    assert_eq!(actual, expected, "{name}: {source}");
}

#[test]
fn sort_stable_keywords_and_legacy_identity() {
    check(
        "sort_stable_reverse",
        "(sort '((2 . a) (1 . b) (2 . c)) :key #'car :lessp #'< :reverse t)",
        "((2 . a) (2 . c) (1 . b))",
    );
    check(
        "sort_copy_default",
        "(let* ((x (list 3 1 2)) (y (sort x :lessp #'<))) (list x y (eq x y)))",
        "((3 1 2) (1 2 3) nil)",
    );
    check("sort_legacy_identity", "(let* ((x (list 3 1 2)) (tail (cdr x)) (y (sort x #'<))) (list x (eq x y) (eq tail (cdr y))))", "((1 2 3) t t)");
    check(
        "sort_vector_copy",
        "(let* ((x (vector 3 1 2)) (y (sort x :lessp #'<))) (list x y (eq x y)))",
        "([3 1 2] [1 2 3] nil)",
    );
    check("sort_vector_in_place", "(let* ((x (vector 3 1 2)) (y (funcall #'sort x :lessp #'< :in-place t))) (list x (eq x y)))", "([1 2 3] t)");
}

#[test]
fn sort_small_run_and_binary_callback_order() {
    for (source, expected) in [
        ("(let ((trace nil)) (sort '(4 3 2 1) :lessp (lambda (a b) (push (list a b) trace) (< a b))) (nreverse trace))", "((3 4) (2 3) (1 2))"),
        ("(let ((trace nil)) (sort '(1 2 3 4) :lessp (lambda (a b) (push (list a b) trace) (< a b))) (nreverse trace))", "((2 1) (3 2) (4 3))"),
        ("(let ((trace nil)) (sort '(3 1 4 2) :lessp (lambda (a b) (push (list a b) trace) (< a b))) (nreverse trace))", "((1 3) (4 1) (4 3) (2 3) (2 1))"),
        ("(let ((trace nil)) (sort '(2 2 1 2) :lessp (lambda (a b) (push (list a b) trace) (< a b))) (nreverse trace))", "((2 2) (1 2) (1 2) (1 2) (2 2) (2 2))"),
        ("(let ((trace nil)) (sort '((2 . a) (1 . b) (2 . c)) :reverse t :key (lambda (x) (push (cdr x) trace) (car x)) :lessp #'<) (nreverse trace))", "(c b a)"),
    ] {
        check("sort_small_gnu_callbacks", source, expected);
    }
}

#[test]
fn sort_errors_and_boundaries() {
    for (name, source, expected) in [
        ("sort_keyword_identity", "(condition-case nil (progn (sort nil (make-symbol \":reverse\") t) 'accepted) (error 'rejected))", "rejected"),
        ("empty_ignores_predicate", "(sort nil 'invalid)", "nil"),
        ("singleton_ignores_key", "(sort '(1) :key 'invalid)", "(1)"),
        (
            "singleton_copy",
            "(let ((x (list 1))) (eq x (sort x)))",
            "nil",
        ),
        (
            "sort_wrong_type",
            "(condition-case e (sort \"abc\") (error e))",
            "(wrong-type-argument list-or-vector-p \"abc\")",
        ),
        (
            "sort_invalid_keywords",
            "(condition-case e (sort nil :key #'car :reverse) (error e))",
            "(error \"Invalid argument list\")",
        ),
        (
            "sort_unknown_keyword",
            "(condition-case e (sort nil :bad 1) (error e))",
            "(error \"Invalid keyword argument\" :bad)",
        ),
        (
            "sort_dotted",
            "(condition-case e (sort '(1 . bad) #'<) (error e))",
            "(wrong-type-argument listp bad)",
        ),
    ] {
        check(name, source, expected);
    }
}

#[test]
fn mapconcat_mapping_separator_and_sequence_contract() {
    for (name, source, expected) in [
        ("mapconcat_callback", "(mapconcat (lambda (x) (list (+ x 64))) '(1 2 3) \"-\")", "\"A-B-C\""),
        ("mapconcat_vector", "(funcall #'mapconcat #'identity [\"a\" \"b\"] '(955))", "\"aλb\""),
        ("mapconcat_string", "(mapconcat #'list \"λ雪\" [45])", "\"λ-雪\""),
        ("mapconcat_default_separator", "(mapconcat #'identity '(\"a\" nil \"b\"))", "\"ab\""),
        ("mapconcat_empty_skips_checks", "(mapconcat 'invalid nil 'invalid)", "\"\""),
        ("mapconcat_single_skips_separator", "(mapconcat #'identity '(\"a\") 'invalid)", "\"a\""),
        ("mapconcat_all_callbacks_before_concat", "(let ((n 0)) (condition-case e (mapconcat (lambda (x) (setq n (1+ n)) x) '(1 2) \"-\") (error (list n e))))", "(2 (wrong-type-argument sequencep 1))"),
        ("mapconcat_dotted_preflight", "(condition-case e (mapconcat 'invalid '(1 . bad)) (error e))", "(wrong-type-argument listp bad)"),
    ] { check(name, source, expected); }
}

// Natively ordered keys sort without calling Lisp; other predicates run
// GNU sort.c's timsort, at most O(n log n) stable calls.
const PAIRS: &str = "(let ((s 7) (i 0) l) (while (< i 300) (setq s (% (+ (* s 75) 74) 65537) i (1+ i)) (setq l (cons (cons (% s 7) i) l))) l)";
const WORDS: &str = "(let ((s 7) (i 0) l) (while (< i 300) (setq s (% (+ (* s 75) 74) 65537) i (1+ i)) (setq l (cons (concat (number-to-string (% s 13)) (if (= 0 (% s 3)) \"\" \"x\")) l))) l)";

#[test]
fn sort_large_inputs_stay_stable_and_agree_with_lisp_predicates() {
    let stable = format!(
        "(let* ((tail (sort {PAIRS} :key #'car :lessp (lambda (a b) (< a b)))) (ok t))
           (while (cdr tail)
             (let ((a (car tail)) (b (car (cdr tail))))
               (unless (or (< (car a) (car b)) (and (= (car a) (car b)) (> (cdr a) (cdr b)))) (setq ok nil)))
             (setq tail (cdr tail)))
           ok)"
    );
    check("sort_large_stable_lisp", &stable, "t");
    for (name, native, lisp) in [
        ("fixnum_key", format!("(sort {PAIRS} :key #'car :lessp #'<)"), format!("(sort {PAIRS} :key #'car :lessp (lambda (a b) (< a b)))")),
        ("fixnum_reverse", format!("(sort {PAIRS} :key #'car :lessp #'< :reverse t)"), format!("(sort {PAIRS} :key #'car :lessp (lambda (a b) (< a b)) :reverse t)")),
        ("value_less_default", format!("(sort {PAIRS} :key #'car)"), format!("(sort {PAIRS} :key #'car :lessp (lambda (a b) (< a b)))")),
        ("strings", format!("(sort {WORDS} 'string-lessp)"), format!("(sort {WORDS} (lambda (a b) (string-lessp a b)))")),
        ("strings_reverse_vector", format!("(sort (vconcat {WORDS}) :lessp #'string-lessp :reverse t)"), format!("(sort (vconcat {WORDS}) :lessp (lambda (a b) (string-lessp a b)) :reverse t)")),
        ("alias_chain", format!("(progn (defalias 'romacs-test-less 'string-lessp) (sort {WORDS} 'romacs-test-less))"), format!("(sort {WORDS} (lambda (a b) (string-lessp a b)))")),
        ("fixnum_greater", format!("(sort {PAIRS} :key #'car :lessp #'>)"), format!("(sort {PAIRS} :key #'car :lessp (lambda (a b) (> a b)))")),
        ("fixnum_greater_reverse", format!("(sort {PAIRS} :key #'car :lessp #'> :reverse t)"), format!("(sort {PAIRS} :key #'car :lessp (lambda (a b) (> a b)) :reverse t)")),
        ("greater_alias", format!("(progn (defalias 'romacs-test-greater '>) (sort {PAIRS} :key #'car :lessp 'romacs-test-greater))"), format!("(sort {PAIRS} :key #'car :lessp (lambda (a b) (> a b)))")),
    ] {
        check(name, &format!("(equal {native} {lisp})"), "t");
    }
}

/// Keys of 300 KB, alone or among empty ones, whose native sort polls
/// between runs of one key (romacs#345): its order, equal keys in theirs,
/// is a Lisp predicate's.
#[test]
fn sort_of_long_keys_agrees_with_a_lisp_predicate() {
    let keyed = "(let ((p (make-string 300000 ?a)) (i 0))
                   (mapcar (lambda (w) (cons (concat p w) (setq i (1+ i))))
                           '(\"5x\" \"1\" \"5x\" \"12\" \"0x\" \"1\" \"9\" \"3x\" \"12\" \"0\")))";
    let native = format!("(mapcar #'cdr (sort {keyed} :key #'car :lessp #'string-lessp))");
    let lisp = format!("(mapcar #'cdr (sort {keyed} :key #'car :lessp (lambda (a b) (string-lessp a b))))");
    check("long_keys", &format!("(list {native} (equal {native} {lisp}))"), "((10 5 2 6 4 9 8 1 3 7) t)");
    // Long keys among many empty ones: the longest sizes the run.
    let mixed = "(let ((p (make-string 300000 ?a)) (i 0) l)
                   (dotimes (k 200) (push (cons (if (= 0 (% k 50)) (concat p (number-to-string (- 9 (/ k 50)))) \"\") (setq i (1+ i))) l))
                   l)";
    let native = format!("(mapcar #'cdr (sort {mixed} :key #'car :lessp #'string-lessp))");
    let lisp = format!("(mapcar #'cdr (sort {mixed} :key #'car :lessp (lambda (a b) (string-lessp a b))))");
    check("mixed_long_keys", &format!("(equal {native} {lisp})"), "t");
}

#[test]
fn sort_large_lisp_predicates_are_called_n_log_n_times_and_signal() {
    check("sort_large_calls", &format!("(let ((n 0)) (sort {PAIRS} :key #'car :lessp (lambda (a b) (setq n (1+ n)) (< a b))) (< n 3000))"), "t");
    check("sort_large_predicate_error", &format!("(condition-case e (sort {PAIRS} :key #'car :lessp (lambda (a b) (if (= a 3) (error \"boom %d\" a) (< a b)))) (error e))"), "(error \"boom 3\")");
    check("sort_large_mixed_types_signal", &format!("(condition-case e (sort (cons 1 {WORDS}) #'string-lessp) (error (car e)))"), "wrong-type-argument");
    check("sort_redefined_predicate_is_called", &format!("(progn (defalias 'romacs-test-order 'string-lessp) (defalias 'romacs-test-order (lambda (a b) (string-lessp b a))) (equal (sort {WORDS} 'romacs-test-order) (sort {WORDS} :lessp #'string-lessp :reverse t)))"), "t");
}

/// The native path takes only a predicate a call would reach as the
/// built-in subr: a macro wrapping `<` or `>`, or an autoload, goes the
/// general path, which signals as pinned GNU does.
#[test]
fn sort_native_path_takes_only_what_a_call_would_call() {
    for (name, setup, predicate, expected) in [
        ("macro_greater", "(defalias 'romacs-test-gt-macro (cons 'macro #'>))", "'romacs-test-gt-macro", "invalid-function"),
        ("macro_less", "(defalias 'romacs-test-lt-macro (cons 'macro #'<))", "'romacs-test-lt-macro", "invalid-function"),
        ("autoload_less", "(autoload 'romacs-test-lt-autoload \"romacs-test-no-such-file\")", "'romacs-test-lt-autoload", "file-missing"),
        ("alias_greater", "(defalias 'romacs-test-gt-alias '>)", "'romacs-test-gt-alias", "(3 2 1)"),
        ("alias_to_macro", "(progn (defalias 'romacs-test-gt-macro2 (cons 'macro #'>)) (defalias 'romacs-test-to-macro 'romacs-test-gt-macro2))", "'romacs-test-to-macro", "invalid-function"),
        ("alias_to_autoload", "(progn (autoload 'romacs-test-gt-autoload \"romacs-test-no-such-file\") (defalias 'romacs-test-to-autoload 'romacs-test-gt-autoload))", "'romacs-test-to-autoload", "file-missing"),
    ] {
        check(name, &format!("(progn {setup} (condition-case e (sort (list 3 1 2) {predicate}) (error (car e))))"), expected);
    }
    // Sol's round-3 case: `t`'s cell, which is no slot reference, holding
    // a macro wrapping the built-in subr; and `symbol-function` reading the
    // macro flag back through the same slot lookup. The native path refuses
    // it, and the dispatcher signals invalid-function, as pinned GNU does.
    for op in ["<", ">"] {
        check(&format!("t_macro_{op}"),
              &format!("(let ((old (symbol-function t))) (unwind-protect (progn (fset 't (cons 'macro (symbol-function '{op}))) (condition-case e (progn (sort [1 3 2] t) 'sorted) (error (car e)))) (fset 't old)))"),
              "invalid-function");
    }
    // `t` holding the plain `>`: the native path (fixnums) and the general
    // path (a float among them) both sort by it, as pinned GNU does.
    check("t_plain_greater_matches_the_general_path",
          "(let ((old (symbol-function t))) (unwind-protect (progn (fset 't (symbol-function '>)) (list (condition-case e (sort [1 3 2] t) (error (car e))) (condition-case e (sort (list 1.5 3 2) t) (error (car e))))) (fset 't old)))",
          "([3 2 1] (3 2 1.5))");
    check("t_symbol_function_macro",
          "(let ((old (symbol-function t))) (unwind-protect (progn (fset 't (cons 'macro (symbol-function '>))) (car-safe (symbol-function 't))) (fset 't old)))",
          "macro");
    // Sol's case, on a vector: an uninterned symbol whose cell is a macro
    // wrapping the built-in subr.
    for op in ["<", ">"] {
        check(&format!("uninterned_macro_{op}"),
              &format!("(let ((p (make-symbol \"sort-macro\"))) (fset p (cons 'macro (symbol-function '{op}))) (condition-case e (sort [1 3 2] p) (error (car e))))"),
              "invalid-function");
    }
}

/// SOURCE printed by pinned GNU (`ROMACS_GNU_ORACLE`).
fn gnu(source: &str) -> String {
    let oracle = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let output = std::process::Command::new(oracle).args(["-Q", "--batch", "--eval", &format!("(prin1 {source})")]).output().unwrap();
    assert!(output.status.success(), "{source}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

/// A call whose function is `t` reads `t`'s function cell, as any symbol's
/// is read: `funcall`, `apply`, `sort`'s two paths, a compiled call and the
/// expansion of a macro through an alias of `t` (romacs#309).
#[test]
fn a_call_of_t_reads_its_function_cell_as_gnu_does() {
    for (setup, call) in [
        ("(fset 't #'+)", "(funcall t 1 2)"),
        ("(fset 't #'+)", "(apply t '(1 2))"),
        ("(fset 't (symbol-function '>))", "(sort [1 3 2] t)"),
        ("(fset 't (symbol-function '>))", "(sort (list 1.5 3 2) t)"),
        ("(fset 't (cons 'macro (symbol-function '>)))", "(sort [1 3 2] t)"),
        ("(fset 't (cons 'macro (symbol-function '>)))", "(funcall t 1 2)"),
        ("nil", "(funcall nil 1 2)"),
        ("(fset 't '(macro lambda () 42)) (fset 't13-alias 't)", "(eval '(t13-alias) t)"),
        ("(fset 't '(macro lambda () 42)) (fset 't13-alias 't) (fset 't13-alias2 't13-alias)", "(eval '(list (t13-alias2) (macroexpand '(t13-alias))) t)"),
        ("(fset 't '(lambda () 7)) (fset 't13-alias 't)", "(eval '(list (t13-alias) (t)) t)"),
    ] {
        let source = format!("(progn {setup} (condition-case e {call} (error (car e))))");
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        let actual = eval_display(&mut vm, &source).unwrap_or_else(|e| format!("ERROR: {e}"));
        assert_eq!(actual, gnu(&source), "{source}");
    }
}

/// GNU sort.c's timsort, call for call: the predicate sees pinned GNU's
/// arguments in pinned GNU's order, and the result is GNU's, on ordered,
/// reversed and random inputs, inputs that gallop through both merges,
/// sizes about minrun's edges, keys, `:reverse`, vectors, and a predicate
/// that answers t to everything. The traces print `(A . B)` per call.
#[test]
fn sort_calls_the_predicate_as_pinned_gnu_does() {
    // KIND's N keys as `cons'es (KEY . INDEX), in a list.
    let input = |kind: &str, n: usize| format!(
        "(let ((s 7) (i 0) l) (while (< i {n}) (setq s (% (+ (* s 75) 74) 65537)) \
           (push (cons {} i) l) (setq i (1+ i))) l)",
        match kind {
            "ordered" => format!("(- {n} i)"),
            "reversed" => "i".into(),
            "blocks" => "(+ (* 3 (% i 97)) (/ i 97))".into(),
            "sawtooth" => "(% i 50)".into(),
            "descending-blocks" => "(+ (* -100 (/ i 40)) (% i 40))".into(),
            _ => "(% s 1000)".into(),
        });
    let traced = |sequence: String, options: &str| format!(
        "(let* ((trace nil) (sorted (sort {sequence} {options} :lessp (lambda (a b) (push (cons (cdr a) (cdr b)) trace) (< (car a) (car b))))))
           (list (length trace) (nreverse trace) sorted))");
    let mut cases = Vec::new();
    for (kind, n) in [("ordered", 1000), ("reversed", 1000), ("random", 1000), ("random", 63), ("random", 64), ("random", 65),
                      ("blocks", 2000), ("sawtooth", 1500), ("descending-blocks", 1200)] {
        cases.push(traced(input(kind, n), ""));
    }
    cases.push(traced(input("random", 700), ":reverse t"));
    cases.push(traced(format!("(vconcat {})", input("blocks", 900)), ":in-place t"));
    cases.push(traced(input("random", 500), ":key (lambda (x) (cons (- (car x)) (cdr x)))"));
    cases.push(format!("(let ((n 0)) (list (sort {} :lessp (lambda (_a _b) (setq n (1+ n)) t)) n))", input("random", 600)));
    for source in cases {
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        let actual = eval_display(&mut vm, &source).unwrap_or_else(|e| format!("ERROR: {e}"));
        let expected = gnu(&source);
        assert!(actual == expected, "{source}\n  GNU    {}…\n  Romacs {}…", &expected[..expected.len().min(300)], &actual[..actual.len().min(300)]);
    }
}

/// The predicate is called N - 1 times on an ordered or a reversed input,
/// as pinned GNU calls it, and as often as GNU on a random one.
#[test]
fn sort_counts_calls_as_pinned_gnu() {
    let count = |keys: &str| format!("(let ((n 0)) (sort {keys} (lambda (a b) (setq n (1+ n)) (< a b))) n)");
    for (keys, calls) in [
        ("(let (l) (dotimes (i 1000) (push (- 1000 i) l)) l)", "999"),
        ("(let (l) (dotimes (i 1000) (push i l)) l)", "999"),
        ("(let (l) (dotimes (i 1000) (push i l)) (vconcat l))", "999"),
        ("(let ((s 7) l) (dotimes (_ 1000) (setq s (% (+ (* s 75) 74) 65537)) (push (% s 1000) l)) l)", "8645"),
    ] {
        check("sort_counts", &count(keys), calls);
    }
}
