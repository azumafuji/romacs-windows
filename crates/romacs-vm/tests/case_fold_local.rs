//! `case-fold-search` is local once set, as GNU's per-buffer variable is:
//! a `setq` in one buffer leaves the others and the default alone, and each
//! buffer's searches read its own value (romacs#323), against pinned GNU.
#[path = "support/gnu_batch.rs"]
mod gnu_batch;
use romacs_vm::Vm;
include!("support/eval_printed.rs");

/// romacs#323's probe, with buffer B's searches run before the `setq` in A
/// so a value a search kept from B would show after it; then a `let` in B,
/// and A's local removed by `kill-all-local-variables`. The searches include
/// `char-equal` and `compare-buffer-substrings`, which read it too.
const PROBE: &str = r#"(let* ((a (get-buffer-create "cfs-a")) (b (get-buffer-create "cfs-b")) (c (get-buffer-create "cfs-c"))
      (in (lambda (buffer f) (save-current-buffer (set-buffer buffer) (funcall f))))
      (searches (lambda ()
        (goto-char (point-min))
        (list case-fold-search (and (search-forward "hello" nil t) t)
              (progn (goto-char (point-min)) (and (re-search-forward "h.LLO" nil t) t))
              (progn (goto-char (point-min)) (looking-at "HELLO"))
              (and (string-match "X" "x") t) (char-equal ?a ?A)
              (compare-buffer-substrings nil 1 6 c 1 6)))))
  (funcall in a (lambda () (insert "Hello")))
  (funcall in b (lambda () (insert "Hello")))
  (funcall in c (lambda () (insert "HELLO")))
  (list (local-variable-if-set-p 'case-fold-search)
        (funcall in b searches)
        (funcall in a (lambda () (setq case-fold-search nil)))
        (list (buffer-local-value 'case-fold-search a) (buffer-local-value 'case-fold-search b)
              (default-value 'case-fold-search) (local-variable-p 'case-fold-search a)
              (local-variable-p 'case-fold-search b))
        (funcall in a searches)
        (funcall in b searches)
        (funcall in b (lambda () (let ((case-fold-search nil)) (list (funcall searches) (buffer-local-value 'case-fold-search a)))))
        (funcall in a (lambda () (let ((case-fold-search t)) (list (funcall searches) (default-value 'case-fold-search)))))
        (funcall in b searches)
        (funcall in a (lambda () (kill-all-local-variables) (list (local-variable-p 'case-fold-search) (funcall searches))))))"#;

#[test]
fn case_fold_search_is_local_once_set_as_pinned_gnu() {
    let expected = gnu_batch::outputs(&[format!("(prin1 {PROBE})")]).remove(0);
    let mut vm = Vm::new();
    let actual = eval_printed(&mut vm, &format!("(prin1-to-string {PROBE})"));
    assert_eq!(actual, Ok(expected));
}
