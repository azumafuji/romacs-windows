;;; romacs-evil-defaults.el --- Ready-to-use defaults for Evil  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Configure Evil's lookup (`K') and native redo (`C-r', `:redo') while a
;; modal editing style is active, honoring user customizations and restoring
;; Romacs's changes cleanly on disable.

;;; Code:

(require 'cl-lib)
(declare-function evil-set-undo-system "evil-vars" (system))
(declare-function describe-symbol "help-fns" (symbol &optional buffer frame))
(declare-function function-called-at-point "help" ())
(declare-function thing-at-point "thingatpt" (thing &optional no-properties))
(declare-function eldoc-doc-buffer "eldoc" (&optional interactive))
(declare-function eldoc-print-current-symbol-info "eldoc" (&optional interactive))
(declare-function help-at-pt-kbd-string "help-at-pt" ())
(declare-function Man-default-man-entry "man" (&optional pos))
(declare-function man "man" (man-args))
(defvar evil-lookup-func) (defvar evil-undo-system) (defvar evil-undo-function)
(defvar evil-redo-function) (defvar describe-symbol-backends)
(defvar eldoc-documentation-functions) (defvar manual-program)

(defconst romacs-evil-defaults--lisp-modes
  '(emacs-lisp-mode lisp-data-mode inferior-emacs-lisp-mode
    debugger-mode backtrace-mode ert-results-mode))
(defvar romacs-evil-defaults--saved nil)

(defun romacs-evil-defaults--customized-p (symbol)
  (or (get symbol 'saved-value) (get symbol 'customized-value) (get symbol 'theme-value)))

(defun romacs-evil-defaults--lisp-symbol ()
  (require 'help-mode)
  (let ((ok (lambda (s)
              (and (symbolp s)
                   (cl-some (lambda (b) (funcall (nth 1 b) s)) describe-symbol-backends))))
        (sym (when-let* ((name (thing-at-point 'symbol t))) (intern-soft name))))
    (or (and (funcall ok sym) sym)
        (unless (nth 8 (syntax-ppss))
          (when-let* ((fn (function-called-at-point))) (and (funcall ok fn) fn))))))

(defun romacs-evil-defaults--try-mode-help ()
  (let ((remapped (command-remapping 'display-local-help)))
    (cond
     ((and remapped (not (memq remapped '(display-local-help eldoc-doc-buffer))))
      (call-interactively remapped) t)
     ((or (eq remapped 'eldoc-doc-buffer)
          (and (not (apply #'derived-mode-p romacs-evil-defaults--lisp-modes))
               (boundp 'eldoc-documentation-functions)
               (or (remq t eldoc-documentation-functions)
                   (default-value 'eldoc-documentation-functions))))
      (require 'eldoc)
      (if (and (eq remapped 'eldoc-doc-buffer) (ignore-errors (eldoc-doc-buffer nil)))
          (eldoc-doc-buffer t)
        (eldoc-print-current-symbol-info t))
      t)
     ((progn (require 'help-at-pt)
             (when-let* ((help (help-at-pt-kbd-string)))
               (unless (equal help "")
                 (message "%s" (substitute-command-keys help)) t)))))))

(defun romacs-evil-defaults--try-man ()
  (let ((prog (or (and (boundp 'manual-program) (stringp manual-program)
                       (car (split-string manual-program)))
                  "man")))
    (when (executable-find prog)
      (require 'man)
      (when-let* ((entry (Man-default-man-entry)) ((not (equal entry ""))))
        (man entry) t))))

(defun romacs-evil-lookup ()
  "Look up documentation for the item at point.
In Emacs Lisp modes, describe the symbol or enclosing call with
`describe-symbol'.  Otherwise use mode-specific local help or ElDoc,
then `man' with the entry at point when available, or signal a
`user-error'."
  (interactive)
  (cond
   ((and (apply #'derived-mode-p romacs-evil-defaults--lisp-modes)
         (when-let* ((sym (romacs-evil-defaults--lisp-symbol))) (describe-symbol sym) t)))
   ((romacs-evil-defaults--try-mode-help))
   ((romacs-evil-defaults--try-man))
   (t (if-let* ((target (thing-at-point 'symbol t)))
          (user-error "No documentation available for `%s'" target)
        (user-error "No symbol at point to look up")))))

(defun romacs-evil-defaults-enable ()
  "Install Romacs's lookup and native redo defaults for Evil.
Preserves user and theme customizations.  Idempotent while active."
  (unless romacs-evil-defaults--saved
    (require 'evil-vars)
    (let ((lookup (and (not (romacs-evil-defaults--customized-p 'evil-lookup-func))
                       (eq (default-value 'evil-lookup-func) 'woman)))
          (undo (and (not (romacs-evil-defaults--customized-p 'evil-undo-system))
                     (null (default-value 'evil-undo-system))
                     (eq (default-value 'evil-undo-function) 'undo)
                     (eq (default-value 'evil-redo-function) 'evil--redo-placeholder))))
      (when lookup (set-default 'evil-lookup-func #'romacs-evil-lookup))
      (when undo
        (with-temp-buffer (evil-set-undo-system 'undo-redo))
        (set-default 'evil-undo-system 'undo-redo))
      (setq romacs-evil-defaults--saved (list :active t :lookup lookup :undo undo)))))

(defun romacs-evil-defaults-disable ()
  "Restore Evil defaults changed by `romacs-evil-defaults-enable'.
Leaves any option customized since enabling untouched."
  (when-let* ((saved romacs-evil-defaults--saved))
    (setq romacs-evil-defaults--saved nil)
    (when (and (plist-get saved :lookup)
               (not (romacs-evil-defaults--customized-p 'evil-lookup-func))
               (eq (default-value 'evil-lookup-func) #'romacs-evil-lookup))
      (set-default 'evil-lookup-func 'woman))
    (when (and (plist-get saved :undo)
               (not (romacs-evil-defaults--customized-p 'evil-undo-system))
               (eq (default-value 'evil-undo-system) 'undo-redo)
               (eq (default-value 'evil-undo-function) 'undo-only)
               (eq (default-value 'evil-redo-function) 'undo-redo))
      (with-temp-buffer (evil-set-undo-system nil))
      (set-default 'evil-undo-system nil))))

(provide 'romacs-evil-defaults)
;;; romacs-evil-defaults.el ends here
