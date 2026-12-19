;;; romacs-delete-selection-tests.el --- Command dispatch with a region -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(require 'ert)
(unless (fboundp 'romacs-delete-selection-before-command)
  (load "romacs-editing"))

(ert-deftest romacs-delete-selection-drag-motion ()
  "A mouse motion closure can extend an active selection repeatedly."
  (with-temp-buffer
    (let ((transient-mark-mode t)
          (delete-selection-mode t)
          (this-command (lambda () (interactive) (forward-char 1))))
      (insert "abcd")
      (goto-char 2)
      (set-mark 1)
      (should (use-region-p))
      (romacs--command-execute)
      (romacs--command-execute)
      (should (use-region-p))
      (should (equal (list (mark) (point) (buffer-string)) '(1 4 "abcd"))))))

(ert-deftest romacs-delete-selection-named-delete ()
  "A named delete command still removes just the selected text."
  (with-temp-buffer
    (let ((transient-mark-mode t)
          (delete-selection-mode t)
          (this-command 'delete-char))
      (insert "abcd")
      (goto-char 3)
      (set-mark 1)
      (romacs--command-execute)
      (should (equal (buffer-string) "cd"))
      (should-not mark-active))))

(provide 'romacs-delete-selection-tests)
;;; romacs-delete-selection-tests.el ends here
