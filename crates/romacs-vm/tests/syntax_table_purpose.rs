//! `syntax-table-p` asks for the purpose `syntax-table` the VM started
//! with, as GNU's `Qsyntax_table` (syntax.c:984), whatever the name is
//! interned as later.
use romacs_vm::Vm;

/// Pinned GNU, `emacs -Q --batch`: a char table whose purpose is a
/// re-interned `syntax-table` is no syntax table; the standard one and a
/// table made with the original symbol still are.
const AFTER_UNINTERN: &str = r#"(let ((original 'syntax-table))
  (unintern "syntax-table" obarray)
  (list (syntax-table-p (make-char-table (intern "syntax-table") nil))
        (syntax-table-p (standard-syntax-table))
        (syntax-table-p (make-char-table original nil))))"#;

#[test]
fn a_reinterned_purpose_makes_no_syntax_table_before_any_search() {
    let mut vm = Vm::new();
    assert_eq!(vm.eval_source(AFTER_UNINTERN).unwrap().display().unwrap(), "(nil t t)");
}

#[test]
fn a_reinterned_purpose_makes_no_syntax_table_after_searches() {
    let mut vm = Vm::new();
    vm.eval_source(r#"(list (string-match "a" "ba") (syntax-table-p (standard-syntax-table)))"#).unwrap();
    assert_eq!(vm.eval_source(AFTER_UNINTERN).unwrap().display().unwrap(), "(nil t t)");
}
