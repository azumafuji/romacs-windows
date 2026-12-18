;;; romacs-defaults-wrap-tests.el --- Long lines wrap at words by default -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
;; `romacs-defaults-mode' (lisp/romacs/session/romacs-defaults.el) wraps long
;; lines at words in every buffer, while tables and lists keep truncating
;; (ledger/divergences VM2-WRAP-DEFAULT).
(require 'ert)
(require 'romacs-defaults)
(require 'romacs-list)
(require 'tabulated-list)
(require 'ibuffer)
(require 'org)
(require 'message)
(require 'romacs-markdown-mode)
(require 'romacs-agent-log)
(require 'romacs-complete)
(require 'org-agenda)
(require 'org-colview)
(require 'dired)
(require 'image-dired)
(require 'picture)
(require 'romacs-term)

(defmacro romacs-defaults-wrap-tests--on (&rest body)
  "Run BODY with `romacs-defaults-mode' on, then as it was.
The libraries' per-user files are computed first, as a session's start
does (`romacs-defaults-start')."
  (declare (indent 0))
  `(let ((was romacs-defaults-mode))
     (mapc #'custom-reevaluate-setting romacs-defaults--session-options)
     (unwind-protect
         (progn (romacs-defaults-mode 1) ,@body)
       (unless was (romacs-defaults-mode -1)))))

(defun romacs-defaults-wrap-tests--state (mode)
  "How a fresh buffer in MODE shows long lines: (TRUNCATE WORD-WRAP VISUAL)."
  (with-temp-buffer
    (funcall mode)
    (list truncate-lines word-wrap (and visual-line-mode t))))

(ert-deftest romacs-defaults-wrap-tests-every-text-and-code-mode-wraps-at-words ()
  (romacs-defaults-wrap-tests--on
    (dolist (mode '(fundamental-mode text-mode romacs-markdown-mode org-mode message-mode
                    emacs-lisp-mode c-mode python-mode romacs-agent-log-mode))
      (should (equal (cons mode (romacs-defaults-wrap-tests--state mode))
                     (list mode nil t t))))
    (should (eq (default-value 'truncate-partial-width-windows) nil))
    (should (eq (default-value 'word-wrap) t))
    (should (eq org-startup-folded 'nofold))
    (should (eq org-startup-truncated nil))))

(ert-deftest romacs-defaults-wrap-tests-tables-and-lists-keep-truncating ()
  (romacs-defaults-wrap-tests--on
    (dolist (mode '(tabulated-list-mode romacs-list-mode ibuffer-mode))
      (should (equal (cons mode (romacs-defaults-wrap-tests--state mode))
                     (list mode t t nil))))
    (let ((candidates (romacs-complete--candidates-buffer)))
      (unwind-protect
          (with-current-buffer candidates
            (should truncate-lines)
            (should-not visual-line-mode))
        (kill-buffer candidates)))))

(ert-deftest romacs-defaults-wrap-tests-a-buffer-truncating-before-the-mode-keeps-truncating ()
  (let ((popup (generate-new-buffer " *wrap-test-popup*")))
    (unwind-protect
        (progn
          (with-current-buffer popup (setq-local truncate-lines t))
          (romacs-defaults-wrap-tests--on
            (with-current-buffer popup
              (should truncate-lines)
              (should-not visual-line-mode))))
      (kill-buffer popup))))

(ert-deftest romacs-defaults-wrap-tests-a-user-hook-truncating-a-mode-wins ()
  (let ((truncate (lambda () (setq truncate-lines t))))
    (add-hook 'prog-mode-hook truncate)
    (unwind-protect
        (romacs-defaults-wrap-tests--on
          (should (equal (romacs-defaults-wrap-tests--state 'emacs-lisp-mode) '(t t nil)))
          (should (equal (romacs-defaults-wrap-tests--state 'text-mode) '(nil t t))))
      (remove-hook 'prog-mode-hook truncate))))

(ert-deftest romacs-defaults-wrap-tests-toggle-truncate-lines-switches-one-buffer ()
  (romacs-defaults-wrap-tests--on
    (with-temp-buffer
      (text-mode)
      (toggle-truncate-lines)
      (should (equal (list truncate-lines (and visual-line-mode t)) '(t nil)))
      (toggle-truncate-lines)
      (should (equal (list truncate-lines word-wrap) '(nil t)))
      (with-temp-buffer
        (text-mode)
        (should (equal (list truncate-lines (and visual-line-mode t)) '(nil t)))))))

(ert-deftest romacs-defaults-wrap-tests-the-org-agenda-truncates-and-moves-by-lines ()
  (romacs-defaults-wrap-tests--on
    (with-temp-buffer
      (org-agenda-mode)
      (should (equal (list truncate-lines line-move-visual (and visual-line-mode t))
                     '(t nil nil))))))

(define-derived-mode romacs-defaults-wrap-tests--table-mode special-mode "Table"
  "A table mode that does not truncate its own lines.")

(ert-deftest romacs-defaults-wrap-tests-excluded-modes-truncate ()
  (romacs-defaults-wrap-tests--on
    (dolist (mode '(completion-list-mode image-dired-thumbnail-mode))
      (should (equal (cons mode (romacs-defaults-wrap-tests--state mode))
                     (list mode t t nil))))
    (let ((dired (dired-noselect temporary-file-directory)))
      (unwind-protect
          (with-current-buffer dired
            (should (equal (list truncate-lines (and visual-line-mode t)) '(t nil))))
        (kill-buffer dired)))
    ;; A mode derived from an excluded one; the option is the user's.
    (let ((romacs-wrap-excluded-modes '(special-mode)))
      (should (equal (romacs-defaults-wrap-tests--state 'romacs-defaults-wrap-tests--table-mode)
                     '(t t nil))))
    (should (equal (romacs-defaults-wrap-tests--state 'romacs-defaults-wrap-tests--table-mode)
                   '(nil t t)))))

(ert-deftest romacs-defaults-wrap-tests-picture-mode-gets-its-own-line-commands ()
  (romacs-defaults-wrap-tests--on
    (with-temp-buffer
      (text-mode)
      (picture-mode)
      (should (equal (list truncate-lines (and visual-line-mode t)) '(t nil)))
      (should (eq (key-binding (kbd "C-k")) 'picture-clear-line))
      (should (eq (key-binding (kbd "C-e")) 'picture-end-of-line))
      (picture-mode-exit)
      (should (equal (list truncate-lines (and visual-line-mode t)) '(nil t))))))

(ert-deftest romacs-defaults-wrap-tests-turn-on-visual-line-mode-is-gnus ()
  (with-temp-buffer
    (setq truncate-lines t)
    (turn-on-visual-line-mode)
    (should visual-line-mode)
    (should-not truncate-lines)))

(ert-deftest romacs-defaults-wrap-tests-org-column-view-truncates ()
  (romacs-defaults-wrap-tests--on
    (with-temp-buffer
      (switch-to-buffer (current-buffer))
      (org-mode)
      (insert "* Heading\n:PROPERTIES:\n:EFFORT: 1\n:END:\n")
      (goto-char (point-min))
      (should visual-line-mode)
      (org-columns)
      (should truncate-lines)
      (org-columns-quit)
      (should-not truncate-lines))))

(ert-deftest romacs-defaults-wrap-tests-a-terminal-truncates ()
  (with-temp-buffer
    (romacs-term--prepare default-directory)
    (should truncate-lines)))

(ert-deftest romacs-defaults-wrap-tests-the-switch-gives-gnus-truncation-back ()
  (let ((was romacs-defaults-mode))
    (mapc #'custom-reevaluate-setting romacs-defaults--session-options)
    (unwind-protect
        (progn
          (romacs-defaults-mode 1)
          (romacs-defaults-mode -1)
          (should-not global-visual-line-mode)
          (should (equal (romacs-defaults-wrap-tests--state 'text-mode) '(nil nil nil)))
          (should (eq (default-value 'truncate-partial-width-windows) 50))
          (should (eq org-startup-folded 'showeverything))
          (should (eq org-startup-truncated t)))
      (when was (romacs-defaults-mode 1)))))

;;; romacs-defaults-wrap-tests.el ends here
