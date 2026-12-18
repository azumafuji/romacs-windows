use romacs_vm::Vm;
#[path = "support/lisp_path.rs"]
mod lisp_path;
use lisp_path::{library, load_path};

#[test]
fn current_time_unblocks_pristine_gnu_version() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut vm = Vm::new();
    vm.record_load_steps(true);
    vm.install_lisp_prelude().unwrap();
    vm.set_load_path(&load_path(&root))
        .unwrap();
    for name in [
        "debug-early.el",
        "byte-run.el",
        "backquote.el",
        "subr.el",
        "keymap.el",
    ] {
        vm.load_file(&library(&root, name)).unwrap();
    }
    let path = library(&root, "version.el");
    let result = vm.load_file(&path).map(drop);
    assert!(result.is_ok(), "CURRENT_TIME_VERSION_COMPLETES: {result:?}");
    let canonical = path.canonicalize().unwrap().to_string_lossy().into_owned();
    let report = vm.load_report();
    let completed = report["steps"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["file"] == canonical && s["status"] == "ok")
        .count();
    // Every one of version.el's 21 top-level forms completes.
    assert_eq!(completed, 21, "CURRENT_TIME_VERSION_COMPLETION_PIN_MOVED");
    assert_eq!(
        vm.eval_source("(consp emacs-build-time)")
            .unwrap()
            .display()
            .unwrap(),
        "t",
        "CURRENT_TIME_BUILD_TIME_RECORDED"
    );
}
