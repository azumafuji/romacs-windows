;;; romacs-org-keys-tests.el --- Tests for Org keys and the Org mode menu  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(require 'cl-lib)
(require 'ert)
(require 'flyspell)
(require 'org)
(require 'romacs-mode-menu)
(require 'romacs-menus-editing)

(defvar org-display--active)

(defun romacs-org-keys-tests--annotated-commands ()
  "Return every command annotated on `org-mode-map'."
  (let (commands)
    (dolist (row (keymap-popup--collect-descriptions org-mode-map))
      (dolist (group row)
        (dolist (entry (plist-get group :entries))
          (when-let* ((command (plist-get entry :command)))
            (push command commands)))))
    (nreverse commands)))

(defun romacs-org-keys-tests--resolved ()
  "Return (COMMAND . KEY) pairs the Org popup shows in this buffer."
  (let (pairs)
    (dolist (row (keymap-popup--resolve-descriptions
                  (keymap-popup--collect-descriptions org-mode-map) org-mode-map))
      (dolist (group row)
        (dolist (entry (plist-get group :entries))
          (push (cons (plist-get entry :command) (plist-get entry :key)) pairs))))
    (nreverse pairs)))

(defun romacs-org-keys-tests--render ()
  "Return the Org popup body as rendered in this buffer."
  (let ((rows (keymap-popup--resolve-descriptions
               (keymap-popup--collect-descriptions org-mode-map) org-mode-map)))
    (string-join (apply #'append (apply #'append (keymap-popup--rows-to-columns rows nil)))
                 "\n")))

(ert-deftest romacs-org-keys-ctrl-comma-left-to-flyspell ()
  (should-not (keymap-lookup org-mode-map "C-,"))
  (should (eq (keymap-lookup org-mode-map "C-'") #'org-cycle-agenda-files))
  (with-temp-buffer
    (org-mode)
    (should (eq (key-binding (kbd "C-'")) #'org-cycle-agenda-files))
    (setq-local flyspell-mode t)
    (should (eq (key-binding (kbd "C-,")) #'flyspell-goto-next-error))))

(ert-deftest romacs-org-keys-table-toggle-raw-is-bound ()
  (should (eq (keymap-lookup org-mode-map "C-c C-x |") #'romacs-org-table-toggle-raw))
  (should (commandp #'romacs-org-table-toggle-raw))
  (with-temp-buffer
    (org-mode)
    (should (eq (key-binding (kbd "C-c C-x |")) #'romacs-org-table-toggle-raw))))

(ert-deftest romacs-org-keys-every-menu-command-has-an-org-binding ()
  (let ((commands (romacs-org-keys-tests--annotated-commands)))
    (dolist (command '(romacs-org-table-toggle-raw org-insert-structure-template
                       org-toggle-checkbox org-latex-preview org-link-preview))
      (should (memq command commands)))
    (dolist (command commands)
      (should (commandp command))
      (should (where-is-internal command (list org-mode-map) t)))))

(ert-deftest romacs-org-keys-menu-shows-every-entry-with-a-live-key ()
  (with-temp-buffer
    (let (opened)
      (org-mode)
      (cl-letf (((symbol-function 'keymap-popup) (lambda (map) (setq opened map))))
        (romacs-mode-menu))
      (should (eq opened org-mode-map))
      (insert "| name | value |\n")
      (goto-char (+ (point-min) 3))
      (setq-local org-display--active t
                  flyspell-mode t)
      (let ((pairs (romacs-org-keys-tests--resolved)))
        (should (equal (mapcar #'car pairs) (romacs-org-keys-tests--annotated-commands)))
        (pcase-dolist (`(,command . ,key) pairs)
          (should (stringp key))
          (should (eq (key-binding (kbd key)) command))))
      (should (string-search "Toggle raw table" (romacs-org-keys-tests--render)))
      (setq-local org-display--active nil)
      (should-not (string-search "Toggle raw table" (romacs-org-keys-tests--render)))
      (should (string-search "Show table field" (romacs-org-keys-tests--render)))
      (goto-char (point-max))
      (should-not (string-search "Show table field" (romacs-org-keys-tests--render))))))

(ert-deftest romacs-org-keys-checkbox-only-where-it-applies ()
  (with-temp-buffer
    (org-mode)
    (insert "* Heading\nPlain prose.\n- item\n")
    (dolist (spec '(("Plain prose" . nil) ("Heading" . t) ("item" . t)))
      (goto-char (point-min))
      (search-forward (car spec))
      (should (eq (cdr spec)
                  (and (string-search "Toggle checkbox" (romacs-org-keys-tests--render)) t))))
    (goto-char (point-min))
    (search-forward "Plain")
    (transient-mark-mode 1)
    (push-mark (line-beginning-position) t t)
    (should (string-search "Toggle checkbox" (romacs-org-keys-tests--render)))))

(provide 'romacs-org-keys-tests)
;;; romacs-org-keys-tests.el ends here
