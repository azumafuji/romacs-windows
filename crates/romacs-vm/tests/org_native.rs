//! Integration tests for Wave 2 native Org VM primitives (`romacs-org--*`),
//! `TextBody.org` edit sync, indirect buffers, narrowing, GC compaction, and `C-g`.
use romacs_vm::{QuitSignal, Vm};
use std::sync::Arc;

include!("support/eval_printed.rs");

fn eval(vm: &mut Vm, source: &str) -> String {
    eval_printed(vm, source).unwrap_or_else(|err| panic!("{source}\n=> {err}"))
}

const SAMPLE_ORG: &str = "\
#+TITLE: Native Org Demo
# Leading comment

* TODO [#A] Alpha :work:dev:
Paragraph with *bold /italic/* and ~code~ and [[https://example.com][ExLink]].

** DONE Sub Alpha
:PROPERTIES:
:ID: sub-1
:END:
| *c1 | c2* |
|-----+-----|
| a   | b   |

#+begin_src rust -i
fn main() {}
#+end_src

* Beta
Body of beta with =verb= and <https://orgmode.org>.
";

#[test]
fn org_fontify_region_faces_links_src_and_guards() {
    let mut vm = Vm::new();
    let code = format!(
        r#"(progn
             (set-buffer (get-buffer-create " *org-fontify-test*"))
             (erase-buffer)
             (insert {SAMPLE_ORG:?})
             (let ((outside-err
                    (condition-case e
                        (progn (romacs-org--fontify-region (point-min) (point-max) nil) nil)
                      (error (car e)))))
               (let ((inhibit-modification-hooks t)
                     (buffer-undo-list t))
                 (let* ((cfg (vector '("TODO") '("DONE") nil (+ 4 16) nil nil "ARCHIVE" "Footnotes" nil))
                        (res (romacs-org--fontify-region (point-min) (point-max) cfg))
                        (blocks (cdr (cdr res))))
                   (goto-char (point-min))
                   (search-forward "Alpha")
                   (let ((hl-face (get-text-property (match-beginning 0) 'face)))
                     (search-forward "italic")
                     (let ((it-face (get-text-property (match-beginning 0) 'face)))
                       (search-forward "ExLink")
                       (let ((lk-echo (get-text-property (match-beginning 0) 'help-echo))
                             (lk-inv (get-text-property (- (match-beginning 0) 2) 'invisible)))
                         (search-forward "c1")
                         (let ((cell-face (get-text-property (match-beginning 0) 'face)))
                           (list outside-err
                                 (car res) (car (cdr res))
                                 (length blocks) (car (car blocks)) (nth 3 (car blocks))
                                 hl-face it-face lk-echo lk-inv cell-face)))))))))"#
    );
    let out = eval(&mut vm, &code);
    assert!(out.starts_with("(error 1 "), "unexpected: {out}");
    assert!(out.contains("1 \"rust\" t"), "src block missing: {out}");
    assert!(out.contains("org-level-1"), "headline face missing: {out}");
    assert!(out.contains("(italic bold)"), "nested emphasis face missing: {out}");
    assert!(out.contains("\"LINK: https://example.com\""), "link help-echo missing: {out}");
    assert!(out.contains("org-link"), "bracket link invisible missing: {out}");
    assert!(!out.contains("(bold org-table)"), "bold leaked across table pipe: {out}");
}

#[test]
fn org_fontify_hide_emphasis_and_out_of_window_invalidation() {
    let mut vm = Vm::new();
    let code = r##"(progn
                    (set-buffer (get-buffer-create " *org-hide-test*"))
                    (erase-buffer)
                    (insert "#+begin_src rust\nlet x = 1;\n#+end_src\n\n* Tail\nHello *world*!\n")
                    (let ((inhibit-modification-hooks t)
                          (buffer-undo-list t)
                          (cfg (vector '("TODO") '("DONE") nil (+ 2 4) nil nil "ARCHIVE" "Footnotes" nil)))
                      (romacs-org--fontify-region (point-min) (point-max) cfg)
                      (put-text-property (point-min) (point-max) 'fontified t)
                      (goto-char (point-min))
                      (search-forward "*world*")
                      (let ((star-inv (get-text-property (match-beginning 0) 'invisible))
                            (body-inv (get-text-property (1+ (match-beginning 0)) 'invisible)))
                        ;; Break opening block line at top, then fontify only tail -> top loses 'fontified.
                        (goto-char 1)
                        (delete-region 1 2)
                        (goto-char (point-max))
                        (romacs-org--fontify-region (- (point-max) 10) (point-max) cfg)
                        (list star-inv body-inv (get-text-property 20 'fontified)))))"##;
    assert_eq!(eval(&mut vm, code), "(t nil nil)");
}

#[test]
fn org_headlines_nav_and_incremental_edit_sync() {
    let mut vm = Vm::new();
    let code = format!(
        r#"(progn
             (set-buffer (get-buffer-create " *org-nav-test*"))
             (erase-buffer)
             (insert {SAMPLE_ORG:?})
             (let* ((all-pos (romacs-org--headlines nil nil nil nil 'positions nil))
                    (sub-only (let ((case-fold-search nil))
                                (romacs-org--headlines nil nil "Sub Alpha" nil 'positions nil)))
                    (ci-sub (let ((case-fold-search t))
                              (romacs-org--headlines nil nil "sub alpha" nil 'positions nil)))
                    (capped (romacs-org--headlines nil nil nil 2 'positions nil))
                    (h1-beg (car (car all-pos)))
                    (h2-beg (car (car (cdr all-pos))))
                    (parent-of-h2 (romacs-org--heading-nav 'parent h2-beg))
                    (next-of-h1 (romacs-org--heading-nav 'next h1-beg))
                    (prev-of-h2 (romacs-org--heading-nav 'prev h2-beg)))
               (goto-char (point-min))
               (insert "* Zero\n")
               (let ((after-edit (romacs-org--headlines nil nil nil nil 'positions nil)))
                 (list (length all-pos) (length sub-only) (length ci-sub) (length capped)
                       (= (car parent-of-h2) h1-beg)
                       (= next-of-h1 h2-beg)
                       (= prev-of-h2 h1-beg)
                       (length after-edit) (car (car after-edit))))))"#
    );
    assert_eq!(eval(&mut vm, &code), "(3 1 1 2 t t t 4 1)");
}

#[test]
fn org_element_at_context_at_and_parse_region() {
    let mut vm = Vm::new();
    let code = format!(
        r#"(progn
             (set-buffer (get-buffer-create " *org-ast-test*"))
             (erase-buffer)
             (insert {SAMPLE_ORG:?})
             (goto-char (point-min))
             (search-forward "italic")
             (let* ((it-pos (match-beginning 0))
                    (para (romacs-org--element-at it-pos nil))
                    (ctx (romacs-org--context-at it-pos para nil))
                    (ctx-par (aref (car (cdr (car (cdr ctx)))) 17)))
               (goto-char (point-min))
               (search-forward "| *c1")
               (let ((tbl (romacs-org--element-at (line-beginning-position) nil))
                     (tree-hl (romacs-org--parse-region (point-min) (point-max) 'headline nil))
                     (tree-fb (romacs-org--parse-region (point-min) (point-max) 'object nil)))
                 (set-buffer (get-buffer-create " *org-ast-clean*"))
                 (erase-buffer)
                 (insert "* H1\nPara *bold*.\n#+begin_src rust\nfn f(){{}}\n#+end_src\n")
                 (let ((tree-obj (romacs-org--parse-region (point-min) (point-max) 'object nil)))
                   (list (car para) (car ctx) (car ctx-par) (car tbl)
                         (car tree-hl) (length (cdr (cdr tree-hl)))
                         tree-fb (car tree-obj))))))"#
    );
    assert_eq!(eval(&mut vm, &code), "(paragraph italic bold table org-data 2 fallback org-data)");
}

#[test]
fn org_indirect_buffer_narrowing_and_unibyte_guard() {
    let mut vm = Vm::new();
    let code = r#"(let* ((base (get-buffer-create " *org-native-base*"))
                         (ind nil))
                    (set-buffer base)
                    (erase-buffer)
                    (insert "* One\nBody one.\n* Two\nBody two.\n")
                    (setq ind (make-indirect-buffer base " *org-native-ind*"))
                    (set-buffer ind)
                    (goto-char (point-min))
                    (search-forward "* Two")
                    (narrow-to-region (line-beginning-position) (point-max))
                    (let ((c1 (length (romacs-org--headlines))))
                      (set-buffer base)
                      (goto-char (point-max))
                      (insert "* Three\n")
                      (set-buffer ind)
                      (widen)
                      (let ((c2 (length (romacs-org--headlines)))
                            (uni (get-buffer-create " *org-native-uni*")))
                        (set-buffer uni)
                        (erase-buffer)
                        (set-buffer-multibyte nil)
                        (insert "* Raw\n")
                        (let ((uni-err (condition-case e
                                           (progn (romacs-org--headlines) nil)
                                         (error (car e)))))
                          (kill-buffer ind)
                          (kill-buffer base)
                          (kill-buffer uni)
                          (list c1 c2 uni-err)))))"#;
    assert_eq!(eval(&mut vm, code), "(1 3 error)");
}

#[test]
fn org_primitives_survive_gc_compaction() {
    let mut vm = Vm::new();
    vm.set_collection_floor(1);
    let code = r#"(progn
                    (set-buffer (get-buffer-create " *org-gc-test*"))
                    (erase-buffer)
                    (let ((i 0))
                      (while (< i 20)
                        (insert (format "* Heading %d\nParagraph *bold* ~code~.\n" i))
                        (setq i (1+ i))))
                    (let ((inhibit-modification-hooks t)
                          (buffer-undo-list t))
                      (romacs-org--fontify-region (point-min) (point-max) nil))
                    (let ((hl (romacs-org--headlines nil nil nil nil 'nodes nil))
                          (tree (romacs-org--parse-region (point-min) (point-max) 'object nil))
                          (el (romacs-org--element-at (point-max) nil)))
                      (list (length hl) (car tree) (length (cdr (cdr tree))) (car el))))"#;
    assert_eq!(eval(&mut vm, code), "(20 org-data 20 paragraph)");
}

#[test]
fn org_primitives_respond_to_c_g_quit() {
    let mut vm = Vm::new();
    let setup = r#"(let ((b (get-buffer-create " *org-quit-test*"))
                         (i 0))
                     (set-buffer b)
                     (erase-buffer)
                     (while (< i 1200)
                       (insert "* H\nParagraph *bold* text.\n")
                       (setq i (1+ i)))
                     t)"#;
    assert_eq!(eval(&mut vm, setup), "t");
    let signal = Arc::new(QuitSignal::new());
    vm.share_quit_signal(signal.clone());
    vm.enter_busy();
    assert!(signal.interrupt());
    let res = eval_printed(
        &mut vm,
        r#"(progn
             (set-buffer " *org-quit-test*")
             (romacs-org--headlines nil nil nil nil 'nodes nil))"#,
    );
    assert!(matches!(res, Err(ref e) if e.contains("quit")), "expected quit, got {res:?}");
    vm.leave_busy();
    let after = eval(
        &mut vm,
        r#"(progn
             (set-buffer " *org-quit-test*")
             (length (romacs-org--headlines nil nil nil nil 'positions nil)))"#,
    );
    assert_eq!(after, "1200");
}

#[test]
fn org_nested_special_blocks_and_export_snippet_linear() {
    use std::fmt::Write as _;
    let mut vm = Vm::new();
    let mut nested = String::new();
    for i in 0..100 {
        let _ = writeln!(nested, "#+begin_b{i}");
    }
    nested.push_str("*bold*\n");
    for i in (0..100).rev() {
        let _ = writeln!(nested, "#+end_b{i}");
    }
    let code = format!(
        r#"(progn
             (set-buffer (get-buffer-create " *org-nested-test*"))
             (erase-buffer)
             (insert {nested:?})
             (let ((inhibit-modification-hooks t)
                   (buffer-undo-list t))
               (romacs-org--fontify-region (point-min) (point-max) nil))
             (goto-char (point-min))
             (search-forward "*bold*")
             (let* ((el (romacs-org--element-at (match-beginning 0) nil))
                    (tree (romacs-org--parse-region (point-min) (point-max) 'object nil))
                    (face (get-text-property (match-beginning 0) 'face)))
               (set-buffer (get-buffer-create " *org-at-spam*"))
               (erase-buffer)
               (insert (make-string 10000 ?@) "\n")
               (let ((inhibit-modification-hooks t)
                     (buffer-undo-list t))
                 (romacs-org--fontify-region (point-min) (point-max) nil))
               (let ((ctx (romacs-org--context-at 5000 nil nil)))
                 (list (car el) (car tree) face (car ctx)))))"#
    );
    assert_eq!(eval(&mut vm, &code), "(paragraph org-data (bold) paragraph)");
}

#[test]
fn org_multibyte_boundaries_and_long_headline_context() {
    let mut vm = Vm::new();
    let code = r#"(progn
                    ;; ORG-01 Astra repro: 255 ASCII + 2-byte UTF-8 straddling 256-byte peek.
                    (set-buffer (get-buffer-create " *org-mb-256*"))
                    (erase-buffer)
                    (insert "* H\n" (make-string 255 ?a) "é\n")
                    (let ((tree (romacs-org--parse-region (point-min) (point-max) 'headline nil)))
                      ;; Headline > 5000 bytes with *bold* at the end.
                      (set-buffer (get-buffer-create " *org-long-hl*"))
                      (erase-buffer)
                      (insert "* " (make-string 5000 ?x) " *bold*\n")
                      (goto-char (point-min))
                      (search-forward "bold")
                      (let ((ctx (romacs-org--context-at (match-beginning 0) nil nil)))
                        ;; Non-ASCII straddling 4096 and ending without trailing newline.
                        (set-buffer (get-buffer-create " *org-mb-4096*"))
                        (erase-buffer)
                        (insert (make-string 4095 ?a) "é")
                        (let ((inhibit-modification-hooks t) (buffer-undo-list t))
                          (romacs-org--fontify-region (point-min) (point-max) nil))
                        (let ((el (romacs-org--element-at (point-max) nil)))
                          (list (car tree) (car ctx) (car el))))))"#;
    assert_eq!(eval(&mut vm, code), "(org-data bold paragraph)");
}

#[test]
fn org_mid_scan_quit_from_background_thread() {
    let mut vm = Vm::new();
    let setup = r#"(progn
                     (set-buffer (get-buffer-create " *org-thread-quit*"))
                     (erase-buffer)
                     (let ((i 0))
                       (while (< i 4000)
                         (insert "* Heading\nParagraph *bold* and [[https://example.org][L]].\n")
                         (setq i (1+ i))))
                     (romacs-org--headlines)
                     t)"#;
    assert_eq!(eval(&mut vm, setup), "t");
    let signal = Arc::new(QuitSignal::new());
    vm.share_quit_signal(signal.clone());
    vm.enter_busy();
    let sig_bg = signal.clone();
    let handle = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(2));
        let _ = sig_bg.interrupt();
    });
    let res = eval_printed(
        &mut vm,
        r#"(progn
             (set-buffer " *org-thread-quit*")
             (let ((inhibit-modification-hooks t) (buffer-undo-list t))
               (romacs-org--fontify-region (point-min) (point-max) nil)))"#,
    );
    handle.join().unwrap();
    vm.leave_busy();
    // Either quit fired mid-scan or fontify completed before 2ms on a fast host;
    // if it did quit, recovery must succeed cleanly.
    if let Err(ref e) = res {
        assert!(e.contains("quit"), "unexpected error: {e}");
    }
    let recover = eval(
        &mut vm,
        r#"(progn (set-buffer " *org-thread-quit*") (length (romacs-org--headlines)))"#,
    );
    assert_eq!(recover, "4000");
}

#[test]
fn org_r2_nested_links_inline_src_call_and_heading_nav_next() {
    use std::fmt::Write as _;
    let mut vm = Vm::new();
    let mut src_blocks = String::from("* H1\n");
    for _ in 0..2000 {
        let _ = writeln!(src_blocks, "#+begin_src txt\nx\n#+end_src");
    }
    let h2_pos = src_blocks.len() + 1;
    src_blocks.push_str("* H2\n");
    let code = format!(
        r#"(progn
             ;; ORG-05: 100 nested bracket links must not overflow stack or parse link-in-link.
             (set-buffer (get-buffer-create " *org-nested-links*"))
             (erase-buffer)
             (let ((i 0)) (while (< i 100) (insert "[[x][") (setq i (1+ i))))
             (insert "z")
             (let ((i 0)) (while (< i 100) (insert "]]") (setq i (1+ i))))
             (insert "\n")
             (let* ((tree (romacs-org--parse-region (point-min) (point-max) 'object nil))
                    (para (car (cdr (cdr (car (cdr (cdr tree)))))))
                    (lnk (car (cdr (cdr para))))
                    (kid (car (cdr (cdr lnk)))))
               ;; ORG-04a: linear src_! and call_! spam.
               (set-buffer (get-buffer-create " *org-src-call-spam*"))
               (erase-buffer)
               (let ((i 0)) (while (< i 2000) (insert "src_!call_!") (setq i (1+ i))))
               (insert "\n")
               (let ((inhibit-modification-hooks t) (buffer-undo-list t))
                 (romacs-org--fontify-region (point-min) (point-max) nil))
               ;; ORG-04b: heading-nav 'next skips intervening blocks in O(log N).
               (set-buffer (get-buffer-create " *org-nav-blocks*"))
               (erase-buffer)
               (insert {src_blocks:?})
               (let ((nxt (romacs-org--heading-nav 'next 1)))
                 (list (car tree) (car lnk) (stringp kid) (= nxt {h2_pos})))))"#
    );
    assert_eq!(eval(&mut vm, &code), "(org-data link t t)");
}
