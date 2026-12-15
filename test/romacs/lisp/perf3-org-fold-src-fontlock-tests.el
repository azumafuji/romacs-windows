;;; perf3-org-fold-src-fontlock-tests.el --- Parity tests for Org fold, src, font-lock -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; Parity and edge-case tests for Lane 3C fast paths in `org-fold-core',
;; `org-src', and Org font-lock (`org-do-emphasis-faces', `org-activate-links',
;; `org-fontify-meta-lines-and-blocks-1').  Designed to pass identically on
;; Romacs and pinned GNU Emacs.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'org)
(require 'org-src)
(require 'org-fold)
(require 'org-fold-core)

(defun perf3-test--count-calls (fn thunk)
  "Invoke THUNK and return how many times FN was called."
  (let ((n 0)
        (orig (symbol-function fn)))
    (cl-letf (((symbol-function fn)
               (lambda (&rest args)
                 (cl-incf n)
                 (apply orig args))))
      (funcall thunk))
    n))

(defun perf3-test--fontify-string (text &optional setup)
  "Insert TEXT into an `org-mode' buffer, run SETUP and `font-lock-ensure'.
Return the fontified buffer string (with text properties)."
  (with-temp-buffer
    (insert text)
    (let ((inhibit-message t))
      (org-mode)
      (when setup (funcall setup))
      (font-lock-ensure))
    (buffer-string)))

;;;; 1. Src-block fontification and lazy tab handling

(ert-deftest perf3-src-no-tabs-skips-element-parse ()
  "Fontifying a src block without tabs does not call `org-element-at-point'."
  (with-temp-buffer
    (insert "#+begin_src emacs-lisp\n(defun foo (x)\n  (+ x 1))\n#+end_src\n")
    (let ((inhibit-message t))
      (org-mode)
      (let ((parses (perf3-test--count-calls #'org-element-at-point
                                            #'font-lock-ensure)))
        (when (featurep 'org-fold-fast)
          (should (zerop parses)))
        (goto-char (point-min))
        (search-forward "defun")
        (let ((face (get-text-property (match-beginning 0) 'face)))
          (should (memq 'font-lock-keyword-face
                        (if (listp face) face (list face))))
          (should (memq 'org-block (if (listp face) face (list face)))))))))

(ert-deftest perf3-src-tabs-preserve-vs-content-indentation ()
  "Tab display respects `org-src-preserve-indentation' and `-i' flag."
  (let ((org-src-preserve-indentation nil)
        (org-src-content-indentation 2))
    (let ((s (perf3-test--fontify-string
              "#+begin_src emacs-lisp\n  \t(foo)\n#+end_src\n")))
      (should (equal (get-text-property (string-search "\t" s) 'display s)
                     (make-string 8 ? ))))
    (let ((s (perf3-test--fontify-string
              "#+begin_src emacs-lisp -i\n\t(foo)\n#+end_src\n")))
      (should (equal (get-text-property (string-search "\t" s) 'display s)
                     (make-string 8 ? )))))
  (let ((org-src-preserve-indentation t)
        (org-src-content-indentation 2))
    (let ((s (perf3-test--fontify-string
              "#+begin_src emacs-lisp\n\t(foo)\n#+end_src\n")))
      (should (equal (get-text-property (string-search "\t" s) 'display s)
                     (make-string 8 ? ))))))

(ert-deftest perf3-src-aliased-mode-not-reinitialized ()
  "Aliased src block language modes are initialized once across blocks."
  (let ((calls 0))
    (define-derived-mode perf3-test-target-mode prog-mode "P3T"
      (cl-incf calls))
    (defalias 'perf3-test-alias-mode 'perf3-test-target-mode)
    (let ((org-src-lang-modes
           (cons '("p3alias" . perf3-test-alias) org-src-lang-modes)))
      (unwind-protect
          (with-temp-buffer
            (insert "#+begin_src p3alias\na\n#+end_src\n"
                    "#+begin_src p3alias\nb\n#+end_src\n"
                    "#+begin_src p3alias\nc\n#+end_src\n")
            (let ((inhibit-message t))
              (org-mode)
              (font-lock-ensure))
            (when (featurep 'org-fold-fast)
              (should (= calls 1))))
        (when-let* ((b (get-buffer " *org-src-fontification:perf3-test-alias-mode*")))
          (kill-buffer b))
        (fmakunbound 'perf3-test-alias-mode)
        (fmakunbound 'perf3-test-target-mode)))))

(ert-deftest perf3-src-block-faces-custom ()
  "Custom `org-src-block-faces' still appends the language face before `org-block'."
  (let ((org-src-block-faces '(("emacs-lisp" bold))))
    (let ((s (perf3-test--fontify-string
              "#+begin_src emacs-lisp\nx\n#+end_src\n")))
      (let ((face (get-text-property (string-search "x" s) 'face s)))
        (should (memq 'bold face))
        (should (memq 'org-block face))))))

;;;; 2. Folding hooks, fragile folds, sticky folds, undo, indirect buffers

(defun perf3-test--fragile-outline-check (style)
  "Verify fragile outline unfolding in STYLE (`overlays' or `text-properties')."
  (let ((org-fold-core-style style))
    (with-temp-buffer
      (insert "* Heading One\nBody one\n* Heading Two\nBody two\n")
      (let ((inhibit-message t)) (org-mode))
      (org-overview)
      (goto-char (point-min))
      (search-forward "Body one")
      (should (org-fold-folded-p (match-beginning 0)))
      ;; Break heading one by deleting leading star -> fragile should reveal it.
      (goto-char (point-min))
      (delete-char 1)
      (org-fold-core--process-delayed)
      (search-forward "Body one")
      (should-not (org-fold-folded-p (match-beginning 0)))
      ;; Heading Two must remain folded.
      (search-forward "Body two")
      (should (org-fold-folded-p (match-beginning 0))))))

(ert-deftest perf3-fold-fragile-outline-both-styles ()
  "Breaking a folded headline reveals its body in both folding styles."
  (perf3-test--fragile-outline-check 'overlays)
  (perf3-test--fragile-outline-check 'text-properties))

(defun perf3-test--fragile-drawer-check (style)
  "Verify fragile drawer unfolding in STYLE."
  (let ((org-fold-core-style style))
    (with-temp-buffer
      (insert "* H\n:LOGBOOK:\nNote\n:END:\nAfter\n")
      (let ((inhibit-message t)) (org-mode))
      (goto-char (point-min))
      (search-forward ":LOGBOOK:")
      (org-fold-hide-drawer-toggle t)
      (search-forward "Note")
      (should (org-fold-folded-p (match-beginning 0)))
      ;; Break :LOGBOOK: header -> delayed reveal.
      (goto-char (point-min))
      (search-forward ":LOGBOOK")
      (delete-char 1)
      (org-fold-core--process-delayed)
      (search-forward "Note")
      (should-not (org-fold-folded-p (match-beginning 0))))))

(ert-deftest perf3-fold-fragile-drawer-both-styles ()
  "Breaking a folded drawer reveals its contents in both folding styles."
  (perf3-test--fragile-drawer-check 'overlays)
  (perf3-test--fragile-drawer-check 'text-properties))

(ert-deftest perf3-fold-text-prop-sticky-and-reveal ()
  "Front/rear sticky insertion and inserting folded text into visible text."
  (let ((org-fold-core-style 'text-properties))
    (with-temp-buffer
      (insert "aaabbbccc")
      (org-fold-core-initialize
       '((spec-front (:front-sticky . t) (:rear-sticky . nil))
         (spec-rear  (:front-sticky . nil) (:rear-sticky . t))))
      (org-fold-core-region 4 7 t 'spec-front)
      ;; Prepending at front of front-sticky fold hides inserted text.
      (goto-char 4)
      (insert "X")
      (should (eq (org-fold-core-get-folding-spec 'spec-front 4) 'spec-front))
      ;; Appending at rear of non-rear-sticky fold leaves text visible.
      (goto-char 8)
      (insert "Y")
      (should-not (org-fold-core-get-folding-spec 'spec-front 8))
      ;; Rear-sticky fold hides appended text.
      (org-fold-core-region 1 4 t 'spec-rear)
      (goto-char 4)
      (insert "Z")
      (should (eq (org-fold-core-get-folding-spec 'spec-rear 4) 'spec-rear))
      ;; Inserting folded text into visible region reveals it.
      (let ((folded-str (buffer-substring 1 4)))
        (goto-char (point-max))
        (insert folded-str)
        (should-not (org-fold-core-get-folding-spec 'spec-rear (- (point-max) 2)))))))

(ert-deftest perf3-fold-text-prop-undo-reveals-surrounding ()
  "Undoing a deletion adjacent to a text-property fold reveals the fold."
  (let ((org-fold-core-style 'text-properties))
    (with-temp-buffer
      (buffer-enable-undo)
      (insert "abcDEFghi")
      (org-fold-core-initialize
       '((spec-plain (:front-sticky . nil) (:rear-sticky . t))))
      (org-fold-core-region 4 7 t 'spec-plain)
      (undo-boundary)
      (goto-char 4)
      (delete-char -1)
      (undo-boundary)
      (should (eq (org-fold-core-get-folding-spec 'spec-plain 3) 'spec-plain))
      (undo)
      (should-not (org-fold-core-get-folding-spec 'spec-plain 4)))))

(defun perf3-test--indirect-buffer-check (style)
  "Verify independent folds and narrowed indirect buffer edits in STYLE."
  (let ((org-fold-core-style style)
        (base (generate-new-buffer " *perf3-base*"))
        ind)
    (unwind-protect
        (progn
          (with-current-buffer base
            (insert "* H1\nBody1\n* H2\nBody2\n")
            (let ((inhibit-message t)) (org-mode))
            (org-overview)
            (setq ind (clone-indirect-buffer " *perf3-ind*" nil)))
          ;; Unfold H1 in indirect buffer only; narrow indirect to H2.
          (with-current-buffer ind
            (goto-char (point-min))
            (org-fold-show-entry)
            (search-forward "Body1")
            (should-not (org-fold-folded-p (match-beginning 0)))
            (search-forward "* H2")
            (narrow-to-region (line-beginning-position) (point-max))
            (search-forward "Body2")
            (should (org-fold-folded-p (match-beginning 0))))
          ;; Base buffer still has H1 folded; edit in base inside H1 and H2.
          (with-current-buffer base
            (goto-char (point-min))
            (search-forward "Body1")
            (should (org-fold-folded-p (match-beginning 0)))
            ;; Insert at H1 (outside indirect buffer narrowing) must not error.
            (goto-char (point-min))
            (insert " ")
            (delete-char -1)
            ;; Break H2 heading in base -> reveals H2 in indirect buffer too!
            (search-forward "* H2")
            (goto-char (line-beginning-position))
            (delete-char 1)
            (org-fold-core--process-delayed))
          (with-current-buffer ind
            (goto-char (point-min))
            (search-forward "Body2")
            (should-not (org-fold-folded-p (match-beginning 0)))))
      (when (buffer-live-p ind) (kill-buffer ind))
      (when (buffer-live-p base) (kill-buffer base)))))

(ert-deftest perf3-fold-indirect-buffers-both-styles ()
  "Indirect buffers maintain independent folds and handle narrowed edits."
  (perf3-test--indirect-buffer-check 'overlays)
  (perf3-test--indirect-buffer-check 'text-properties))

(ert-deftest perf3-fold-get-folding-spec-markers-and-cache-invalidation ()
  "Test `org-fold-core-get-folding-spec' with markers, aliases, and dynamic `:fragile'."
  (let ((org-fold-core-style 'text-properties))
    (with-temp-buffer
      (insert "* H\nBody\n")
      (let ((inhibit-message t)) (org-mode))
      (org-overview)
      (let ((mk (save-excursion (goto-char (point-min))
                                (search-forward "Body")
                                (copy-marker (match-beginning 0)))))
        (should (eq (org-fold-core-get-folding-spec 'headline mk) 'org-fold-outline))
        (should (equal (org-fold-core-get-folding-spec 'all mk) '(org-fold-outline)))
        ;; Cross-buffer marker query works identically.
        (with-temp-buffer
          (should (eq (org-fold-core-get-folding-spec 'headline mk) 'org-fold-outline))))
      ;; Dynamically adding a custom :fragile spec invalidates cache immediately.
      (let ((called nil))
        (org-fold-core-add-folding-spec
         'perf3-dyn `((:fragile . ,(lambda (_ _) (setq called t) t))))
        (org-fold-core-region 1 3 t 'perf3-dyn)
        (goto-char 2)
        (insert "x")
        (should called)))))

(defun perf3-test--narrowed-pom-widening-check (style)
  "Verify `org-fold-core-get-folding-spec' widens for integer `pom' in STYLE."
  (let ((org-fold-core-style style))
    (with-temp-buffer
      (insert "* A\nbody a\n* B\nbody b\n")
      (let ((inhibit-message t)) (org-mode))
      (goto-char (point-min))
      (org-fold-hide-subtree)
      (search-forward "* B")
      (narrow-to-region (line-beginning-position) (point-max))
      (should (eq (org-fold-folded-p 6) 'org-fold-outline))
      (should (eq (org-fold-core-get-folding-spec 'headline 6) 'org-fold-outline)))))

(ert-deftest perf3-fold-get-folding-spec-narrowed-and-element-pom ()
  "Lookup widens for integer `pom' in both styles and accepts Org element nodes."
  (perf3-test--narrowed-pom-widening-check 'overlays)
  (perf3-test--narrowed-pom-widening-check 'text-properties)
  (let ((org-fold-core-style 'text-properties))
    (with-temp-buffer
      (insert "* A\nbody a\n* B\nbody b\n")
      (let ((inhibit-message t)) (org-mode))
      (goto-char (point-min))
      (org-fold-hide-subtree)
      (let ((para (save-excursion (goto-char 5) (org-element-at-point))))
        (should (eq (org-fold-core-get-folding-spec 'headline para) 'org-fold-outline))
        (search-forward "* B")
        (narrow-to-region (line-beginning-position) (point-max))
        (should (eq (org-fold-core-get-folding-spec 'headline para) 'org-fold-outline))))))

(ert-deftest perf3-fold-narrowed-indirect-base-insert-preserves-fold ()
  "Inserting in unfolded base inside a folded region of narrowed indirect keeps it folded."
  (let ((org-fold-core-style 'text-properties)
        (base (generate-new-buffer " *perf3-r1-base*"))
        ind)
    (unwind-protect
        (progn
          (with-current-buffer base
            (insert "* A\nbody a\n* B\nbody b\n")
            (let ((inhibit-message t)) (org-mode))
            (goto-char (point-min))
            (org-fold-hide-subtree)
            (search-forward "* B")
            (beginning-of-line)
            (setq ind (clone-indirect-buffer " *perf3-r1-ind*" nil))
            (with-current-buffer ind
              (narrow-to-region (point) (point-max)))
            (org-fold-show-all)
            (goto-char 7)
            (insert "X"))
          (with-current-buffer ind
            (should (eq (save-restriction
                          (widen)
                          (org-fold-folded-p 7 'headline))
                        'org-fold-outline))))
      (when (buffer-live-p ind) (kill-buffer ind))
      (when (buffer-live-p base) (kill-buffer base)))))

;;;; 3. Org font-lock emphasis, links, and meta-lines parity

(ert-deftest perf3-font-lock-emphasis-edge-cases ()
  "Emphasis handles nested markup, headlines, tables, paragraphs, and hidden markers."
  (let ((s (perf3-test--fontify-string
            (concat "* Head ~code~ *bold*\n"
                    "Plain *bold /italic/ bold* =verb= _under_ +strike+\n"
                    "| *cell1 | cell2* |\n"
                    "|---+---|\n"
                    "*para1\n\npara2*\n"))))
    ;; Code inside headline prepends org-code onto org-level-1.
    (let ((f (get-text-property (string-search "code" s) 'face s)))
      (should (memq 'org-code f))
      (should (memq 'org-level-1 f)))
    ;; Nested italic inside bold has both italic and bold.
    (let ((f (get-text-property (string-search "italic" s) 'face s)))
      (should (memq 'italic f))
      (should (memq 'bold f)))
    ;; Verbatim has org-verbatim.
    (should (memq 'org-verbatim
                  (get-text-property (string-search "verb" s) 'face s)))
    ;; Table cell boundary blocks bold across |.
    (should-not (memq 'bold
                      (let ((f (get-text-property (string-search "cell1" s) 'face s)))
                        (if (listp f) f (list f)))))
    ;; Table hline is not strike-through.
    (should-not (memq '(:strike-through t)
                      (let ((f (get-text-property (string-search "---+" s) 'face s)))
                        (if (listp f) f (list f)))))
    ;; Paragraph boundary blocks bold across blank line.
    (should-not (memq 'bold
                      (let ((f (get-text-property (string-search "para1" s) 'face s)))
                        (if (listp f) f (list f))))))
  ;; Hidden emphasis markers.
  (let ((org-hide-emphasis-markers t))
    (let ((s (perf3-test--fontify-string "Hello *world*!\n")))
      (should (eq (get-text-property (string-search "*world*" s) 'invisible s) t))
      (should-not (get-text-property (string-search "world" s) 'invisible s))
      (should (eq (get-text-property (+ (string-search "world*" s) 5) 'invisible s) t)))))

(ert-deftest perf3-font-lock-links-all-styles-and-abbrevs ()
  "Plain, angle, bracket, abbrev, file, coderef, custom-id, and fuzzy links match GNU."
  (let ((s (perf3-test--fontify-string
            (concat "#+LINK: doc https://orgmode.org/doc/%s\n"
                    "Plain https://example.com/a and <https://example.com/b>\n"
                    "Bracket [[https://example.com/c][Desc]] and [[doc:foo][Doc]]\n"
                    "Special [[#cid][C]] [[(cref)][R]] [[My Fuzzy][F]] [[file:/tmp/x.org::*H][X]]\n"
                    "* Headline :notlink:tag:\n"))))
    (should (equal (get-text-property (string-search "https://example.com/a" s) 'help-echo s)
                   "LINK: https://example.com/a"))
    (should (equal (get-text-property (string-search "https://example.com/b" s) 'help-echo s)
                   "LINK: https://example.com/b"))
    (should (equal (get-text-property (string-search "Desc" s) 'help-echo s)
                   "LINK: https://example.com/c"))
    (should (equal (get-text-property (string-search "Doc" s) 'help-echo s)
                   "LINK: https://orgmode.org/doc/foo"))
    (should (equal (get-text-property (string-search "][C]" s) 'help-echo s)
                   "LINK: #cid"))
    (should (equal (get-text-property (string-search "][R]" s) 'help-echo s)
                   "LINK: (cref)"))
    (should (equal (get-text-property (string-search "][F]" s) 'help-echo s)
                   "LINK: My Fuzzy"))
    (should (equal (get-text-property (string-search "][X]" s) 'help-echo s)
                   "LINK: file:/tmp/x.org::*H"))
    ;; Hidden prefix in descriptive bracket link.
    (should (eq (get-text-property (string-search "[[https://example.com/c]" s) 'invisible s)
                'org-link))
    (should-not (get-text-property (string-search "Desc" s) 'invisible s))))

(ert-deftest perf3-font-lock-activate-links-match-data-contract ()
  "`org-activate-links' preserves match-data `(match-end 0)' for `org-agenda' loops."
  (with-temp-buffer
    (insert "A [[https://example.com/1][one]] and [[https://example.com/2][two]]\n")
    (let ((inhibit-message t)) (org-mode))
    (goto-char (point-min))
    (let ((ends nil))
      (while (org-activate-links (point-max))
        (push (match-end 0) ends)
        (goto-char (match-end 0)))
      (should (= (length ends) 2)))))

(ert-deftest perf3-font-lock-file-link-abbrev-function-called-once ()
  "Link abbrev expanding to `file:' via function or `%(fn)' runs exactly once."
  (let ((calls 0))
    (cl-letf (((symbol-function 'perf3-test--file-abbrev)
               (lambda (tag)
                 (cl-incf calls)
                 (format "file:/tmp/%s.org" tag))))
      (with-temp-buffer
        (let ((org-link-abbrev-alist '(("doc" . perf3-test--file-abbrev))))
          (insert "[[doc:x][X]]\n")
          (let ((inhibit-message t))
            (org-mode)
            (font-lock-ensure))
          (should (= calls 1))
          (should (equal (get-text-property (point-min) 'help-echo)
                         "LINK: file:/tmp/x.org"))))
      (put 'perf3-test--file-abbrev 'org-link-abbrev-safe t)
      (unwind-protect
          (with-temp-buffer
            (setq calls 0)
            (let ((org-link-abbrev-alist '(("doc2" . "%(perf3-test--file-abbrev)"))))
              (insert "[[doc2:y][Y]]\n")
              (let ((inhibit-message t))
                (org-mode)
                (font-lock-ensure))
              (should (= calls 1))
              (should (equal (get-text-property (point-min) 'help-echo)
                             "LINK: file:/tmp/y.org"))))
        (put 'perf3-test--file-abbrev 'org-link-abbrev-safe nil)))))

(provide 'perf3-org-fold-src-fontlock-tests)
;;; perf3-org-fold-src-fontlock-tests.el ends here
