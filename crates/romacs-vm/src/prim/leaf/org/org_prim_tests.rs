//! Deterministic mid-scan quit (`ORG-04`) and interrupted sync / fontify
//! damage-preservation (`ORG-06`) tests driven by `crate::quit::query_polls`.
#![forbid(unsafe_code)]

use std::sync::Arc;

use crate::quit::query_polls;
use crate::{QuitSignal, Vm};

fn eval_str(vm: &mut Vm, code: &str) -> Result<String, String> {
    vm.eval_source(code).and_then(crate::Local::display).map_err(|e| format!("{e:?}"))
}

#[test]
fn org_interrupted_sync_and_fontify_plan_preserve_unfontify_damage() {
    let mut vm = Vm::new();
    let signal = Arc::new(QuitSignal::new());
    vm.share_quit_signal(signal);
    vm.enter_busy();

    // Case A: quit fires MID-SYNC after inserting `#+begin_src rust\n` at top.
    let setup = r##"(progn
                      (set-buffer (get-buffer-create " *org-06-sync*"))
                      (erase-buffer)
                      (insert "*bold*\n* Tail\n")
                      (let ((inhibit-modification-hooks t) (buffer-undo-list t))
                        (romacs-org--fontify-region (point-min) (point-max) nil)
                        (put-text-property (point-min) (point-max) 'fontified t))
                      (goto-char (point-min))
                      (insert "#+begin_src rust\n")
                      t)"##;
    assert_eq!(eval_str(&mut vm, setup).unwrap(), "t");

    // Stop at the very first poll (during index sync chunk visit).
    let (interrupted, polls) = query_polls::count(Some(1), || {
        eval_str(&mut vm, r#"(progn (set-buffer " *org-06-sync*") (romacs-org--headlines))"#)
    });
    assert!(polls >= 1, "expected poll during sync");
    assert!(interrupted.is_err(), "expected interruption during sync, got {interrupted:?}");

    // Retry heading query cleanly: pending_unfontify MUST strip 'fontified from `*bold*`!
    let after_a = eval_str(
        &mut vm,
        r#"(progn
             (set-buffer " *org-06-sync*")
             (romacs-org--headlines)
             (goto-char (point-min))
             (search-forward "*bold*")
             (get-text-property (match-beginning 0) 'fontified))"#,
    )
    .unwrap();
    assert_eq!(after_a, "nil", "Case A: stale 'fontified survived interrupted sync");

    // Case B: quit fires AFTER fontify planning (before write_silent_prop_runs commits).
    let setup_b = r##"(progn
                        (set-buffer (get-buffer-create " *org-06-plan*"))
                        (erase-buffer)
                        (insert "*bold*\n" (make-string 10000 ?x) "\n* Tail\n")
                        (let ((inhibit-modification-hooks t) (buffer-undo-list t))
                          (romacs-org--fontify-region (point-min) (point-max) nil)
                          (put-text-property (point-min) (point-max) 'fontified t))
                        (goto-char (point-min))
                        (insert "#+begin_src rust\n")
                        t)"##;
    assert_eq!(eval_str(&mut vm, setup_b).unwrap(), "t");

    // First measure how many polls sync+planning uses vs fontify execution:
    // stopping at poll 4 interrupts inside fontify_runs_in_polled AFTER org_plan_fontify!
    let (interrupted_b, polls_b) = query_polls::count(Some(4), || {
        eval_str(
            &mut vm,
            r#"(progn
                 (set-buffer " *org-06-plan*")
                 (let ((inhibit-modification-hooks t) (buffer-undo-list t))
                   (romacs-org--fontify-region (point-min) (point-max) nil)))"#,
        )
    });
    assert_eq!(polls_b, 4, "expected mid-fontify stop at poll 4");
    assert!(interrupted_b.is_err(), "expected interruption after plan, got {interrupted_b:?}");

    // Retry a heading query: unwritten pending_unfontify MUST strip 'fontified from `*bold*`!
    let after_b = eval_str(
        &mut vm,
        r#"(progn
             (set-buffer " *org-06-plan*")
             (romacs-org--headlines)
             (goto-char (point-min))
             (search-forward "*bold*")
             (get-text-property (match-beginning 0) 'fontified))"#,
    )
    .unwrap();
    assert_eq!(after_b, "nil", "Case B: stale 'fontified survived post-plan fontify quit");
    vm.leave_busy();
}

#[test]
fn org_primitives_mid_scan_quit_deterministic() {
    let mut vm = Vm::new();
    let signal = Arc::new(QuitSignal::new());
    vm.share_quit_signal(signal);
    vm.enter_busy();

    let setup = r#"(progn
                     (set-buffer (get-buffer-create " *org-mid-quit*"))
                     (erase-buffer)
                     (let ((i 0))
                       (while (< i 600)
                         (insert "* Heading\nParagraph *bold* and [[https://example.org][L]].\n")
                         (setq i (1+ i))))
                     ;; Warm the index so sync does not absorb all polls.
                     (romacs-org--headlines)
                     t)"#;
    assert_eq!(eval_str(&mut vm, setup).unwrap(), "t");

    for (label, expr) in [
        ("fontify", "(let ((inhibit-modification-hooks t) (buffer-undo-list t)) (romacs-org--fontify-region (point-min) (point-max) nil))"),
        ("parse-region", "(romacs-org--parse-region (point-min) (point-max) 'object nil)"),
        ("headlines", "(romacs-org--headlines nil nil nil nil 'nodes nil)"),
    ] {
        let code = format!(r#"(progn (set-buffer " *org-mid-quit*") {expr})"#);
        let (res, polls) = query_polls::count(Some(2), || eval_str(&mut vm, &code));
        assert!(res.is_err(), "{label}: expected mid-scan quit, got {res:?} (polls={polls})");
        assert!(polls >= 2, "{label}: stopped before mid-scan (polls={polls})");
    }

    // Large single paragraph for element-at and context-at mid-scan quit.
    let setup_para = r#"(progn
                          (set-buffer (get-buffer-create " *org-mid-para*"))
                          (erase-buffer)
                          (insert "* H\n")
                          (let ((i 0))
                            (while (< i 500)
                              (insert "word *bold* and ~code~ text here\n")
                              (setq i (1+ i))))
                          (romacs-org--headlines)
                          t)"#;
    assert_eq!(eval_str(&mut vm, setup_para).unwrap(), "t");
    for (label, expr) in [
        ("element-at", "(romacs-org--element-at (point-max) nil)"),
        ("context-at", "(romacs-org--context-at (point-max) nil nil)"),
    ] {
        let code = format!(r#"(progn (set-buffer " *org-mid-para*") {expr})"#);
        let (res, polls) = query_polls::count(Some(2), || eval_str(&mut vm, &code));
        assert!(res.is_err(), "{label}: expected mid-scan quit, got {res:?} (polls={polls})");
        assert!(polls >= 2, "{label}: stopped before mid-scan (polls={polls})");
    }
    vm.leave_busy();
}

#[test]
fn org_fontify_region_reports_presentation_records_on_request() {
    let mut vm = Vm::new();
    let code = r##"(progn
                     (set-buffer (get-buffer-create " *org-presentation*"))
                     (erase-buffer)
                     (insert "#+title: Ünï\n#+begin_quote\nq\n#+end_quote\n#+begin_src\nx\n#+end_src\n")
                     (let* ((inhibit-modification-hooks t)
                            (buffer-undo-list t)
                            (plain (romacs-org--fontify-region (point-min) (point-max) nil))
                            (shown (romacs-org--fontify-region (point-min) (point-max) [nil nil nil 384])))
                       (if (and (equal plain '(1 66 (nil 54 56 nil)))
                                (equal shown '(1 66 (nil 54 56 nil)
                                               (:info "title" 1 10)
                                               (:block "quote" 14 27 nil 28 30 42)
                                               (:block "src" 42 53 nil 54 56 66))))
                           t
                         (format "%S %S" plain shown))))"##;
    assert_eq!(eval_str(&mut vm, code).unwrap(), "t");
}

#[test]
fn org_distant_edits_preserve_fontification_between_sections() {
    let code = r#"(progn
                    (set-buffer (get-buffer-create " *org-disjoint*"))
                    (insert "* A\nabc\n* B\ndef\n* C\nghi\n")
                    (romacs-org--headlines)
                    (put-text-property 1 (point-max) 'fontified t)
                    (goto-char 22)
                    (insert "x")
                    (goto-char 6)
                    (delete-char 1)
                    (romacs-org--headlines)
                    (list (get-text-property 5 'fontified)
                          (get-text-property 12 'fontified)
                          (get-text-property 20 'fontified)))"#;
    assert_eq!(eval_str(&mut Vm::new(), code).unwrap(), "(nil t nil)");
}
