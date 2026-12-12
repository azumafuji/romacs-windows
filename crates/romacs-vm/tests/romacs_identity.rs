//! `romacs-user-id' and `romacs-file-private-p' on Unix, where the user is a
//! number: what files.el, vc-hooks.el and eshell compare a file's owner with,
//! by `equal'. Windows's side, SIDs and access rules, is asked natively by
//! the host probe of Task 007-C Group 2.
#![cfg(unix)]
use romacs_vm::Vm;
use std::os::unix::fs::PermissionsExt;

#[test]
fn identity_and_privacy_as_unix_has_them() {
    let dir = std::env::temp_dir().join(format!("romacs-identity-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, mode) in [("mine", 0o600), ("open", 0o644)] {
        std::fs::write(dir.join(name), "x").unwrap();
        std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(mode)).unwrap();
    }
    let d = dir.to_str().unwrap();
    let source = format!(
        r#"(list (equal (romacs-user-id) (user-uid))
                 (equal (nth 2 (file-attributes "{d}/mine")) (romacs-user-id))
                 (romacs-file-private-p "{d}/mine")
                 (romacs-file-private-p "{d}/open")
                 (condition-case nil (romacs-file-private-p "{d}/missing") (file-missing 'missing))
                 (equal nil (romacs-user-id)))"#
    );
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let shown = vm.eval_source(&source).and_then(|v| v.display()).unwrap();
    assert_eq!(shown, "(t t t nil missing nil)");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `file-ownership-preserved-p` as lisp/files.el defines it, its text taken
/// from the file and run: the owner compared by `equal` with `romacs-user-id`.
#[test]
fn ownership_is_judged_as_files_el_has_it() {
    let dir = std::env::temp_dir().join(format!("romacs-ownership-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("mine"), "x").unwrap();
    let files_el = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../lisp/files.el")).unwrap();
    let start = files_el.find("\n(defun file-ownership-preserved-p ").unwrap() + 1;
    let end = start + files_el[start..].find("\n(").unwrap();
    let d = dir.to_str().unwrap();
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.eval_source(
        "(dolist (accessor '((file-attribute-user-id . 2) (file-attribute-group-id . 3) (file-attribute-modes . 8)))
           (unless (fboundp (car accessor))
             (fset (car accessor) `(lambda (attributes) (nth ,(cdr accessor) attributes)))))",
    )
    .unwrap();
    vm.eval_source(&files_el[start..end]).unwrap();
    let source = format!(
        r#"(list (file-ownership-preserved-p "{d}/mine")
                 (file-ownership-preserved-p "{d}/mine" t)
                 (file-ownership-preserved-p "{d}/missing")
                 (eq (file-ownership-preserved-p "/") (= (user-uid) 0)))"#
    );
    let shown = vm.eval_source(&source).and_then(|v| v.display()).unwrap();
    assert_eq!(shown, "(t t t t)");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The native `romacs-find-buffer-visiting` finds a visit by its file's
/// number only while files.el's `buffer-file-numbers-unique` allows it, as
/// GNU's Lisp does; void, t on Unix.
#[test]
fn a_visit_is_found_by_number_only_where_numbers_are_unique() {
    let dir = std::env::temp_dir().join(format!("romacs-numbers-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("one"), "x").unwrap();
    std::fs::hard_link(dir.join("one"), dir.join("two")).unwrap();
    let (one, two) = (dir.join("one"), dir.join("two"));
    let (one, two) = (one.to_str().unwrap(), two.to_str().unwrap());
    let mut vm = Vm::new();
    let source = format!(
        r#"(progn
             (set-buffer (get-buffer-create "numbers"))
             (insert-file-contents "{one}" t)
             (list (eq (romacs-find-buffer-visiting "{two}") (current-buffer))
                   (progn (defvar buffer-file-numbers-unique t)
                          (setq buffer-file-numbers-unique nil)
                          (romacs-find-buffer-visiting "{two}"))
                   (progn (setq buffer-file-numbers-unique t)
                          (eq (romacs-find-buffer-visiting "{two}") (current-buffer)))))"#
    );
    let shown = vm.eval_source(&source).and_then(|v| v.display()).unwrap();
    assert_eq!(shown, "(t nil t)");
    std::fs::remove_dir_all(&dir).unwrap();
}
