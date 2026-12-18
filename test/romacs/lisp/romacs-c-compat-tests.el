;;; romacs-c-compat-tests.el --- CC Mode compatibility in C/C++ tree-sitter modes -*- lexical-binding: t; -*-

(require 'ert)
(require 'cl-lib)

(defconst romacs-c-compat-tests--sample
  "int\nfoo (void)\n{\nreturn 1;\n}\n"
  "Single-function C snippet for compatibility dispatch checks.")

(defconst romacs-c-compat-tests--two-defuns
  "int\nfoo (void)\n{\n  return 1;\n}\n\nint\nbar (void)\n{\n  return 2;\n}\n"
  "Two-function C snippet for defun navigation checks.")

(ert-deftest romacs-c-compat-aliases-stay-tree-sitter ()
  "C and C++ legacy mode names remain aliases to their tree-sitter modes."
  (require 'cc-mode)
  (require 'c-ts-mode)
  (should (eq (symbol-function 'c-mode) #'c-ts-mode))
  (should (eq (symbol-function 'c++-mode) #'c++-ts-mode))
  (should (eq (symbol-function 'c-or-c++-mode) #'c-or-c++-ts-mode)))

(ert-deftest romacs-c-compat-explicit-cc-commands-in-c-mode ()
  "Explicit CC commands dispatch cleanly to tree-sitter in `c-mode'."
  (require 'cc-mode)
  (with-temp-buffer
    (insert romacs-c-compat-tests--sample)
    (c-mode)
    (should (eq major-mode 'c-ts-mode))
    (should (derived-mode-p 'c-mode))
    (should-not c-buffer-is-cc-mode)
    (goto-char (point-max))
    (should (eq (c-beginning-of-defun 1) t))
    (should (= (point) 1))
    (goto-char (point-min))
    (search-forward "return")
    (should (= (c-indent-line) 2))
    (should (= (current-indentation) 2))
    (should (= (c-indent-line) 0))
    (beginning-of-line)
    (insert "    ")
    (should (= (c-indent-line) -4))
    (should (= (current-indentation) 2))))

(ert-deftest romacs-c-compat-end-and-multi-defun-navigation ()
  "`c-beginning-of-defun' and `c-end-of-defun' handle counts and boundaries."
  (require 'cc-mode)
  (with-temp-buffer
    (insert romacs-c-compat-tests--two-defuns)
    (c-mode)
    (goto-char (point-max))
    (should (c-beginning-of-defun 1))
    (should (looking-at-p "int\nbar"))
    (should (c-beginning-of-defun 1))
    (should (= (point) (point-min)))
    (should-not (c-beginning-of-defun 1))
    (should (c-end-of-defun 1))
    (should (looking-at-p "\nint\nbar"))
    (should (c-end-of-defun 1))
    (should (= (point) (point-max)))
    (should-not (c-end-of-defun 1))
    (should (c-end-of-defun -1))
    (should (looking-at-p "\nint\nbar"))))

(ert-deftest romacs-c-compat-preserves-objc-mode ()
  "`objc-mode' remains on CC Mode for commands and styles."
  (require 'cc-mode)
  (with-temp-buffer
    (insert "int\nfoo (void)\n{\nreturn 1;\n}\n")
    (objc-mode)
    (should (eq major-mode 'objc-mode))
    (should (eq c-buffer-is-cc-mode 'objc-mode))
    (should-not (c-ts-compat-buffer-p))
    (goto-char (point-max))
    (should (eq (c-beginning-of-defun 1) t))
    (should (= (point) 1))
    (should (eq (c-end-of-defun 1) t))
    (should (= (point) (point-max)))
    (goto-char (point-min))
    (search-forward "return")
    (let ((delta (c-indent-line)))
      (should (> delta 0))
      (should (= (current-indentation) delta)))
    (c-set-style "linux")
    (should (equal c-indentation-style "linux"))
    (should (= c-basic-offset 8))))

(ert-deftest romacs-c-compat-set-and-add-style-in-c-and-cpp ()
  "`c-set-style' and `c-add-style' translate offset, style and safe buffer vars."
  (require 'cc-mode)
  (let ((c-style-alist (copy-alist c-style-alist)))
    (with-temp-buffer
      (insert "int\nfoo (void)\n{\nif (1)\n{\nreturn 1;\n}\n}\n")
      (c-mode)
      (c-set-style "linux")
      (should (equal c-indentation-style "linux"))
      (should (eq c-ts-mode-indent-style 'linux))
      (should (= c-ts-indent-offset 8))
      (should (= c-basic-offset 8))
      (should indent-tabs-mode)
      (goto-char (point-min))
      (search-forward "if (1)")
      (should (= (c-indent-line) 8))
      (should (= (current-indentation) 8)))
    (with-temp-buffer
      (insert "namespace a {\nint\nfoo()\n{\nif (1)\n{\nreturn 1;\n}\n}\n}\n")
      (c++-mode)
      (c-add-style
       "SampleTwoSpace"
       '((c-basic-offset . 2)
         (indent-tabs-mode . nil)
         (fill-column . 80)
         (c-offsets-alist . ((substatement-open . 0)
                             (innamespace . 0)
                             (arglist-cont-nonempty . nonexistent-lineup-fn))))
       t)
      (should (equal c-indentation-style "sampletwospace"))
      (should (eq c-ts-mode-indent-style 'bsd))
      (should (= c-ts-indent-offset 2))
      (should (= c-basic-offset 2))
      (should-not indent-tabs-mode)
      (should (= fill-column 80))
      (goto-char (point-min))
      (search-forward "if (1)")
      (c-indent-line)
      (should (= (current-indentation) 2))
      (forward-line 1)
      (c-indent-line)
      (should (= (current-indentation) 2))
      (forward-line 1)
      (c-indent-line)
      (should (= (current-indentation) 4)))
    (with-temp-buffer
      (insert romacs-c-compat-tests--sample)
      (c-mode)
      (c-add-style "DerivedLinux4" '("linux" (c-basic-offset . 4)) t)
      (should (eq c-ts-mode-indent-style 'linux))
      (should (= c-ts-indent-offset 4))
      (should indent-tabs-mode)
      (goto-char (point-min))
      (search-forward "return")
      (should (= (c-indent-line) 4))
      (should (= (current-indentation) 4)))))

(ert-deftest romacs-c-compat-style-tab-width-dont-override-and-errors ()
  "Style resolution handles `tab-width', `dont-override', cycles and non-C buffers."
  (require 'cc-mode)
  (let ((c-style-alist (copy-alist c-style-alist)))
    (with-temp-buffer
      (c-mode)
      (c-add-style "TabWidthFour" '((tab-width . 4) (c-basic-offset . tab-width)) t)
      (should (= tab-width 4))
      (should (= c-ts-indent-offset 4))
      (setq-local c-ts-indent-offset 3)
      (c-set-style "linux" t)
      (should (= c-ts-indent-offset 3)))
    (let ((cycle-alist '(("a" "b" (c-basic-offset . 2))
                         ("b" "a" (c-basic-offset . 4)))))
      (should-not (c-ts-compat--native-style-for "a" cycle-alist))
      (should-not (c-ts-compat--native-style-for "missing" cycle-alist)))
    (with-temp-buffer
      (fundamental-mode)
      (should-error (c-set-style "gnu")))))

(ert-deftest romacs-c-compat-legacy-hooks-and-basic-offset-sync ()
  "Legacy hooks run in order without duplication and sync buffer-local `c-basic-offset'."
  (require 'cc-mode)
  (let ((c-style-alist (copy-alist c-style-alist))
        (ran nil))
    (let ((c-mode-common-hook
           (list (lambda ()
                   (push 'common ran)
                   (c-add-style "HookStyle" '((c-basic-offset . 3)) t))))
          (c-mode-hook
           (list (lambda () (push 'c-mode ran))))
          (c++-mode-hook
           (list (lambda ()
                   (push 'c++-mode ran)
                   (setq-local c-basic-offset 5)))))
      (with-temp-buffer
        (insert romacs-c-compat-tests--sample)
        (c-mode)
        (should (equal (nreverse ran) '(common c-mode)))
        (should (= c-ts-indent-offset 3))
        (goto-char (point-min))
        (search-forward "return")
        (should (= (c-indent-line) 3)))
      (setq ran nil)
      (with-temp-buffer
        (insert romacs-c-compat-tests--sample)
        (c++-mode)
        (should (equal (nreverse ran) '(common c++-mode)))
        (should (= c-ts-indent-offset 5))))
    ;; Explicit `c-ts-indent-offset' beats `c-basic-offset' set in hooks.
    (let ((c-mode-hook (list (lambda ()
                               (setq-local c-basic-offset 6)
                               (setq-local c-ts-indent-offset 2)))))
      (with-temp-buffer
        (c-mode)
        (should (= c-ts-indent-offset 2))))
    ;; When `romacs-ts-modes-run-legacy-hooks' is present, `c-mode-hook' runs once.
    (let* ((count 0)
           (c-mode-hook (list (lambda () (cl-incf count))))
           (c-mode-common-hook nil)
           (c-ts-mode-hook
            (append (remq 'romacs-ts-modes-run-legacy-hooks c-ts-mode-hook)
                    '(romacs-ts-modes-run-legacy-hooks))))
      (cl-letf (((symbol-function 'romacs-ts-modes-run-legacy-hooks)
                 (lambda () (run-hooks 'c-mode-hook))))
        (with-temp-buffer
          (c-mode)
          (should (= count 1)))))))

;;; romacs-c-compat-tests.el ends here
