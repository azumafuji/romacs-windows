;;; org-presentation-agenda-tests.el --- Agenda face ownership  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(require 'ert)
(require 'org-agenda)
(require 'org-presentation-agenda)

(ert-deftest org-presentation-agenda-keeps-default-remaps-local ()
  "Other buffers sharing a default face entry keep their own appearance."
  (let ((original (default-value 'face-remapping-alist)))
    (unwind-protect
        (progn
          (setq-default face-remapping-alist (list (list 'org-tag 'italic 'org-tag)))
          (with-temp-buffer
            (org-display--agenda t)
            (should (memq 'org-presentation-agenda-secondary
                          (alist-get 'org-tag face-remapping-alist)))
            (should (equal (default-value 'face-remapping-alist)
                           '((org-tag italic org-tag))))))
      (setq-default face-remapping-alist original))))

(ert-deftest org-presentation-agenda-finalize-and-refresh ()
  "Finalizing repeatedly and resetting the major mode keep one layer."
  (with-temp-buffer
    (let ((org-agenda-files nil)
          (org-presentation t)
          (org-agenda-finalize-hook '(org-display-refresh)))
      (org-agenda-mode)
      (face-remap-add-relative 'org-time-grid 'italic)
      (face-remap-set-base 'org-upcoming-deadline 'default)
      (face-remap-set-base 'org-priority 'romacs-ui-accent)
      (face-remap-set-base 'org-imminent-deadline 'romacs-ui-warning)
      (let ((original (copy-tree face-remapping-alist)))
        (org-agenda-finalize)
        (should (memq 'org-presentation-agenda-now
                      (alist-get 'org-agenda-date-today face-remapping-alist)))
        (should (memq 'org-presentation-agenda-secondary
                      (alist-get 'org-time-grid face-remapping-alist)))
        (let ((styled (copy-tree face-remapping-alist)))
          (org-agenda-finalize)
          (should (equal styled face-remapping-alist))
          (org-agenda-mode)
          (org-agenda-finalize)
          (should (equal styled face-remapping-alist)))
        (org-display--agenda nil)
        (should (equal original face-remapping-alist))))))

(ert-deftest org-presentation-agenda-preserves-explicit-styling ()
  "Leave another finalizer's text and remaps intact in a narrowed agenda."
  (with-temp-buffer
    (let ((org-agenda-files nil))
      (org-agenda-mode))
    (insert "Tasks\n  TODO File report :work:\n")
    (org-display--agenda t)
    (face-remap-add-relative 'org-tag 'italic)
    (add-text-properties (point-min) (1+ (point-min)) '(face bold))
    (narrow-to-region (1+ (point-min)) (point-max))
    (goto-char (point-min))
    (search-forward "File")
    (setq buffer-read-only t)
    (let ((text (buffer-string))
          (start (point-min))
          (pos (point))
          (tick (buffer-modified-tick)))
      (org-display--agenda nil)
      (should (equal '(italic org-tag) (alist-get 'org-tag face-remapping-alist)))
      (should (equal-including-properties text (buffer-string)))
      (should (= tick (buffer-modified-tick)))
      (should (= start (point-min)))
      (should (= pos (point))))))

(provide 'org-presentation-agenda-tests)
;;; org-presentation-agenda-tests.el ends here
