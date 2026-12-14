use romacs_vm::Vm;

#[test]
fn gnu_modifier_escapes() {
    let mut vm = Vm::new();
    for (source, expected) in [
        (r"?\C-x", 24),
        (r"?\M-x", 134_217_848),
        (r"?\^X", 24),
        (r"?\s-x", 8_388_728),
        (r"?\H-x", 16_777_336),
        (r"?\S-x", 33_554_552),
        (r"?\A-x", 4_194_424),
        (r"?\C-1", 67_108_913),
        (r"?\C-\C-a", 67_108_865),
        (r"?\M-\C-x", 134_217_752),
        (r"?\C-?", 127),
    ] {
        let result = vm.eval_source(source).and_then(|v| v.as_integer());
        assert_eq!(result, Ok(expected), "GNU escape {source}");
    }
}

#[test]
fn gnu_string_modifiers() {
    let mut vm = Vm::new();
    for (source, expected) in [
        (r#"(aref "\C-a" 0)"#, 1),
        (r#"(aref "\C- " 0)"#, 0),
        (r#"(aref "\S-a" 0)"#, 65),
        (r#"(aref "\M-x" 0)"#, 248),
        (r#"(aref "\s-x" 1)"#, 45),
    ] {
        let result = vm.eval_source(source).and_then(|v| v.as_integer());
        assert_eq!(result, Ok(expected), "GNU string {source}");
    }
}

#[test]
fn meta_string_keeps_raw_octets() {
    let mut vm = Vm::new();
    let result = vm.eval_source(r#"(multibyte-string-p "\M-x")"#);
    assert!(
        matches!(&result, Ok(v) if *v == romacs_vm::Fixed::NIL),
        "Meta strings must retain GNU byte representation: {result:?}"
    );
}

#[test]
fn user_macros_cannot_compile_internal_annotations() {
    let mut vm = Vm::new();
    vm.eval_source("(defmacro when (&rest args) (error \"user macro executed\"))")
        .unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        vm.eval_source("'(insert-for-yank)").map(|_| ())
    }));
    assert!(result.is_ok(), "interning GNU input must not panic");
    assert!(
        result.unwrap().is_ok(),
        "internal compilation must not run user macros"
    );
}

#[test]
fn declarations_in_gnu_function_and_macro_bodies() {
    let mut vm = Vm::new();
    let result = vm
        .eval_source(
            "(defun s106-f (x) \"doc\" (declare (pure t) (side-effect-free t)) (+ x 1)) (s106-f 4)",
        )
        .and_then(|v| v.as_integer());
    assert_eq!(result, Ok(5), "function declaration is not a function call");
    let result = vm
        .eval_source("(defmacro s106-m (x) (declare (indent 1) (debug t)) (list '1+ x)) (s106-m 4)")
        .and_then(|v| v.as_integer());
    assert_eq!(result, Ok(5), "macro declaration is not a function call");
}

#[test]
fn gnu_lambda_macro_does_not_reexpand_function_operand() {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let mut child = Command::new(env!("CARGO_BIN_EXE_romacs-vm"))
        .args(["--source"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"(defmacro lambda (&rest cdr) (list 'function (cons 'lambda cdr))) (funcall (lambda (x) (+ x 1)) 4)").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "GNU lambda macro must not overflow: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "5");
}

#[test]
fn gnu_backquote_evaluation() {
    let mut vm = Vm::new();
    let result = vm
        .eval_source("`(a ,(+ 1 1) ,@(list 3 4) . z)")
        .and_then(|v| v.display());
    assert_eq!(
        result,
        Ok("(a 2 3 4 . z)".into()),
        "backquote evaluates comma and splice"
    );
}

/// A float spelled with `e+INF` or `e+NaN` after any significand reads as
/// GNU's `string_to_number` reads it: an infinity, or a NaN whose payload is
/// the leading integer (romacs#95's `subr-test-evenp` and `-oddp` read
/// `2.0e+NaN` and `3.0e+NaN`). Each against pinned GNU's printed value.
#[test]
fn infinities_and_nans_read_as_gnu_reads_them() {
    let tokens = ["0.0e+NaN", "-0.0e+NaN", "1.0e+NaN", "3.0e+NaN", "-3.0e+NaN", "3e+NaN", "1.5e+NaN", "2.e+NaN",
                  "+7.0e+NaN", "1.0e+INF", "-1.0e+INF", "5e+INF", "2.25e+INF", "-3.75e+INF", "3.0e+NaNx", "1.0e+INFx", "1.0e+nan", ".5e+NaN", "-.5e+NaN", ".5e+INF"];
    let source = format!("(mapcar (lambda (s) (let ((v (car (read-from-string s)))) (list (type-of v) (prin1-to-string v)))) '({}))",
                         tokens.map(|t| format!("{t:?}")).join(" "));
    let oracle = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let output = std::process::Command::new(oracle).args(["-Q", "--batch", "--eval", &format!("(prin1 {source})")]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let actual = vm.eval_source(&source).and_then(romacs_vm::Local::display).unwrap();
    assert_eq!(actual, String::from_utf8(output.stdout).unwrap());
}

/// Unescaped these names read as numbers, but an interned symbol must
/// survive the same print/read round trip as an ordinary name.
#[test]
fn numeric_symbol_names_round_trip_through_the_reader() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    for token in ["1E+NaN", "1e+NaN", "+7.0e+NaN", "-3.5e+NaN", "1E+INF", "-1e+INF", "1e2", "42.", "42", "ordinary"] {
        let source = format!("(let ((sym (intern {token:?}))) (eq sym (read (prin1-to-string sym))))");
        assert_eq!(vm.eval_source(&source).and_then(romacs_vm::Local::display).as_deref(), Ok("t"), "{token}");
    }
}

/// A NaN literal in source, as subr-tests.el's `(oddp 3.0e+NaN)` reads
/// it: a float inside a form and a list, printed as pinned GNU prints it.
#[test]
fn nan_literals_in_source_read_as_floats() {
    let source = "(list (floatp 3.0e+NaN) (prin1-to-string '(3.0e+NaN [2.0e+NaN] -7.0e+NaN)) (condition-case e (logand 3.0e+NaN 1) (error (car e))))";
    let oracle = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let output = std::process::Command::new(oracle).args(["-Q", "--batch", "--eval", &format!("(prin1 {source})")]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let actual = vm.eval_source(source).and_then(romacs_vm::Local::display).unwrap();
    assert_eq!(actual, String::from_utf8(output.stdout).unwrap());
}
