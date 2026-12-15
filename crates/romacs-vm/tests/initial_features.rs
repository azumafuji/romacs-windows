//! `fns.c:6827`: `features` starts as `(emacs)`, so a fresh VM already has
//! the editor's own feature, as `(use-package emacs ...)` requires.
use romacs_vm::Vm;
include!("support/eval.rs");

#[test]
fn a_fresh_vm_provides_emacs() {
    let mut vm = Vm::new();
    assert_eq!(vm.heap_objects(), 0);
    assert_eq!(vm.heap_stats().allocations, 0);
    let source = "(list features (featurep 'emacs) (require 'emacs nil t))";
    assert_eq!(eval_display(&mut vm, source).as_deref(), Ok("((emacs) t emacs)"));
}

#[test]
fn lazy_features_handles_featurep_provide_let_and_setq() {
    let mut vm = Vm::new();
    assert_eq!(eval_display(&mut vm, "(featurep 'emacs)").as_deref(), Ok("t"));
    assert_eq!(eval_display(&mut vm, "(featurep (make-symbol \"emacs\"))").as_deref(), Ok("nil"));
    assert_eq!(eval_display(&mut vm, "(featurep 'absent)").as_deref(), Ok("nil"));
    assert_eq!(eval_display(&mut vm, "(provide 'emacs)").as_deref(), Ok("emacs"));
    assert_eq!(eval_display(&mut vm, "(provide 'extra)").as_deref(), Ok("extra"));
    assert_eq!(eval_display(&mut vm, "features").as_deref(), Ok("(extra emacs)"));
    assert_eq!(eval_display(&mut vm, "(let ((features nil)) (featurep 'emacs))").as_deref(), Ok("nil"));
    assert_eq!(eval_display(&mut vm, "(featurep 'emacs)").as_deref(), Ok("t"));
    assert_eq!(eval_display(&mut vm, "(featurep (make-symbol \"emacs\"))").as_deref(), Ok("nil"));
    assert_eq!(eval_display(&mut vm, "(progn (setq features nil) (featurep 'emacs))").as_deref(), Ok("nil"));
}
