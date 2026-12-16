;;; org-presentation-ownership-tests.el --- Org presentation ownership  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(require 'ert)
(require 'org-agenda)
(require 'org-colview)
(require 'org-habit)
(require 'org-modern)
(require 'org-presentation)

(ert-deftest org-presentation-document-keeps-shared-defaults ()
  "Presenting a document must never restyle another buffer."
  (let ((defaults (default-value 'face-remapping-alist))
        (was org-presentation-mode)
        (expected '((org-todo italic org-todo)
                    (org-tag underline org-tag)
                    (org-priority romacs-ui-accent)
                    (org-document-title bold font-lock-keyword-face))))
    (unwind-protect
        (progn
          (org-presentation-mode -1)
          (setq-default face-remapping-alist (copy-tree expected))
          (with-temp-buffer
            (setq-local face-remapping-alist (copy-sequence face-remapping-alist))
            (let ((other (current-buffer)))
              (with-temp-buffer
                (insert "#+title: Notes\n* TODO Read :work:\n")
                (org-mode)
                (org-presentation-mode 1)
                (should (equal (assq 'org-document-title face-remapping-alist)
                               (assq 'org-document-title expected)))
                (dolist (face '(org-todo org-tag org-priority))
                  (should-not (equal (assq face face-remapping-alist)
                                     (assq face expected))))
                (should (equal (buffer-local-value 'face-remapping-alist other) expected))
                (should (equal (default-value 'face-remapping-alist) expected))
                (org-presentation-mode -1)
                (should (equal face-remapping-alist expected))
                (should (equal (buffer-local-value 'face-remapping-alist other) expected))
                (should (equal (default-value 'face-remapping-alist) expected))))))
      (setq-default face-remapping-alist defaults)
      (org-presentation-mode (if was 1 -1)))))

(defun org-presentation-ownership-tests--package-faces (remaps)
  "Check the package and user remaps in REMAPS after the handoff."
  (should (memq 'org-modern-habit (alist-get 'org-habit-ready-face remaps)))
  (should (equal '(italic org-tag) (alist-get 'org-tag remaps)))
  (dolist (face '(org-agenda-structure org-agenda-date-today org-time-grid
                  org-todo org-done org-priority))
    (should-not (assq face remaps))))

(defun org-presentation-ownership-tests--handoff (source)
  "Check the refreshed agenda and exercise remote undo against SOURCE."
  (should (memq 'org-presentation-agenda-now
                (alist-get 'org-agenda-date-today face-remapping-alist)))
  (face-remap-add-relative 'org-tag 'italic)
  (global-org-modern-mode 1)
  (org-agenda-redo t)
  (let ((refreshed (copy-tree face-remapping-alist)))
    (undo-boundary)
    (with-current-buffer source (undo-boundary))
    (goto-char (point-min))
    (search-forward "Read report")
    (org-agenda-todo "DONE")
    (should (with-current-buffer source (string-match-p "DONE Read report" (buffer-string))))
    (org-agenda-columns)
    (let ((columns org-columns-overlays)
          (undo org-agenda-undo-list))
      (should columns)
      (should undo)
      (org-agenda-filter-remove-all)
      (org-presentation-mode -1)
      (should (eq undo org-agenda-undo-list))
      (should org-agenda-columns-active)
      (should (eq columns org-columns-overlays))
      (should (eq (overlay-buffer (car columns)) (current-buffer)))
      (org-columns-quit))
    (let ((this-command 'org-agenda-undo) (last-command nil))
      (org-agenda-undo))
    (should (with-current-buffer source (string-match-p "TODO Read report" (buffer-string))))
    (org-presentation-ownership-tests--package-faces refreshed)
    (org-presentation-ownership-tests--package-faces face-remapping-alist)))

(ert-deftest org-presentation-agenda-yields-on-global-modern-refresh ()
  "An explicit package owns the refreshed agenda after local resets."
  (let* ((file (make-temp-file "org-handoff" nil ".org" "* TODO Read report :work:\n"))
         (org-agenda-files (list file))
         (org-agenda-buffer-name (generate-new-buffer-name "*Org handoff*"))
         (org-agenda-sticky nil)
         (org-agenda-finalize-hook nil)
         (org-agenda-allow-remote-undo t)
         (org-log-done nil)
         (org-modern-label-border 0.1)
         (was org-presentation-mode)
         (modern global-org-modern-mode))
    (unwind-protect
        (save-window-excursion
          (global-org-modern-mode -1)
          (org-presentation-mode 1)
          (org-todo-list)
          (with-current-buffer org-agenda-buffer-name
            (org-presentation-ownership-tests--handoff (find-buffer-visiting file))))
      (when-let* ((agenda (get-buffer org-agenda-buffer-name)))
        (kill-buffer agenda))
      (when-let* ((source (find-buffer-visiting file)))
        (with-current-buffer source (set-buffer-modified-p nil))
        (kill-buffer source))
      (delete-file file)
      (global-org-modern-mode (if modern 1 -1))
      (org-presentation-mode (if was 1 -1)))))

(provide 'org-presentation-ownership-tests)
;;; org-presentation-ownership-tests.el ends here
