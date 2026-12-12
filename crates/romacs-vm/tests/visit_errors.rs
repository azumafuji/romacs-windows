//! A visit whose file cannot be opened is visited, then signals the error its
//! open had (fileio.c's `notfound`): the condition and words that
//! `insert-file-contents` without VISIT signals at once. The error is kept as
//! C's number and words, so it cannot change on the way.
#![cfg(unix)]
use romacs_vm::Vm;
use std::os::unix::fs::PermissionsExt;

fn eval(vm: &mut Vm, source: &str) -> String {
    vm.eval_source(source).and_then(|v| v.display()).unwrap()
}

/// The error without VISIT, whether it equals the one with VISIT, whether
/// the visit was made, as one list.
fn both_ways(vm: &mut Vm, file: &str) -> String {
    eval(vm, &format!(
        r#"(let ((once (with-temp-buffer (condition-case err (insert-file-contents "{file}") (file-error err))))
                 (visit (with-temp-buffer
                          (list (condition-case err (insert-file-contents "{file}" t) (file-error err))
                                (and buffer-file-name t)))))
             (list (car once) (nth 1 once) (nth 2 once) (equal once (car visit)) (car (cdr visit))))"#
    ))
}

#[test]
fn a_visit_signals_the_error_its_open_had() {
    let dir = std::env::temp_dir().join(format!("romacs-visit-errors-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let locked = dir.join("locked");
    std::fs::write(&locked, "x").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let missing = both_ways(&mut vm, dir.join("missing").to_str().unwrap());
    assert_eq!(missing, r#"(file-missing "Opening input file" "No such file or directory" t t)"#);
    // Root reads any file, so the refusal is asked only of another user.
    if eval(&mut vm, "(user-uid)") != "0" {
        let denied = both_ways(&mut vm, locked.to_str().unwrap());
        assert_eq!(denied, r#"(permission-denied "Opening input file" "Permission denied" t t)"#);
    }
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `file-system-info` of a name that does not exist is nil, as GNU's; of one
/// that does, its three numbers.
#[test]
fn file_system_info_is_nil_for_a_missing_name() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let missing = std::env::temp_dir().join(format!("romacs-no-such-{}", std::process::id())).join("x");
    let shown = eval(&mut vm, &format!(r#"(list (file-system-info "{}") (length (file-system-info "/")))"#, missing.to_str().unwrap()));
    assert_eq!(shown, "(nil 3)");
}
