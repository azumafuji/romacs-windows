//! After loadup the editor names itself both ways: `emacs` (`fns.c:6827`)
//! and `romacs` (`romacs-loadup-bootstrap.el`), so an init's
//! `(use-package emacs ...)` and `(use-package romacs ...)` run their
//! `:config` instead of warning "Cannot load".
#[path = "support/evaluator.rs"]
mod evaluator;
use evaluator::on_evaluator;
use romacs_vm_gui::startup;
use romacs_vm::Vm;
#[path = "support/home.rs"]
mod home;

const FORM: &str = r"(progn (defvar initial-features-ran nil)
(let (warned)
  (advice-add 'display-warning :before (lambda (&rest args) (push args warned)) '((name . if-test)))
  (unwind-protect
      (progn
        (require 'use-package)
        (eval '(use-package emacs :demand t :config (push 'emacs initial-features-ran)) t)
        (eval '(use-package romacs :demand t :config (push 'romacs initial-features-ran)) t))
    (advice-remove 'display-warning 'if-test))
  (list (featurep 'emacs) (featurep 'romacs) (reverse initial-features-ran) warned)))";

#[test]
fn loadup_provides_emacs_and_romacs_for_use_package() {
    let result = on_evaluator(|| {
        let mut vm = Vm::new();
        vm.set_frame_geometry(1200, 800, 20, 10).unwrap();
        home::private_home(&mut vm, "initial-features");
        let started = startup::initialize_loadup(&mut vm, startup::Launch::Loadup, None).unwrap();
        vm.eval_source("(setq inhibit-startup-screen t)").unwrap();
        startup::finish_loadup(&mut vm, &started).unwrap();
        vm.eval_source(FORM).unwrap().display().unwrap()
    });
    assert_eq!(result, "(t t (emacs romacs) nil)");
}
