//! Overlay change-hook category, alias, endpoint and scaling regressions.
use romacs_vm::Vm;

include!("support/eval.rs");

/// Category, alias, zero-width endpoint, narrowing, multibyte, unibyte and
/// shrunk-buffer cases that must agree with pinned GNU's `report_overlay_modification`.
const GNU_CASES: &[(&str, &str)] = &[
    (
        "category_hooks_and_late_mutation",
        r#"(let (res)
             (let ((rec (lambda (tag) (lambda (_o after b e &optional len) (push (list tag after b e len) res)))))
               (with-temp-buffer
                 (insert "abcde")
                 (let ((ov (make-overlay 2 5)))
                   (overlay-put ov 'category 'ov-summary-cat)
                   (put 'ov-summary-cat 'modification-hooks (list (funcall rec 'cat-mod)))
                   (put 'ov-summary-cat 'insert-in-front-hooks (list (funcall rec 'cat-front)))
                   (put 'ov-summary-cat 'insert-behind-hooks (list (funcall rec 'cat-behind)))
                   (goto-char 2) (insert "X")
                   (goto-char 6) (insert "Y")
                   (goto-char 4) (insert "Z")
                   (delete-region 3 5))))
             (nreverse res))"#,
    ),
    (
        "direct_nil_shadows_category_hook",
        r#"(let (res)
             (let ((rec (lambda (tag) (lambda (_o after b e &optional len) (push (list tag after b e len) res)))))
               (with-temp-buffer
                 (insert "abcde")
                 (let ((ov (make-overlay 2 5)))
                   (put 'ov-shadow-cat 'modification-hooks (list (funcall rec 'cat-mod)))
                   (overlay-put ov 'category 'ov-shadow-cat)
                   (overlay-put ov 'modification-hooks nil)
                   (goto-char 3) (insert "Z"))))
             (nreverse res))"#,
    ),
    (
        "nil_category_resolves_nil_plist",
        r#"(let (res)
             (let ((rec (lambda (tag) (lambda (_o after b e &optional len) (push (list tag after b e len) res)))))
               (unwind-protect
                   (with-temp-buffer
                     (insert "abcde")
                     (let ((ov (make-overlay 2 5)))
                       (overlay-put ov 'category nil)
                       (put nil 'modification-hooks (list (funcall rec 'nil-cat-mod)))
                       (goto-char 3) (insert "Z")))
                 (put nil 'modification-hooks nil)))
             (nreverse res))"#,
    ),
    (
        "aliased_overlay_hooks",
        r#"(let (res)
             (let ((rec (lambda (tag) (lambda (_o after b e &optional len) (push (list tag after b e len) res)))))
               (with-temp-buffer
                 (insert "abcde")
                 (let ((char-property-alias-alist '((modification-hooks my-mod-alias)
                                                    (insert-in-front-hooks my-front-alias)
                                                    (insert-behind-hooks my-behind-alias)))
                       (ov (make-overlay 2 5)))
                   (overlay-put ov 'my-mod-alias (list (funcall rec 'alias-mod)))
                   (overlay-put ov 'my-front-alias (list (funcall rec 'alias-front)))
                   (overlay-put ov 'my-behind-alias (list (funcall rec 'alias-behind)))
                   (goto-char 2) (insert "A")
                   (goto-char 6) (insert "B")
                   (goto-char 4) (insert "C"))))
             (nreverse res))"#,
    ),
    (
        "zero_width_empty_buffer",
        r#"(let (res)
             (let ((rec (lambda (tag) (lambda (_o after b e &optional len) (push (list tag after b e len) res)))))
               (with-temp-buffer
                 (let ((ov (make-overlay 1 1)))
                   (overlay-put ov 'insert-in-front-hooks (list (funcall rec 'front)))
                   (overlay-put ov 'insert-behind-hooks (list (funcall rec 'behind)))
                   (overlay-put ov 'modification-hooks (list (funcall rec 'mod)))
                   (insert "X"))))
             (nreverse res))"#,
    ),
    (
        "zero_width_bob_interior_eob",
        r#"(let (res)
             (let ((rec (lambda (tag) (lambda (_o after b e &optional len) (push (list tag after b e len) res)))))
               (with-temp-buffer
                 (insert "abcde")
                 (dolist (spec '((1 bob) (3 mid) (6 eob)))
                   (let ((ov (make-overlay (car spec) (car spec))))
                     (overlay-put ov 'insert-in-front-hooks (list (funcall rec (intern (format "%s-front" (car (cdr spec)))))))
                     (overlay-put ov 'insert-behind-hooks (list (funcall rec (intern (format "%s-behind" (car (cdr spec)))))))
                     (overlay-put ov 'modification-hooks (list (funcall rec (intern (format "%s-mod" (car (cdr spec)))))))))
                 (goto-char 1) (insert "A")
                 (goto-char 4) (insert "B")
                 (goto-char 8) (insert "C")))
             (nreverse res))"#,
    ),
    (
        "zero_width_delete_touching_vs_containing",
        r#"(let (res)
             (let ((rec (lambda (tag) (lambda (_o after b e &optional len) (push (list tag after b e len) res)))))
               (with-temp-buffer
                 (insert "abcde")
                 (dolist (spec '((1 bob) (3 mid) (6 eob)))
                   (let ((ov (make-overlay (car spec) (car spec))))
                     (overlay-put ov 'modification-hooks (list (funcall rec (car (cdr spec)))))))
                 (delete-region 1 3)
                 (delete-region 2 4)
                 (delete-region 1 2)
                 (erase-buffer)
                 (insert "abcde")
                 (let ((ov (make-overlay 3 3)))
                   (overlay-put ov 'modification-hooks (list (funcall rec 'strict-mid)))
                   (delete-region 2 4))))
             (nreverse res))"#,
    ),
    (
        "narrowed_boundary_overlays",
        r#"(let (res)
             (let ((rec (lambda (tag) (lambda (_o after b e &optional len) (push (list tag after b e len) res)))))
               (with-temp-buffer
                 (insert "0123456789")
                 (let ((o1 (make-overlay 1 3))
                       (o2 (make-overlay 7 9)))
                   (overlay-put o1 'insert-behind-hooks (list (funcall rec 'o1-behind)))
                   (overlay-put o2 'insert-in-front-hooks (list (funcall rec 'o2-front)))
                   (narrow-to-region 3 7)
                   (goto-char (point-min)) (insert "L")
                   (goto-char (point-max)) (insert "R"))))
             (nreverse res))"#,
    ),
    (
        "multibyte_and_unibyte_zero_width_and_category",
        r#"(let (res)
             (let ((rec (lambda (tag) (lambda (_o after b e &optional len) (push (list tag after b e len) res)))))
               (with-temp-buffer
                 (insert "αβγδ")
                 (let ((zw (make-overlay 3 3))
                       (cat (make-overlay 2 4)))
                   (overlay-put zw 'insert-in-front-hooks (list (funcall rec 'mb-front)))
                   (overlay-put zw 'insert-behind-hooks (list (funcall rec 'mb-behind)))
                   (overlay-put cat 'category 'mb-hook-cat)
                   (put 'mb-hook-cat 'modification-hooks (list (funcall rec 'mb-cat-mod)))
                   (goto-char 3) (insert "Ω")))
               (with-temp-buffer
                 (set-buffer-multibyte nil)
                 (insert (unibyte-string ?a #xff ?b #xfe ?c))
                 (let ((zw (make-overlay 3 3))
                       (cat (make-overlay 2 5)))
                   (overlay-put zw 'insert-in-front-hooks (list (funcall rec 'ub-front)))
                   (overlay-put cat 'category 'ub-hook-cat)
                   (put 'ub-hook-cat 'modification-hooks (list (funcall rec 'ub-cat-mod)))
                   (goto-char 3) (insert (unibyte-string #xfd)))))
             (nreverse res))"#,
    ),
    (
        "beyond_z_after_before_change_shrink_with_category",
        r#"(let (res)
             (let ((rec (lambda (tag) (lambda (_o after b e &optional len) (push (list tag after b e len) res)))))
               (with-temp-buffer
                 (insert "0123456789")
                 (let ((ov (make-overlay 3 6)))
                   (overlay-put ov 'category 'beyond-summary-cat)
                   (put 'beyond-summary-cat 'modification-hooks (list (funcall rec 'beyond-cat-mod)))
                   (let ((before-change-functions (list (lambda (_b _e) (delete-region 7 (point-max))))))
                     (delete-region 5 10)))))
             (nreverse res))"#,
    ),
];

fn eval_codes(vm: &mut Vm, expr: &str) -> String {
    let source = format!("(append (prin1-to-string {expr}) nil)");
    eval_display(vm, &source).expect("romacs eval")
}

#[test]
fn overlay_change_hook_category_and_endpoint_semantics_match_expected() {
    let expected: &[(&str, &str)] = &[
        (
            "category_hooks_and_late_mutation",
            "((cat-front nil 2 2 nil) (cat-front t 2 3 0) (cat-behind nil 6 6 nil) (cat-behind t 6 7 0) (cat-mod nil 4 4 nil) (cat-mod t 4 5 0) (cat-mod nil 3 5 nil) (cat-mod t 3 3 2))",
        ),
        ("direct_nil_shadows_category_hook", "nil"),
        ("nil_category_resolves_nil_plist", "((nil-cat-mod nil 3 3 nil) (nil-cat-mod t 3 4 0))"),
        (
            "aliased_overlay_hooks",
            "((alias-front nil 2 2 nil) (alias-front t 2 3 0) (alias-behind nil 6 6 nil) (alias-behind t 6 7 0) (alias-mod nil 4 4 nil) (alias-mod t 4 5 0))",
        ),
        ("zero_width_empty_buffer", "((front nil 1 1 nil) (behind nil 1 1 nil) (front t 1 2 0) (behind t 1 2 0))"),
        (
            "zero_width_bob_interior_eob",
            "((bob-front nil 1 1 nil) (bob-behind nil 1 1 nil) (bob-front t 1 2 0) (bob-behind t 1 2 0) (mid-front nil 4 4 nil) (mid-behind nil 4 4 nil) (mid-front t 4 5 0) (mid-behind t 4 5 0) (eob-front nil 8 8 nil) (eob-behind nil 8 8 nil) (eob-front t 8 9 0) (eob-behind t 8 9 0))",
        ),
        ("zero_width_delete_touching_vs_containing", "((strict-mid nil 2 4 nil) (strict-mid t 2 2 2))"),
        ("narrowed_boundary_overlays", "((o1-behind nil 3 3 nil) (o1-behind t 3 4 0) (o2-front nil 8 8 nil) (o2-front t 8 9 0))"),
        (
            "multibyte_and_unibyte_zero_width_and_category",
            "((mb-cat-mod nil 3 3 nil) (mb-front nil 3 3 nil) (mb-behind nil 3 3 nil) (mb-cat-mod t 3 4 0) (mb-front t 3 4 0) (mb-behind t 3 4 0) (ub-cat-mod nil 3 3 nil) (ub-front nil 3 3 nil) (ub-cat-mod t 3 4 0) (ub-front t 3 4 0))",
        ),
        ("beyond_z_after_before_change_shrink_with_category", "((beyond-cat-mod nil 5 7 nil) (beyond-cat-mod t 5 5 2))"),
    ];
    for ((name, expr), (exp_name, exp_str)) in GNU_CASES.iter().zip(expected) {
        assert_eq!(name, exp_name);
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        let got = eval_display(&mut vm, &format!("(prin1-to-string {expr})")).unwrap();
        let want = format!("\"{exp_str}\"");
        assert_eq!(got, want, "case {name}");
    }
}

#[test]
fn overlay_change_hook_cases_match_pinned_gnu_when_available() {
    let Ok(binary) = std::env::var("ROMACS_GNU_ORACLE") else { return };
    for &(name, expr) in GNU_CASES {
        let source = format!("(append (prin1-to-string {expr}) nil)");
        let out = std::process::Command::new(&binary)
            .args(["-Q", "--batch", "--eval", &format!("(prin1 {source})")])
            .output()
            .unwrap();
        assert!(out.status.success(), "{name}: {}", String::from_utf8_lossy(&out.stderr));
        let expected = String::from_utf8(out.stdout).unwrap();
        let mut vm = Vm::new();
        vm.install_lisp_prelude().unwrap();
        let actual = eval_codes(&mut vm, expr);
        assert_eq!(actual, expected, "GNU parity mismatch on {name}");
    }
}

#[test]
fn face_only_overlays_with_one_category_hook_preserve_hook_firing_at_scale() {
    let mut vm = Vm::new();
    vm.install_lisp_prelude().unwrap();
    let got = eval_display(
        &mut vm,
        r#"(with-temp-buffer
             (insert "0123456789abcdefghij")
             (let ((i 0))
               (while (< i 2000)
                 (let ((ov (make-overlay 1 15)))
                   (overlay-put ov 'face 'bold))
                 (setq i (1+ i))))
             (let ((hits 0)
                   (hooked (make-overlay 5 10)))
               (overlay-put hooked 'category 'scale-hook-cat)
               (put 'scale-hook-cat 'modification-hooks (list (lambda (&rest _) (setq hits (1+ hits)))))
               (goto-char 7)
               (insert "X")
               (delete-region 7 8)
               (delete-overlay hooked)
               (insert "Y")
               (delete-region 7 8)
               hits))"#,
    )
    .unwrap();
    assert_eq!(got, "4");
}
