//! A macro's function cell is one object, the `(macro . EXPANDER)` cons its
//! definer stored, as GNU's is (data.c `symbol-function`): read twice it is
//! `eq`, `fset` keeps the cons it is given, and reading it conses nothing.
use romacs_vm::Vm;

fn session() -> Vm {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm
}

/// Pinned GNU, `emacs -Q --batch`, gives `(t t t t macro t)`.
#[test]
fn a_macros_cell_is_the_cons_it_was_defined_with() {
    let mut vm = session();
    let source = r"(let ((c (cons 'macro (lambda (x) x))))
      (fset 'mfc-given c)
      (defalias 'mfc-aliased c)
      (defmacro mfc-native (x) x)
      (garbage-collect)
      (list (eq c (symbol-function 'mfc-given)) (eq c (symbol-function 'mfc-aliased))
            (eq (symbol-function 'mfc-given) (symbol-function 'mfc-given))
            (eq (symbol-function 'mfc-native) (symbol-function 'mfc-native))
            (car (symbol-function 'mfc-native))
            (eq (indirect-function 'mfc-native) (symbol-function 'mfc-native))))";
    assert_eq!(vm.eval_source(source).unwrap().display().unwrap(), "(t t t t macro t)");
}

/// Pinned GNU: no symbol's `symbol-function` differs from itself.
#[test]
fn every_symbols_cell_reads_eq_to_itself() {
    let mut vm = session();
    let source = "(let ((n 0) (macros 0))
      (mapatoms (lambda (s) (unless (eq (symbol-function s) (symbol-function s)) (setq n (1+ n)))
                            (when (eq (car-safe (symbol-function s)) 'macro) (setq macros (1+ macros)))))
      (list n (> macros 0)))";
    assert_eq!(vm.eval_source(source).unwrap().display().unwrap(), "(0 t)");
}

/// A thousand reads of a macro's cell leave the heap as they found it.
#[test]
fn reading_a_macros_cell_conses_nothing() {
    let mut vm = session();
    vm.set_collection_floor(usize::MAX / 4);
    vm.eval_source("(defmacro mfc-read (x) x)").unwrap();
    let f = vm.compile_source("(let ((i 0)) (while (< i 1000) (symbol-function 'mfc-read) (setq i (1+ i))) i)").unwrap();
    vm.execute(f).unwrap();
    let before = vm.heap_objects();
    assert_eq!(vm.execute(f).unwrap().as_integer().unwrap(), 1000);
    let made = vm.heap_objects() - before;
    assert!(made < 10, "{made} objects made by 1000 reads of a macro's cell");
}

/// A native macro's cons is a root of its slot: collections at every
/// allocation leave the cell `eq` to itself and headed by `macro`.
#[test]
fn a_native_macros_cell_survives_collections() {
    let mut vm = session();
    vm.set_collection_floor(1);
    vm.eval_source("(defmacro mfc-kept (x) x)").unwrap();
    vm.eval_source("(setq mfc-first (symbol-function 'mfc-kept))").unwrap();
    vm.eval_source("(let ((i 0) junk) (while (< i 2000) (setq junk (cons i (make-string 8 ?x)) i (1+ i))) (garbage-collect))").unwrap();
    let source = "(list (eq mfc-first (symbol-function 'mfc-kept)) (car (symbol-function 'mfc-kept)) (functionp (cdr (symbol-function 'mfc-kept))))";
    assert_eq!(vm.eval_source(source).unwrap().display().unwrap(), "(t macro t)");
}
