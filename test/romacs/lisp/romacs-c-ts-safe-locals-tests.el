;;; romacs-c-ts-safe-locals-tests.el --- Safe local CC Mode noise macros -*- lexical-binding: t; -*-

(require 'ert)
(require 'cl-lib)

(defvar c-mode-hook)
(defvar c-ts-indent-offset)
(defvar c-basic-offset)

(ert-deftest romacs-c-ts-legacy-offset-without-cc-vars ()
  (should-not (featurep 'cc-vars))
  (let ((before (bound-and-true-p c-basic-offset))
        (c-mode-hook (list (lambda () (setq c-basic-offset 4)))))
    (with-temp-buffer
      (c-mode)
      (should (local-variable-p 'c-basic-offset))
      (should (= c-ts-indent-offset 4)))
    (should (equal before (bound-and-true-p c-basic-offset))))
  (should-not (featurep 'cc-vars)))

(ert-deftest romacs-c-noise-macro-safe-local-variable-without-cc-vars ()
  "CC Mode noise-macro vars are safe without loading `cc-vars'."
  (should-not (featurep 'cc-vars))
  (dolist (sym '(c-noise-macro-names c-noise-macro-with-parens-names))
    (should (safe-local-variable-p sym '("INLINE" "UNINIT")))
    (should (safe-local-variable-p sym "INLINE"))
    (should (safe-local-variable-p sym nil))
    (should-not (safe-local-variable-p sym '(123)))
    (should-not (safe-local-variable-p sym '("INLINE" 123)))
    (should-not (safe-local-variable-p sym '("INLINE" . "UNINIT")))
    (should-not (safe-local-variable-p sym 123)))
  (should-not (featurep 'cc-vars)))

(ert-deftest romacs-c-ts-mode-dir-locals-noise-macros-no-confirm ()
  "Visiting a C file applies `c-mode' noise-macro dir-locals without prompting."
  (let ((dir (make-temp-file "romacs-c-safe-locals-" t))
        (buf nil))
    (unwind-protect
        (let ((dir-locals (expand-file-name ".dir-locals.el" dir))
              (c-file (expand-file-name "sample.c" dir))
              (enable-local-variables t)
              (dir-locals-directory-cache nil)
              (dir-locals-class-alist nil)
              (confirm-called nil))
          (with-temp-file dir-locals
            (insert "((c-mode . ((c-noise-macro-names \"INLINE\" \"UNINIT\")\n"
                    "            (c-noise-macro-with-parens-names \"ARG_NONNULL\"))))\n"))
          (with-temp-file c-file
            (insert "int main(void) { return 0; }\n"))
          (cl-letf (((symbol-function 'hack-local-variables-confirm)
                     (lambda (&rest args)
                       (setq confirm-called args)
                       nil)))
            (setq buf (find-file-noselect c-file)))
          (with-current-buffer buf
            (should (eq major-mode 'c-ts-mode))
            (should-not confirm-called)
            (should (equal (buffer-local-value 'c-noise-macro-names buf)
                           '("INLINE" "UNINIT")))
            (should (equal (buffer-local-value 'c-noise-macro-with-parens-names buf)
                           '("ARG_NONNULL")))
            (should-not (featurep 'cc-vars))))
      (when (buffer-live-p buf)
        (kill-buffer buf))
      (delete-directory dir t))))

;;; romacs-c-ts-safe-locals-tests.el ends here
