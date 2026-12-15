use romacs_vm::Vm;
include!("support/eval.rs");
#[path = "support/template.rs"]
mod template;
#[path = "support/own_test.rs"]
mod own_test;

fn assert_matches_gnu(vm: &mut Vm, source: &str) {
    let oracle = std::env::var("ROMACS_GNU_ORACLE").expect("pinned GNU oracle");
    let output = std::process::Command::new(oracle).args(["-Q", "--batch", "--eval", &format!("(prin1 {source})")]).output().unwrap();
    assert!(output.status.success(), "{source}: {}", String::from_utf8_lossy(&output.stderr));
    let expected = String::from_utf8(output.stdout).unwrap();
    assert_eq!(eval_display(vm, source).as_deref(), Ok(expected.as_str()), "{source}");
}

#[test]
fn locate_file_searches_paths_and_suffixes_without_loading() {
    let root = std::env::temp_dir().join(format!("romacs-locate-file-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["first", "second", "first/directory.el"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    for file in ["first/library.el", "first/library.elc", "second/library.elc", "first/plain"] {
        std::fs::write(root.join(file), "(error \"must not load\")").unwrap();
    }
    let mut vm = Vm::new();
    vm.eval_source(&format!("(setq default-directory {:?})", format!("{}/", root.join("first").display()))).unwrap();
    let cases = [
        ("(locate-file-internal \"library\" '(\"first\" \"second\") '(\".el\" \".elc\"))".to_owned(), None),
        ("(locate-file-internal \"plain\" nil)".to_owned(), Some(root.join("first/plain"))),
        ("(locate-file-internal \"library\" '(nil) '(\".elc\" \".el\"))".to_owned(), Some(root.join("first/library.elc"))),
        (format!("(locate-file-internal \"library\" '({:?} {:?}) '(\".el\" \".elc\"))", root.join("first").display().to_string(), root.join("second").display().to_string()), Some(root.join("first/library.el"))),
        ("(funcall 'locate-file-internal \"plain\" '(nil))".to_owned(), Some(root.join("first/plain"))),
        ("(locate-file-internal \"plain\" '(nil 1))".to_owned(), Some(root.join("first/plain"))),
        ("(locate-file-internal \"directory\" '(nil) '(\".el\"))".to_owned(), None),
        ("(locate-file-internal \"absent\" '(nil))".to_owned(), None),
        (format!("(locate-file-internal {:?} nil)", root.join("first/./plain").display().to_string()), Some(root.join("first/./plain"))),
    ];
    for (source, path) in cases {
        let expected = path.map_or_else(|| "nil".to_owned(), |p| format!("{:?}", p.display().to_string()));
        let actual = eval_display(&mut vm, &source);
        assert_eq!(actual, Ok(expected), "locate-file readable search: {source}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// A function PREDICATE is called on each candidate (lread.c openp): nil
/// rejects it, any other value accepts a file, and a directory needs
/// `dir-ok`. The results and the call order must match pinned GNU.
#[test]
fn locate_file_function_predicates_match_pinned_gnu() {
    let root = std::env::temp_dir().join(format!("romacs-locate-function-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["a", "b", "a/lib.el"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    for file in ["a/lib", "b/lib.el", "b/lib"] {
        std::fs::write(root.join(file), "").unwrap();
    }
    let path = format!("(list {:?} {:?})", root.join("a").display().to_string(), root.join("b").display().to_string());
    let calls = "(let (seen) (list (locate-file-internal \"lib\" PATH '(\".el\" \"\") (lambda (f) (push (file-name-nondirectory (directory-file-name (file-name-directory f))) seen) PRED)) (length seen)))";
    let mut cases = Vec::new();
    for predicate in ["t", "nil", "'dir-ok", "(if (string-match \"/b/lib\\\\'\" f) 'yes nil)"] {
        cases.push(template::fill(calls, &[("PATH", &path), ("PRED", predicate)]));
    }
    cases.push(format!("(locate-file-internal \"lib\" {path} nil #'file-exists-p)"));
    cases.push(format!("(condition-case e (locate-file-internal \"lib\" {path} nil -1) (error (car e)))"));
    let mut vm = Vm::new();
    for source in cases { assert_matches_gnu(&mut vm, &source); }
    let bare = vm.eval_source("(fboundp 'locate-file)").unwrap().display().unwrap();
    assert_eq!(bare, "nil", "locate-file must come from GNU's files.el, never from the substrate");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn locate_file_access_mode_predicates_match_pinned_gnu() {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!("romacs-locate-mode-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["bin", "bin/tool-dir", "other"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    for (file, mode) in [("bin/tool", 0o755), ("bin/data", 0o644), ("other/tool", 0o755), ("bin/secret", 0o000)] {
        std::fs::write(root.join(file), "").unwrap();
        std::fs::set_permissions(root.join(file), std::fs::Permissions::from_mode(mode)).unwrap();
    }
    let path = format!("(list {:?} {:?})", root.join("bin").display().to_string(), root.join("other").display().to_string());
    let mut cases = Vec::new();
    for name in ["tool", "data", "secret", "tool-dir", "absent"] {
        for predicate in ["nil", "t", "0", "1", "2", "4", "5", "4294967296"] {
            cases.push(format!("(locate-file-internal {name:?} {path} nil {predicate})"));
        }
    }
    cases.push(format!("(locate-file-internal \"tool\" {path} '(\".sh\" \"\") 1)"));
    let mut vm = Vm::new();
    for source in cases { assert_matches_gnu(&mut vm, &source); }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn locate_file_reaches_the_last_candidate_after_long_miss_runs() {
    if !own_test::alone(module_path!(), "locate_file_reaches_the_last_candidate_after_long_miss_runs") { return; }
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("empty")).unwrap();
    let target = dir.path().join("lib.el");
    std::fs::write(&target, "").unwrap();
    let mut vm = Vm::new();
    let source = format!(r#"(let ((root {:?}) (file-name-handler-alist nil))
        (list (locate-file-internal "lib" (append (make-list 65536 (concat root "/empty")) (list root)) '(".el"))
              (locate-file-internal "lib" (list root) (append (make-list 8192 ".miss") '(".el")))))"#, dir.path());
    assert_eq!(eval_display(&mut vm, &source), Ok(format!("({target:?} {target:?})")));
}

#[test]
fn locate_file_follows_mutated_tails_across_collection() {
    let mut vm = Vm::new();
    vm.set_gc_moving(true);
    let source = r#"(let ((roots (list "/a" "/b")) (suffixes (list ".one" ".two")) seen)
        (list (locate-file-internal "lib" roots suffixes
                (lambda (path)
                  (unless seen
                    (setcdr roots (list "/c"))
                    (setcdr suffixes (list ".new")))
                  (setq seen (cons path seen))
                  (garbage-collect)
                  (and (equal path "/c/lib.new") 'dir-ok)))
              seen))"#;
    assert_matches_gnu(&mut vm, source);
    assert!(vm.heap_stats().collections > 0);
}

#[test]
fn locate_file_checks_the_name_then_every_suffix_before_expansion_or_predicate() {
    let mut vm = Vm::new();
    for call in [
        r#"(locate-file-internal 42 '("/a") '(nil))"#,
        r#"(locate-file-internal "lib" 'ignored '(".ok" []))"#,
        r#"(locate-file-internal "lib" '("/a") '(".ok" 3) (lambda (_) (setq seen t) 'dir-ok))"#,
        r#"(let ((file-name-handler-alist '(("[" . bad))))
              (locate-file-internal "lib" '("/a") '(".ok" 3)))"#,
    ] {
        let source = format!("(let (seen) (list (condition-case err {call} (error err)) seen))");
        assert_matches_gnu(&mut vm, &source);
    }
}

#[test]
fn locate_file_stops_at_dotted_and_circular_ends() {
    let mut vm = Vm::new();
    let source = r#"(let ((roots (list "/a" "/b")) (suffixes (list ".x" ".y")) seen)
        (setcdr (cdr roots) roots)
        (setcdr (cdr suffixes) suffixes)
        (locate-file-internal "lib" roots suffixes (lambda (f) (setq seen (cons f seen)) nil))
        (locate-file-internal "lib" '("/c" . ignored) '(".z" . ignored) (lambda (f) (setq seen (cons f seen)) nil))
        seen)"#;
    assert_eq!(eval_display(&mut vm, source).as_deref(),
        Ok(r#"("/c/lib.z" "/b/lib.y" "/b/lib.x" "/a/lib.y" "/a/lib.x")"#));
}

#[test]
fn locate_file_uses_gnu_cycle_detection_after_a_noncyclic_prefix() {
    let mut vm = Vm::new();
    for (roots, suffixes) in [("walk", r#"'(".1")"#), (r#"'("/a")"#, "walk")] {
        let source = format!(r#"(let ((walk (list "/a" "/b" "/c")) (count 0))
            (setcdr (cdr (cdr walk)) (cdr walk))
            (locate-file-internal "lib" {roots} {suffixes}
              (lambda (_) (setq count (1+ count)) (and (> count 5000) 'dir-ok)))
            count)"#);
        assert_matches_gnu(&mut vm, &source);
    }
}

#[test]
fn locate_file_absolute_input_tries_one_complete_root_even_after_mutation() {
    let mut vm = Vm::new();
    vm.set_gc_moving(true);
    for (input, replacement) in [("/lib", "x"), ("xlib", "/"), ("/:/lib", "x")] {
        let source = format!(r#"(let ((name (copy-sequence "{input}")) seen)
            (locate-file-internal name '("/a" "/a" "/b") '(".1" ".2")
              (lambda (path)
                (aset name 0 ?{replacement})
                (setq seen (cons path seen))
                (garbage-collect)
                nil))
            seen)"#);
        assert_matches_gnu(&mut vm, &source);
    }
}

#[test]
fn locate_file_retries_a_still_relative_expansion_for_absolute_input() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing-file");
    let mut vm = Vm::new();
    for predicate in ["nil", "0", "1"] {
        let source = format!(r#"(let ((file-name-handler-alist '(("missing-file" . handler)))
                                      (default-directory "/default/") seen)
            (put 'handler 'operations '(expand-file-name))
            (defalias 'handler
              (lambda (_op _name root)
                (setq seen (cons root seen))
                (if (equal root "/b") {missing:?} "missing-file")))
            (list (locate-file-internal "/missing-file" '("/a" "/b" "/c") '(".miss" "") {predicate})
                  seen))"#);
        assert_matches_gnu(&mut vm, &source);
    }
}
