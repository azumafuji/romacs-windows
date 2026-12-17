use romacs_vm::Vm;
include!("support/eval_signal.rs");
fn eval(vm: &mut Vm, source: &str) -> String {
    eval_signal(vm, source, "ERROR")
}
#[test]
fn file_identity_native_aliases_and_replacement() {
    let root = std::env::temp_dir().join(format!("romacs-identity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("original");
    let hard = root.join("hard");
    let sym = root.join("sym");
    std::fs::write(&file, "disk").unwrap();
    std::fs::hard_link(&file, &hard).unwrap();
    std::os::unix::fs::symlink(&file, &sym).unwrap();
    let quote = |p: &std::path::Path| serde_json::to_string(p.to_str().unwrap()).unwrap();
    let mut vm = Vm::new();
    vm.set_gc_moving(true);
    vm.set_collection_floor(1_000_000);
    eval(&mut vm, "(let ((i 0)) (while (< i 2000) (copy-sequence \"garbage\") (setq i (1+ i))))");
    assert_eq!(eval(&mut vm, &format!("(progn (setq identity-buffer (get-buffer-create (generate-new-buffer-name \"identity\"))) (set-buffer identity-buffer) (insert-file-contents {} t) (goto-char 1) (insert \"live\") t)", quote(&file))), "t");
    assert_eq!(eval(&mut vm, &format!("(eq (get-file-buffer {}) identity-buffer)", quote(&root.join("./original")))), "t", "IDENTITY_NATIVE_EXPANDED_PATH");
    let before = vm.eval_source("identity-buffer").unwrap();
    let bits = format!("{before:?}");
    let rooted = before.root();
    vm.collect_garbage();
    assert_ne!(format!("{:?}", rooted.get(&vm).unwrap()), bits, "IDENTITY_BUFFER_ACTUALLY_MOVED");
    for alias in [&hard, &sym] {
        assert_eq!(eval(&mut vm, &format!("(get-file-buffer {})", quote(alias))), "nil", "IDENTITY_GNU_GET_FILE_BUFFER_IS_PATH_ONLY");
        assert_eq!(eval(&mut vm, &format!("(eq (romacs-find-buffer-visiting {}) identity-buffer)", quote(alias))), "t", "IDENTITY_NATIVE_INODE_ALIAS: {}", alias.display());
    }
    // An atomic replacement must not bind the surviving old hardlink to the
    // buffer now visiting a different inode at its original name.
    let replacement = root.join("replacement");
    std::fs::write(&replacement, "new").unwrap();
    std::fs::rename(&replacement, &file).unwrap();
    assert_eq!(eval(&mut vm, &format!("(romacs-find-buffer-visiting {})", quote(&hard))), "nil", "IDENTITY_REPLACED_VISITED_INODE");
    let new_alias = root.join("new-hard");
    std::fs::hard_link(&file, &new_alias).unwrap();
    assert_eq!(eval(&mut vm, &format!("(romacs-find-buffer-visiting {})", quote(&new_alias))), "nil", "IDENTITY_NEW_INODE_IS_NOT_OLD_VISIT");
    assert_eq!(eval(&mut vm, &format!("(eq (get-file-buffer {}) identity-buffer)", quote(&file))), "t", "IDENTITY_EXACT_NAME_SURVIVES_REPLACEMENT");
    assert_eq!(eval(&mut vm, &format!("(eq (romacs-find-buffer-visiting {}) identity-buffer)", quote(&sym))), "t", "IDENTITY_TRUENAME_SURVIVES_REPLACEMENT");
    std::fs::remove_file(&file).unwrap();
    assert_eq!(eval(&mut vm, &format!("(romacs-find-buffer-visiting {})", quote(&hard))), "nil", "IDENTITY_REMOVED_VISITED_NAME");
    assert_eq!(eval(&mut vm, "(progn (setq buffer-file-name nil) (romacs-find-buffer-visiting \"nonexistent\"))"), "nil", "IDENTITY_CLEARED_VISIT");
    assert_eq!(eval(&mut vm, &format!("(with-temp-buffer (insert-file-contents {} t) (eq (get-file-buffer {}) (current-buffer)))", quote(&hard), quote(&hard))), "t", "IDENTITY_CURRENT_ANONYMOUS_BUFFER");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn visits_follow_shared_mutation_order_and_reused_nodes() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    vm.set_gc_moving(true);
    assert_eq!(eval(&mut vm, r#"
        (progn
          (defvar buffer-file-number nil)
          (make-variable-buffer-local 'buffer-file-number)
          (setq va (get-buffer-create "visit-A") vb (get-buffer-create "visit-B")
                shared-name (copy-sequence "/v1") shared-number (list 1 2))
          (dolist (b (list va vb))
            (with-current-buffer b
              (setq buffer-file-name shared-name buffer-file-truename shared-name
                    buffer-file-number shared-number)))
          (defun visit-matches (b name number)
            (and (eq b (get-file-buffer name))
                 (eq b (get-truename-buffer name))
                 (eq b (find-buffer 'buffer-file-number number))))
          (visit-matches va "/v1" '(1 2)))"#), "t");
    vm.collect_garbage();
    assert_eq!(eval(&mut vm, r#"(progn (aset shared-name 2 ?2)
        (and (not (get-file-buffer "/v1")) (not (get-truename-buffer "/v1"))
             (visit-matches va "/v2" '(1 2))))"#), "t");
    vm.collect_garbage();
    for check in [
        r#"(progn (setcar (cdr shared-number) 3)
                  (and (not (find-buffer 'buffer-file-number '(1 2))) (visit-matches va "/v2" '(1 3))))"#,
        r#"(progn (bury-buffer-internal va) (visit-matches vb "/v2" '(1 3)))"#,
        r#"(progn (romacs--lead-buffer-list (list va)) (visit-matches va "/v2" '(1 3)))"#,
        r#"(with-current-buffer va
             (rename-buffer "visit-renamed")
             (and (let ((buffer-file-name "/v3") (buffer-file-truename "/v3")
                        (buffer-file-number '(3 4)))
                    (and (visit-matches va "/v3" '(3 4)) (visit-matches vb "/v2" '(1 3))))
                  (visit-matches va "/v2" '(1 3))))"#,
        r#"(progn (kill-buffer va) (get-buffer-create "visit-reused") (visit-matches vb "/v2" '(1 3)))"#,
        r#"(progn (with-current-buffer vb (kill-all-local-variables 'reset))
                  (visit-matches nil "/v2" '(1 3)))"#,
    ] {
        assert_eq!(eval(&mut vm, check), "t", "{check}");
    }
}

#[test]
fn file_number_lookup_keeps_the_general_lisp_contract() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    assert_eq!(eval(&mut vm, r#"
        (progn
          (defvar buffer-file-number '(7 9))
          (make-variable-buffer-local 'buffer-file-number)
          (setq first (current-buffer) last-visit (get-buffer-create "last-visit"))
          (with-current-buffer last-visit (setq buffer-file-number (list 7 9)))
          (list (eq first (find-buffer 'buffer-file-number '(7 9)))
                (progn (set-default 'buffer-file-number nil)
                       (eq last-visit (find-buffer 'buffer-file-number '(7 9))))
                (with-current-buffer last-visit
                  (setcdr buffer-file-number '(8))
                  (eq last-visit (find-buffer 'buffer-file-number '(7 8))))
                (with-current-buffer last-visit
                  (setq buffer-file-number '(7 (9 . 1)))
                  (eq last-visit (find-buffer 'buffer-file-number '(7 (9 . 1)))))
                (with-current-buffer first
                  (make-local-variable 'buffer-file-number)
                  (makunbound 'buffer-file-number)
                  (condition-case err (find-buffer 'buffer-file-number '(7 8))
                    (void-variable (car err))))))"#), "(t t t t void-variable)");
}
