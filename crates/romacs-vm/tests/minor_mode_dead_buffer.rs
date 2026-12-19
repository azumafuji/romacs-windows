use romacs_vm::Vm;
use std::path::PathBuf;
#[path = "support/lisp_path.rs"]
mod lisp_path;
use lisp_path::{library, load_path};
include!("support/eval.rs");

#[test]
fn minor_mode_docstring_search_can_save_dead_buffer_match_data() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut vm = Vm::new();
    vm.set_load_path(&load_path(&root)).unwrap();
    vm.install_lisp_prelude().unwrap();
    for name in ["debug-early", "byte-run", "backquote", "subr", "keymap", "pcase", "gv", "inline", "custom"] {
        vm.load_file(&library(&root, &format!("{name}.el"))).unwrap_or_else(|e| panic!("MINOR_MODE_SETUP {name}: {e}"));
    }
    vm.eval_source("(with-temp-buffer (insert \"x\\n\\n\") (ensure-empty-lines))").unwrap();
    let marker = eval_display(&mut vm, "(let ((m (car (match-data)))) (list (eq (type-of m) 'marker) (marker-position m) (marker-buffer m)))");
    assert_eq!(marker.as_deref(), Ok("(t nil nil)"), "MINOR_MODE_DETACHED_MATCH_DATA");
    let saved = eval_display(&mut vm, "(save-match-data 17)");
    assert_eq!(saved.as_deref(), Ok("17"), "MINOR_MODE_SAVE_MATCH_DATA");
    let bindings = vm.load_file(&library(&root, "bindings.el"));
    assert!(bindings.is_ok(), "BINDINGS_COMPLETE: {bindings:?}");
    let files = vm.load_file(&library(&root, "files.el"));
    assert!(files.is_ok(), "FILES_MINOR_MODE_LIFETIME: {files:?}");
    assert_eq!(eval_display(&mut vm, "(list (featurep 'files) (fboundp 'lock-file-mode))").as_deref(), Ok("(t t)"));
}
