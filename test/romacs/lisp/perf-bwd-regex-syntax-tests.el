;;; perf-bwd-regex-syntax-tests.el --- Backward regex & syntax-index tests -*- lexical-binding: t -*-

;;; Commentary:
;; Correctness, edge-case, mutation, and GNU-parity tests for:
;; 1. Backward regexp search (BOL/buf anchors, syntax-lead, linear fallback,
;;    bounded suffix search, case-fold, multibyte/unibyte/raw bytes, submatches).
;; 2. Backward `scan-lists' / `scan-sexps' via `SyntaxIndex' B-tree summaries
;;    (excursions, exact counts, comments, strings, escapes, narrowing, edits,
;;    `syntax-table' properties, and exact `scan-error' payloads).

;;; Code:

(require 'ert)

(ert-deftest perf-bwd-regex-bol-and-buf-anchors ()
  "Backward search with `^' and `\\`' finds exact rightmost starts and groups."
  (with-temp-buffer
    (insert "(defun first ()\n  (body)\n(defun second ()\n  (tail))\n")
    (goto-char (point-max))
    (should (equal (re-search-backward "^\\(\\s(\\)[a-z]+" nil t) 26))
    (should (equal (match-string 0) "(defun"))
    (should (equal (match-string 1) "("))
    (should (equal (re-search-backward "^\\(\\s(\\)[a-z]+" nil t) 1))
    (should (equal (match-string 0) "(defun"))
    (should-not (re-search-backward "^\\(\\s(\\)[a-z]+" nil t))
    ;; Bounded backward search respecting BOUND at line start and mid-line.
    (goto-char (point-max))
    (should (equal (re-search-backward "^(defun" 26 t) 26))
    (goto-char (point-max))
    (should-not (re-search-backward "^(defun" 27 t))
    ;; Buffer-start anchor `\\`' matches only at position 1.
    (goto-char (point-max))
    (should (equal (re-search-backward "\\`(defun" nil t) 1))
    (goto-char (point-max))
    (should-not (re-search-backward "\\`(defun" 2 t))))

(ert-deftest perf-bwd-regex-bol-empty-and-edges ()
  "Backward `^' matches at EOB after newline, empty buffer, and line starts."
  (with-temp-buffer
    (should (equal (re-search-backward "^" nil t) 1)))
  (with-temp-buffer
    (insert "a\nb\n")
    (goto-char (point-max))
    (should (equal (re-search-backward "^" nil t) 5))
    (goto-char 4)
    (should (equal (re-search-backward "^" nil t) 3))
    (goto-char 2)
    (should (equal (re-search-backward "^" nil t) 1)))
  (with-temp-buffer
    (insert "\nabc")
    (goto-char 2)
    (should (equal (re-search-backward "^" nil t) 2))
    ;; At pos 2 (`a`), a 1-char match starting at pos 2 ends past point, so nil.
    (goto-char 2)
    (should-not (re-search-backward "^\\(.\\)" nil t))
    (goto-char 3)
    (should (equal (re-search-backward "^\\(.\\)" nil t) 2))
    (should (equal (match-string 1) "a"))
    (goto-char 2)
    (should (equal (re-search-backward "^$" nil t) 1))))

(ert-deftest perf-bwd-regex-greedy-linear-fallback ()
  "Failing and succeeding greedy backward searches return exact GNU rightmost match."
  (with-temp-buffer
    (dotimes (_ 300)
      (insert "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n"))
    (goto-char (point-max))
    (should-not (re-search-backward ".*needle" nil t))
    (goto-char 500)
    (insert "xxneedle")
    (goto-char (point-max))
    (let ((pos (re-search-backward "\\(a+\\)xx\\(needle\\)" nil t)))
      (should pos)
      (should (equal (match-string 2) "needle"))
      ;; Rightmost start of `a+xxneedle' is the single `a' immediately before `xx'.
      (should (equal (match-string 1) "a"))
      (should (equal pos (- (match-beginning 2) 3))))))

(ert-deftest perf-bwd-regex-case-fold-multibyte-and-raw ()
  "Backward search preserves case-fold, multibyte boundaries, and raw-byte suffix."
  (with-temp-buffer
    (insert "Café\n  alpha\n  BETA\n  γένος\n")
    (let ((case-fold-search t))
      (goto-char (point-max))
      (should (equal (re-search-backward "^  beta" nil t) 14))
      (should (equal (re-search-backward "^café" nil t) 1)))
    (let ((case-fold-search nil))
      (goto-char (point-max))
      (should-not (re-search-backward "^  beta" nil t))))
  ;; Raw byte inside multibyte buffer exercises bounded suffix search.
  (with-temp-buffer
    (insert "(defun before-raw ()\n")
    (dotimes (_ 200) (insert "  (plain-line alpha beta)\n"))
    (insert (char-to-string (unibyte-char-to-multibyte 255)))
    (insert " trailing)\n")
    (goto-char (point-max))
    (should (equal (re-search-backward "^\\s(" nil t) 1))
    (goto-char (point-max))
    (should (equal (re-search-backward "plain-line" nil t) (- (point-max) 35)))))

(defun perf-bwd--run-with-check (fn)
  "Run FN with `romacs-syntax-summaries-check' enabled when available."
  (if (boundp 'romacs-syntax-summaries-check)
      (let ((romacs-syntax-summaries-check t))
        (funcall fn))
    (funcall fn)))

(ert-deftest perf-bwd-syntax-lists-elisp-warm-and-edits ()
  "Backward `scan-lists' and `scan-sexps' match GNU before and after edits."
  (perf-bwd--run-with-check
   (lambda ()
     (with-temp-buffer
       (emacs-lisp-mode)
       (setq-local parse-sexp-ignore-comments t)
       (insert "(\n")
       (dotimes (i 400)
         (insert (format "  (defun f%d (a) \"doc ( \\\"\" (list a 'b)) ; note )\n" i)))
       (insert ")")
       (should (equal (scan-lists (point-max) -1 0) 1))
       (should (equal (scan-lists (point-max) -1 0) 1))
       (should (equal (scan-sexps (point-max) -1) 1))
       ;; Backward up-list from just before closing `)' climbs directly to outer `('.
       (should (equal (scan-lists (1- (point-max)) -1 1) 1))
       ;; Local edit at a line boundary near middle invalidates only touched leaves.
       (goto-char 8000)
       (beginning-of-line)
       (insert " ; extra ( comment\n  (added 1 2)\n")
       (should (equal (scan-lists (point-max) -1 0) 1))
       (should (equal (scan-sexps (point-max) -1) 1))
       ;; Breaking balance signals exact `scan-error'.
       (goto-char 8000)
       (beginning-of-line)
       (insert " ) ")
       (let ((err (should-error (scan-lists (point-max) -1 0) :type 'scan-error)))
         (should (equal (nth 1 err) "Unbalanced parentheses")))))))

(ert-deftest perf-bwd-syntax-lists-rust-nested-comments-and-counts ()
  "Backward `scan-lists' handles nested block comments, `//' comments, and counts."
  (perf-bwd--run-with-check
   (lambda ()
     (with-temp-buffer
       (let ((st (make-char-table 'syntax-table)))
         (set-char-table-parent st (standard-syntax-table))
         (modify-syntax-entry ?/ ". 124b" st)
         (modify-syntax-entry ?* ". 23n" st)
         (modify-syntax-entry ?\n "> b" st)
         (set-syntax-table st))
       (setq-local parse-sexp-ignore-comments t)
       (insert "{\n")
       (dotimes (i 300)
         (insert (format "  fn f%d() { /* outer /* ( */ } */ let s = \"}\"; } // (\n" i)))
       (insert "}")
       (should (equal (scan-lists (point-max) -1 0) 1))
       (should (equal (scan-lists (point-max) -1 0) 1))
       ;; Multi-sexp count across many leaves inside outer braces.
       (let ((pos (scan-lists (1- (point-max)) -50 0)))
         (should (integerp pos))
         (should (equal (scan-lists (1- (point-max)) -50 0) pos))
         ;; Unbounded count inside outer `{...}' hits outer `{' and signals.
         (let ((err (should-error (scan-lists (1- (point-max)) -10000 0) :type 'scan-error)))
           (should (equal err '(scan-error "Containing expression ends prematurely" 1 1))))
         ;; Outside outer `{...}', unbounded count reaches BEGV and returns nil.
         (should-not (scan-lists (point-max) -10000 0)))))))

(ert-deftest perf-bwd-syntax-lists-c-block-and-line-comments ()
  "Backward `scan-lists' handles C-style non-nested `/* ... */' and `//' comments."
  (perf-bwd--run-with-check
   (lambda ()
     (with-temp-buffer
       (let ((st (make-char-table 'syntax-table)))
         (set-char-table-parent st (standard-syntax-table))
         (dolist (entry '((?/ . ". 124b") (?* . ". 23") (?\n . "> b") (?\" . "\"") (?\\ . "\\")))
           (modify-syntax-entry (car entry) (cdr entry) st))
         (set-syntax-table st))
       (setq-local parse-sexp-ignore-comments t)
       (insert "{\n")
       (dotimes (i 300)
         (insert (format "int f%d(int a) { /* (c */ return a + \"s(\" + %d; } // d {\n" i i)))
       (insert "}\n")
       (should (equal (scan-lists (point-max) -1 0) 1))
       (should (equal (scan-lists (point-max) -1 0) 1))
       ;; Unclosed block comment swallowing a `{' breaks balance and invalidates top-level.
       (goto-char 6000)
       (beginning-of-line)
       (let ((edit-pos (point)))
         (insert "/* broken ")
         (should-error (scan-lists (point-max) -1 0) :type 'scan-error)
         (delete-region edit-pos (+ edit-pos (length "/* broken "))))
       (should (equal (scan-lists (point-max) -1 0) 1))))))

(ert-deftest perf-bwd-syntax-lists-narrowing-and-properties ()
  "Backward `scan-lists' honors narrowing and `syntax-table' text properties."
  (perf-bwd--run-with-check
   (lambda ()
     (with-temp-buffer
       (emacs-lisp-mode)
       (setq-local parse-sexp-ignore-comments t)
       (setq-local parse-sexp-lookup-properties t)
       (setq-local syntax-propertize--done most-positive-fixnum)
       (insert "(\n")
       (dotimes (i 300)
         (insert (format "  (item-%d x y)\n" i)))
       (insert ")")
       (should (equal (scan-lists (point-max) -1 0) 1))
       ;; Override a char in the middle with close-paren syntax via property.
       (put-text-property 4000 4001 'syntax-table (string-to-syntax ")"))
       (should-error (scan-lists (point-max) -1 0) :type 'scan-error)
       (remove-text-properties 4000 4001 '(syntax-table nil))
       (should (equal (scan-lists (point-max) -1 0) 1))
       ;; Narrowing past opening paren must report unbalanced.
       (save-restriction
         (narrow-to-region 10 (point-max))
         (should-error (scan-lists (point-max) -1 0) :type 'scan-error))))))

(provide 'perf-bwd-regex-syntax-tests)
;;; perf-bwd-regex-syntax-tests.el ends here
