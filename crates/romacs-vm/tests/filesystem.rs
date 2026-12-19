use romacs_vm::Vm;
include!("support/eval_ok.rs");
use self::eval as printed;

#[test]
fn filesystem_usage_and_named_attribute_ids_follow_native_contracts() {
    let root = std::env::temp_dir().join(format!("romacs-filesystem-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("owned");
    std::fs::write(&file, "native").unwrap();
    let mut vm = Vm::new();
    vm.eval_source(&format!("(setq fixture {})", serde_json::to_string(&file).unwrap())).unwrap();
    assert_eq!(printed(&mut vm, "(let ((a (file-attributes fixture 'string)) (b (file-attributes fixture 'integer))) (list (stringp (nth 2 a)) (stringp (nth 3 a)) (integerp (nth 2 b)) (integerp (nth 3 b)) (equal (nth 2 a) (nth 2 (file-attributes fixture t)))))"), "(t t t t t)", "FILE_ATTRIBUTE_ID_FORMAT");
    for (index, option) in [(2, "-un"), (3, "-gn")] {
        let output = std::process::Command::new("id").arg(option).output().unwrap();
        assert!(output.status.success());
        let expected = std::str::from_utf8(&output.stdout).unwrap().trim();
        assert_eq!(printed(&mut vm, &format!("(equal (nth {index} (file-attributes fixture 'string)) {})", serde_json::to_string(expected).unwrap())), "t", "FILE_ATTRIBUTE_SYSTEM_ID_NAME");
    }
    assert_eq!(printed(&mut vm, "(let ((info (file-system-info fixture))) (list (= (length info) 3) (integerp (nth 0 info)) (> (nth 0 info) 0) (>= (nth 1 info) (nth 2 info))))"), "(t t t t)", "FILESYSTEM_BYTE_COUNTS");
    assert_eq!(printed(&mut vm, "(file-system-info (concat fixture \"/missing\"))"), "nil", "FILESYSTEM_MISSING_RETURNS_NIL");
    vm.eval_source("(defun fs-handler (&rest args) args) (put 'fs-handler 'operations '(file-system-info))").unwrap();
    assert_eq!(printed(&mut vm, "(let ((file-name-handler-alist '((\"remote\" . fs-handler)))) (file-system-info \"/remote\"))"), "(file-system-info \"/remote\")", "FILESYSTEM_HANDLER");
    vm.eval_source("(defun fs-handler (&rest args) 42)").unwrap();
    assert_eq!(printed(&mut vm, "(let ((file-name-handler-alist '((\"remote\" . fs-handler)))) (condition-case e (file-system-info \"/remote\") (error 'refused)))"), "refused", "FILESYSTEM_BAD_HANDLER_REFUSED");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn symlink_attributes_preserve_non_utf8_target_bytes() {
    use std::ffi::OsStr;
    use std::os::unix::{ffi::OsStrExt, fs::symlink};

    let dir = tempfile::tempdir().unwrap();
    let mut vm = Vm::new();
    for (name, target, expected) in [
        ("raw", b"a\xffz".as_slice(), "(t 3 t 4194303)"),
        ("utf8", "aλz".as_bytes(), "(t 3 t 955)"),
        ("ascii", b"abc".as_slice(), "(t 3 nil 98)"),
    ] {
        let path = dir.path().join(name);
        symlink(OsStr::from_bytes(target), &path).unwrap();
        let file = serde_json::to_string(&path).unwrap();
        let form = format!(
            "(let* ((file-name-handler-alist nil) (name {file})
                    (link (file-symlink-p name)) (attr (car (file-attributes name))))
               (list (equal link attr) (length attr) (multibyte-string-p attr) (aref attr 1)))"
        );
        assert_eq!(printed(&mut vm, &form), expected, "{name}");
    }
}

#[test]
fn file_attribute_names_are_private_to_the_requested_path() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let mut vm = Vm::new();
    vm.install_lisp_prelude()?;
    vm.eval_source(&format!("(setq fixture {})", serde_json::to_string(dir.path())?))?;
    assert_eq!(printed(&mut vm, r#"(progn (file-attributes fixture 'string)
                                          (intern-soft "romacs--file-attribute-names"))"#), "nil");
    vm.eval_source("(defvar romacs--file-attribute-names nil)
                    (setq users (make-hash-table :test 'eq) groups (make-hash-table :test 'eq)
                          ids (file-attributes fixture 'integer)
                          original (file-attributes fixture 'string))")?;
    let populated = "(let* ((romacs--file-attribute-names (cons fixture (cons users groups)))
                            (attrs (file-attributes fixture 'string)))
                       (list (equal (gethash (nth 2 ids) users) (nth 2 attrs))
                             (equal (gethash (nth 3 ids) groups) (nth 3 attrs))
                             (eq (gethash (nth 2 ids) users) (nth 2 attrs))
                             (eq (gethash (nth 3 ids) groups) (nth 3 attrs))))";
    assert_eq!(printed(&mut vm, populated), "(t t nil nil)");
    let reused = r#"(let ((romacs--file-attribute-names (cons fixture (cons users groups))))
                      (puthash (nth 2 ids) "uλ" users)
                      (puthash (nth 3 ids) "group" groups)
                      (let ((attrs (file-attributes fixture 'string)))
                        (list (nth 2 attrs) (nth 3 attrs)
                              (eq (nth 2 attrs) (gethash (nth 2 ids) users))
                              (eq (nth 3 attrs) (gethash (nth 3 ids) groups))
                              (equal (file-attributes (copy-sequence fixture) 'string) original)
                              (equal (file-attributes fixture t) original)
                              (equal (file-attributes fixture 'integer) ids))))"#;
    assert_eq!(printed(&mut vm, reused), r#"("uλ" "group" nil nil t t t)"#);
    assert_eq!(printed(&mut vm, "(equal (file-attributes fixture 'string) original)"), "t");
    Ok(())
}

#[test]
fn malformed_file_attribute_name_tables_fall_back_to_host_names() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let mut vm = Vm::new();
    vm.install_lisp_prelude()?;
    vm.eval_source(&format!("(setq fixture {})", serde_json::to_string(dir.path())?))?;
    vm.eval_source(r#"(defvar romacs--file-attribute-names nil)
                      (setq users (make-hash-table :test 'eq) groups (make-hash-table :test 'eq)
                            ids (file-attributes fixture 'integer)
                            original (file-attributes fixture 'string))
                      (puthash (nth 2 ids) "wrong" users)"#)?;
    for tables in ["nil", "(cons users users)", "(cons users 1)", "(cons users (make-hash-table :test 'equal))"] {
        let form = format!("(let ((romacs--file-attribute-names (cons fixture {tables})))
                              (equal (file-attributes fixture 'string) original))");
        assert_eq!(printed(&mut vm, &form), "t", "{tables}");
    }
    let invalid = "(let ((romacs--file-attribute-names (cons fixture (cons users groups))))
                     (puthash (nth 2 ids) (string 0) users)
                     (puthash (nth 3 ids) t groups)
                     (equal (file-attributes fixture 'string) original))";
    assert_eq!(printed(&mut vm, invalid), "t");
    Ok(())
}
