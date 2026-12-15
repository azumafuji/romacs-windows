use crate::{Result, Value, Vm};

fn load_eager(vm: &mut Vm, filename: &str, source: &str) -> Result<Value> {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join(filename);
    std::fs::write(&path, source).unwrap();
    vm.eval_source_raw("(defun internal-macroexpand-for-load (form &rest ignored) form)")?;
    let result = vm.load_file_raw(&path);
    directory.close().unwrap();
    result
}

/// A special form is its interned symbol: an uninterned `quote` a macro
/// makes heads a call of that symbol, in a body and at top level, as
/// GNU's `eval_sub` finds no special form in it.
#[test]
fn an_uninterned_special_form_name_compiles_as_a_call() {
    let mut vm = Vm::new();
    let loaded = load_eager(
        &mut vm,
        "uninterned.el",
        ";;; -*- lexical-binding: t -*-\n\
        (defmacro node-q () (list (make-symbol \"quote\") 7))\n\
        (defalias 'node-f (function (lambda () (node-q))))\n\
        (setq node-loaded t)\n\
        (node-q)\n",
    );
    let error = loaded.expect_err("the top-level call signals");
    assert!(error.contains("void-function"), "{error}");
    let called = vm.eval_source_raw("(condition-case e (node-f) (void-function (list (car e) (symbol-name (car (cdr e))) (intern-soft (car (cdr e))))))").unwrap();
    assert_eq!(vm.display(called).unwrap(), "(void-function \"quote\" nil)");
}

/// The datum lowerings of `and`, `or`, `cond`, `prog1`, `prog2`,
/// `defvar` and `defconst` give what GNU's special forms give, in a
/// body and at top level of an eagerly expanded load.
#[test]
fn datum_lowerings_match_the_special_forms() {
    let mut vm = Vm::new();
    let loaded = load_eager(
        &mut vm,
        "lowerings.el",
        ";;; -*- lexical-binding: t -*-\n\
        (setq node-bound 'kept)\n\
        (defvar node-bound (setq node-ran t))\n\
        (defvar node-self (list 'self (boundp 'node-self)))\n\
        (defconst node-const (+ 1 2) \"Doc.\")\n\
        (defvar node-dyn)\n\
        (defun node-dyn-reader () node-dyn)\n\
        (defalias 'node-forms (function (lambda ()\n\
          (list (and) (and 1 nil 3) (and 1 2) (or) (or nil 2) (or nil nil)\n\
                (cond) (cond (nil 1) (2)) (cond nil (3)) (cond (t 1 2))\n\
                (prog2 1 2 3) (let ((x 1)) (prog1 x (setq x 2))) (let ((x 1)) (or x (setq x 2)))\n\
                (let ((node-dyn 'dynamic)) (node-dyn-reader))))))\n\
        (setq node-top (list (or nil 4) (cond ((and 1 nil) 5) (t 6)) (prog1 7 8)))\n",
    );
    loaded.unwrap();
    let shown = |vm: &mut Vm, source: &str| {
        let value = vm.eval_source_raw(source).unwrap();
        vm.display(value).unwrap()
    };
    assert_eq!(
        shown(&mut vm, "(node-forms)"),
        "(t nil 2 nil 2 nil nil 2 3 2 2 1 1 dynamic)"
    );
    assert_eq!(shown(&mut vm, "node-top"), "(4 6 7)");
    assert_eq!(
        shown(
            &mut vm,
            "(list node-bound (boundp 'node-ran) node-self node-const (get 'node-const 'variable-documentation))"
        ),
        "(kept nil (self nil) 3 \"Doc.\")"
    );
}

/// Dispatch follows the function cell even when the symbol has the
/// spelling of a different special form (pinned GNU, eval.c `eval_sub`).
#[test]
fn uninterned_head_follows_its_alias_then_its_redefinition() -> Result<()> {
    let mut vm = Vm::new();
    vm.set_collection_floor(1);
    let value = vm.eval_source_raw(
        r#"
        (let ((head (make-symbol "if")))
          (fset head 'progn)
          (list (eval (list head t 11 22) t)
                (progn (fset head 'list)
                       (eval (list head '(+ 1 2) '(cons 3 4)) t))))"#,
    )?;
    assert_eq!(vm.display(value)?, "(22 (3 (3 . 4)))");
    Ok(())
}

#[test]
fn repeat_map_records_quoted_commands_even_when_the_map_is_bound() -> Result<()> {
    let mut vm = Vm::new();
    vm.set_collection_floor(1);
    let value = vm.eval_source_raw(
        r#"
        (setq node-repeat 'kept)
        (defvar-keymap node-repeat :repeat t
          "a" 'node-forward "b" #'node-backward "c" (error "already bound"))
        (list node-repeat (get 'node-forward 'repeat-map) (get 'node-backward 'repeat-map))"#,
    )?;
    assert_eq!(vm.display(value)?, "(kept node-repeat node-repeat)");
    Ok(())
}

/// GNU keeps the outer lexical pair visible through both dynamic bindings
/// when the variable becomes special after the closure was made.
#[test]
fn reads_and_writes_follow_the_same_shadow_chain() -> Result<()> {
    let mut vm = Vm::new();
    vm.set_collection_floor(1);
    vm.eval_source_raw(
        "(setq node-probe
           (eval '(let ((node-shadow 7))
                    (lambda ()
                      (list (let ((node-shadow 9))
                              (let ((node-shadow 13))
                                (setq node-shadow (1+ node-shadow))
                                (list node-shadow (symbol-value 'node-shadow))))
                            node-shadow (symbol-value 'node-shadow)))) t))",
    )?;
    vm.eval_source_raw("(defvar node-shadow 41)")?;
    vm.collect_compacting();
    let value = vm.eval_source_raw("(list (funcall node-probe) (funcall node-probe))")?;
    assert_eq!(vm.display(value)?, "(((8 13) 8 41) ((9 13) 9 41))");
    Ok(())
}

#[test]
fn nested_cleanups_run_before_restoring_point_and_restriction() -> Result<()> {
    let mut vm = Vm::new();
    vm.set_collection_floor(1);
    let value = vm.eval_source_raw(
        r#"(with-temp-buffer
             (insert "abcd")
             (goto-char 2)
             (let ((seen nil))
               (list (catch 'stop
                       (save-excursion
                         (save-restriction
                           (narrow-to-region 3 4)
                           (goto-char 4)
                           (unwind-protect (throw 'stop 42)
                             (setq seen (list (point-min) (point) (point-max)))))))
                     seen (point-min) (point) (point-max))))"#,
    )?;
    assert_eq!(vm.display(value)?, "(42 (3 4 4) 1 2 5)");
    Ok(())
}

#[test]
fn handler_arms_distinguish_cleanup_errors_from_success() -> Result<()> {
    let mut vm = Vm::new();
    let value = vm.eval_source_raw(
        r#"(list (condition-case e
                     (catch 'stop (unwind-protect (throw 'stop :ignored) (error "interrupt")))
                   (error (car e)) (:success e))
                 (condition-case x 7 (error nil) nil (:success (1+ x))))"#,
    )?;
    assert_eq!(vm.display(value)?, "(error 8)");
    Ok(())
}
