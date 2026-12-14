use romacs_vm::Vm;
include!("support/eval.rs");
#[test]
fn truncate_lines_is_buffer_local_when_set() {
    let mut vm = Vm::new();
    let result=eval_display(&mut vm, "(set-buffer (get-buffer-create \"s124-truncate-a\")) (setq truncate-lines t) (set-buffer (get-buffer-create \"s124-truncate-b\")) (list truncate-lines (progn (set-buffer (get-buffer-create \"s124-truncate-a\")) truncate-lines))");
    assert_eq!(result,Ok("(nil t)".into()));
}
