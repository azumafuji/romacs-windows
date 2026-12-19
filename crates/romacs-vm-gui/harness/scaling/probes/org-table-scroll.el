;;; org-table-scroll.el --- Scroll an already fitted large table  -*- lexical-binding: t -*-

;; Move the viewport by a fixed number of rows through a table of N rows
;; after N lines of unrelated text.  Column measurement belongs to setup.
(defvar org-presentation)
(defvar org-startup-folded)
(declare-function romacs-org-table--overlay-at "org-table-display" (pos &optional window))

(scaling-probe org-table-scroll :n 512 :k 4 :budget 0.1
  :setup (progn
           (require 'org)
           (switch-to-buffer (get-buffer-create " scaling-table.org"))
           (insert (make-string n ?\n) (apply #'concat (make-list n "| 12 | row |\n")))
           (goto-char 1)
           (forward-line (+ n 32))
           (set-window-start nil (point))
           (let ((org-presentation t) (org-startup-folded 'nofold)) (org-mode))
           (unless (romacs-org-table--overlay-at (point)) (error "Unfitted table"))
           (current-buffer))
  :body (with-current-buffer it
          (forward-line 64)
          (set-window-start nil (point))
          (run-window-scroll-functions (selected-window))
          (unless (romacs-org-table--overlay-at (point)) (error "Scroll missed row"))))
