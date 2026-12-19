;;; romacs-fontify-setup-tests.el --- Fontification setup & fingerprint tests  -*- lexical-binding: t; -*-

(require 'ert)
(require 'cl-lib)
(require 'treesit)
(require 'c-ts-mode)
(require 'org)
(require 'romacs-markdown-mode)
(require 'romacs-fontify)

(defun romacs-fontify-setup-tests--stop-workers ()
  (isolate-kill-all)
  (let ((deadline (+ (float-time) 10)))
    (while (and (isolate-list) (< (float-time) deadline))
      (romacs--isolate-pump 0.1))
    (should-not (isolate-list))))

(defun romacs-fontify-setup-tests--state ()
  "Minimal worker state vector holding current buffer's fingerprint and setup."
  (let ((state (make-vector 11 nil)))
    (aset state 3 (romacs-fontify-fingerprint))
    (aset state 6 (romacs-fontify--setup))
    state))

(defun romacs-fontify-setup-tests--make-c-ts-buffer (level text)
  "Create a live `c-ts-mode' buffer fontified at LEVEL with TEXT."
  (let ((buf (generate-new-buffer "rf-setup-c-ts")))
    (with-current-buffer buf
      (insert text)
      (let ((treesit-font-lock-level level))
        (c-ts-mode))
      (setq-local treesit-font-lock-level level)
      (let ((noninteractive nil)) (font-lock-mode 1))
      (font-lock-set-defaults))
    buf))

(ert-deftest romacs-fontify-setup-treesit-level-1-vs-4-differ ()
  (let ((b1 (romacs-fontify-setup-tests--make-c-ts-buffer 1 "int f(int x) { return x + 1; }\n"))
        (b4 (romacs-fontify-setup-tests--make-c-ts-buffer 4 "int f(int x) { return x + 1; }\n"))
        (ba (romacs-fontify-setup-tests--make-c-ts-buffer '((c-ts-mode . 4) (t . 1))
                                                          "int f(int x) { return x + 1; }\n")))
    (unwind-protect
        (let ((fp1 (with-current-buffer b1 (romacs-fontify-fingerprint)))
              (fp4 (with-current-buffer b4 (romacs-fontify-fingerprint)))
              (fpa (with-current-buffer ba (romacs-fontify-fingerprint))))
          (should-not (equal fp1 fp4))
          (should (equal fp4 fpa)))
      (kill-buffer b1)
      (kill-buffer b4)
      (kill-buffer ba))))

(ert-deftest romacs-fontify-setup-compiled-query-source-normalization ()
  (let ((buf (romacs-fontify-setup-tests--make-c-ts-buffer 3 "/* c */ int x = 1;\n")))
    (unwind-protect
        (with-current-buffer buf
          (let* ((state (romacs-fontify-setup-tests--state))
                 (first (car treesit-font-lock-settings))
                 (orig-q (car first))
                 (same-q (treesit-query-compile (treesit-query-language orig-q)
                                                (treesit-query-source orig-q)))
                 (diff-q (treesit-query-compile 'c '((comment) @font-lock-warning-face))))
            (should (treesit-compiled-query-p orig-q))
            (should (treesit-compiled-query-p same-q))
            (should-not (eq orig-q same-q))
            ;; Equivalent freshly compiled query refreshes setup and stays valid.
            (setcar first same-q)
            (should (romacs-fontify--setup-current-p state))
            ;; Different compiled query source rejects even though both print identically.
            (setcar first diff-q)
            (should-not (romacs-fontify--setup-current-p state))
            ;; Restoring original query accepts again.
            (setcar first orig-q)
            (should (romacs-fontify--setup-current-p state))))
      (kill-buffer buf))))

(ert-deftest romacs-fontify-setup-in-place-feature-toggle-and-add-rules-reject ()
  (let ((buf (romacs-fontify-setup-tests--make-c-ts-buffer 2 "/* c */ int x = 1 + 2;\n")))
    (unwind-protect
        (with-current-buffer buf
          (let ((state (romacs-fontify-setup-tests--state))
                (head treesit-font-lock-settings))
            (should (romacs-fontify--setup-current-p state))
            ;; In-place feature toggle keeps list identity `eq' but must reject.
            (treesit-font-lock-recompute-features '(operator) nil)
            (should (eq head treesit-font-lock-settings))
            (should-not (romacs-fontify--setup-current-p state))
            ;; Toggling back restores validity.
            (treesit-font-lock-recompute-features nil '(operator))
            (should (romacs-fontify--setup-current-p state))
            ;; In-place rule splice after first feature must reject.
            (treesit-add-font-lock-rules
             (treesit-font-lock-rules :language 'c :feature 'extra
                                      '((identifier) @font-lock-warning-face))
             :after (nth 2 (car treesit-font-lock-settings)))
            (should (eq head treesit-font-lock-settings))
            (should-not (romacs-fontify--setup-current-p state))))
      (kill-buffer buf))))

(ert-deftest romacs-fontify-setup-range-settings-detect-changes ()
  (let ((buf (romacs-fontify-setup-tests--make-c-ts-buffer 3 "/* c */ int x = 1;\n")))
    (unwind-protect
        (with-current-buffer buf
          (setq-local treesit-range-settings
                      (treesit-range-rules
                       :embed 'c :host 'c :offset '(1 . -1)
                       '((comment) @capture)))
          (let* ((state (romacs-fontify-setup-tests--state))
                 (entry (car treesit-range-settings))
                 (orig-q (car entry))
                 (orig-off (nth 3 entry)))
            (should (romacs-fontify--setup-current-p state))
            ;; Mutate compiled range query source in place.
            (setcar entry (treesit-query-compile 'c '((identifier) @capture)))
            (should-not (romacs-fontify--setup-current-p state))
            (setcar entry orig-q)
            (should (romacs-fontify--setup-current-p state))
            ;; Mutate offset cons in place.
            (setcar orig-off 2)
            (should-not (romacs-fontify--setup-current-p state))
            (setcar orig-off 1)
            (should (romacs-fontify--setup-current-p state))
            ;; Mutate :local flag in place.
            (setf (nth 2 entry) t)
            (should-not (romacs-fontify--setup-current-p state))))
      (kill-buffer buf))))

(ert-deftest romacs-fontify-setup-syntactic-fontifier-and-ppss-table ()
  (let ((buf (generate-new-buffer "rf-setup-syn")))
    (unwind-protect
        (with-current-buffer buf
          (insert "(defun f () \"s\")\n")
          (emacs-lisp-mode)
          (let ((noninteractive nil)) (font-lock-mode 1))
          (font-lock-set-defaults)
          (let ((state (romacs-fontify-setup-tests--state))
                (orig-fn font-lock-fontify-syntactically-function))
            (should (romacs-fontify--setup-current-p state))
            (setq-local font-lock-fontify-syntactically-function (lambda (_b _e &optional _l) nil))
            (should-not (romacs-fontify--setup-current-p state))
            (setq-local font-lock-fontify-syntactically-function orig-fn)
            (should (romacs-fontify--setup-current-p state))
            (setq-local font-lock-syntactic-keywords '(("foo" 0 ".")))
            (should-not (romacs-fontify--setup-current-p state))
            (setq-local font-lock-syntactic-keywords nil)
            (should (romacs-fontify--setup-current-p state))
            (let ((tbl (copy-syntax-table (syntax-table))))
              (setq-local syntax-ppss-table tbl)
              (should-not (romacs-fontify--setup-current-p state))
              (setq state (romacs-fontify-setup-tests--state))
              (should (romacs-fontify--setup-current-p state))
              (modify-syntax-entry ?- "w" tbl)
              (should-not (romacs-fontify--setup-current-p state)))))
      (kill-buffer buf))))

(ert-deftest romacs-fontify-setup-org-todo-and-markdown-faces ()
  (let ((org-buf (generate-new-buffer "rf-setup.org"))
        (md-buf (generate-new-buffer "rf-setup.md"))
        (el-buf (generate-new-buffer "rf-setup.el")))
    (unwind-protect
        (progn
          (with-current-buffer org-buf
            (insert "* TODO Task\n* DONE Done\n")
            (org-mode)
            (let ((noninteractive nil)) (font-lock-mode 1))
            (setq-local org-todo-keyword-faces (list (cons "TODO" 'font-lock-warning-face)))
            (let ((state (romacs-fontify-setup-tests--state)))
              (should (romacs-fontify--setup-current-p state))
              (setq-local org-hide-leading-stars (not org-hide-leading-stars))
              (should-not (romacs-fontify--setup-current-p state))
              (setq-local org-hide-leading-stars (not org-hide-leading-stars))
              ;; In-place mutation of Org TODO face alist rejects.
              (setcdr (car org-todo-keyword-faces) 'font-lock-keyword-face)
              (should-not (romacs-fontify--setup-current-p state))
              (setcdr (car org-todo-keyword-faces) 'font-lock-warning-face)
              (should (romacs-fontify--setup-current-p state))))
          (with-current-buffer md-buf
            (insert "# Heading\n\n**strong**\n")
            (romacs-markdown-mode)
            (let ((noninteractive nil)) (font-lock-mode 1))
            (setq-local romacs-markdown-faces (copy-tree romacs-markdown-faces))
            (let ((state (romacs-fontify-setup-tests--state))
                  (orig (cdr (assq 'heading-1 romacs-markdown-faces))))
              (should (romacs-fontify--setup-current-p state))
              ;; In-place mutation of Markdown face map rejects.
              (setcdr (assq 'heading-1 romacs-markdown-faces) 'font-lock-warning-face)
              (should-not (romacs-fontify--setup-current-p state))
              (setcdr (assq 'heading-1 romacs-markdown-faces) orig)
              (should (romacs-fontify--setup-current-p state))))
          ;; Unrelated mode ignores Org, Markdown, and treesit globals.
          (with-current-buffer el-buf
            (insert "(defun f () 1)\n")
            (emacs-lisp-mode)
            (let ((noninteractive nil)) (font-lock-mode 1))
            (let ((state (romacs-fontify-setup-tests--state)))
              (let ((treesit-font-lock-level 1)
                    (org-todo-keyword-faces '(("TODO" . error)))
                    (romacs-markdown-faces '((heading-1 . error))))
                (should (romacs-fontify--setup-current-p state))
                (should (equal (romacs-fontify-fingerprint) (aref state 3)))))))
      (kill-buffer org-buf)
      (kill-buffer md-buf)
      (kill-buffer el-buf))))

(ert-deftest romacs-fontify-setup-hot-path-avoids-fingerprint-and-text-scan ()
  (let* ((chunk "int f(int x) { /* comment */ return x + 1; }\n")
         (large (apply #'concat (make-list 400 chunk)))
         (buf (romacs-fontify-setup-tests--make-c-ts-buffer 4 large)))
    (unwind-protect
        (with-current-buffer buf
          (let ((state (romacs-fontify-setup-tests--state))
                (fp-calls 0))
            (cl-letf (((symbol-function 'romacs-fontify-fingerprint)
                       (lambda () (cl-incf fp-calls) (aref state 3))))
              (dotimes (_ 10)
                (should (romacs-fontify--setup-current-p state)))
              (should (zerop fp-calls)))))
      (kill-buffer buf))))

(ert-deftest romacs-fontify-setup-real-worker-same-level-accepted-then-mutated-rejected ()
  (let ((isolate-boot 'source)
        (isolate-zygotes nil)
        (buf (romacs-fontify-setup-tests--make-c-ts-buffer
              4 "/* doc */\nint add(int a, int b) { return a + b; }\n")))
    (unwind-protect
        (with-current-buffer buf
          (let* ((token (setq romacs-fontify--tokens (1+ romacs-fontify--tokens)))
                 (snapshot (buffer-snapshot))
                 (state (romacs-fontify--new-state token snapshot nil))
                 (future (isolate-spawn romacs-fontify--job snapshot token romacs-fontify--block 1
                                        :require '(c-ts-mode)
                                        :bindings '((treesit-font-lock-level . 4)))))
            (setq romacs-fontify--state state)
            (puthash token buf romacs-fontify--jobs)
            (let ((done (isolate-await future 60)))
              (romacs--isolate-pump 0.2)
              (should (equal (nth 1 done) (romacs-fontify-fingerprint)))
              (should-not romacs-fontify--refused)
              (let ((blocks (romacs-fontify--covering (point-min) (point-max))))
                (should blocks)
                (romacs-fontify--apply (point-min) (point-max) blocks)
                (should (text-property-any (point-min) (point-max) 'face 'font-lock-function-name-face))))
            ;; Runtime in-place feature toggle invalidates and refuses cached blocks.
            (treesit-font-lock-recompute-features nil '(comment))
            (should-not (romacs-fontify--setup-current-p romacs-fontify--state))
            (should-not (romacs-fontify--covering (point-min) (point-max)))
            (should romacs-fontify--refused)))
      (with-current-buffer buf (romacs-fontify--drop))
      (kill-buffer buf)
      (romacs-fontify-setup-tests--stop-workers))))

(ert-deftest romacs-fontify-setup-real-worker-level-mismatch-refused ()
  (let ((isolate-boot 'source)
        (isolate-zygotes nil)
        (buf (romacs-fontify-setup-tests--make-c-ts-buffer
              4 "/* doc */\nint add(int a, int b) { return a + b; }\n")))
    (unwind-protect
        (with-current-buffer buf
          (let* ((token (setq romacs-fontify--tokens (1+ romacs-fontify--tokens)))
                 (snapshot (buffer-snapshot))
                 (state (romacs-fontify--new-state token snapshot nil))
                 (future (isolate-spawn romacs-fontify--job snapshot token romacs-fontify--block 1
                                        :require '(c-ts-mode)
                                        :bindings '((treesit-font-lock-level . 1)))))
            (setq romacs-fontify--state state)
            (puthash token buf romacs-fontify--jobs)
            (let ((done (isolate-await future 60)))
              (romacs--isolate-pump 0.2)
              (should-not (equal (nth 1 done) (romacs-fontify-fingerprint)))
              (should romacs-fontify--refused)
              (should-not (romacs-fontify--covering (point-min) (point-max))))))
      (with-current-buffer buf (romacs-fontify--drop))
      (kill-buffer buf)
      (romacs-fontify-setup-tests--stop-workers))))

(provide 'romacs-fontify-setup-tests)
;;; romacs-fontify-setup-tests.el ends here
