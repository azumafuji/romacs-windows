use romacs_vm::Vm;
include!("support/eval.rs");

#[test]
fn provide_subfeatures_are_stored_and_queried() {
    let mut vm = Vm::new();
    let source = "(progn (provide 'ps '(display syntax-table field)) (list (get 'ps 'subfeatures) (featurep 'ps) (featurep 'ps 'display) (featurep 'ps 'absent)))";
    assert_eq!(eval_display(&mut vm, source).as_deref(), Ok("((display syntax-table field) t t nil)"), "PROVIDE_SUBFEATURES");
}
