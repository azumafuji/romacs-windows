;;; org-agenda-edit-after-read.el --- scaling probe  -*- lexical-binding: t -*-

;; Editing prose inside the first heading of an N-heading Org agenda file
;; and querying the last heading after `org-agenda-get-deadlines' and
;; `org-agenda-get-scheduled': native read-only cache-map keeps
;; `org-element--cache-size' at 0, so each edit+query stays O(log N)
;; instead of linearly shifting N AVL nodes.
(defvar date)
(scaling-probe org-agenda-edit-after-read :n 500 :k 4 :budget 0.25
  :setup (progn
           (require 'org)
           (require 'org-agenda)
           (let ((file (make-temp-file "scaling-org-agenda-" nil ".org")))
             (with-temp-file file
               (insert "#+title: Scaling\n")
               (dotimes (i n)
                 (insert (format "* TODO Heading %d :tag%d:\n" i (mod i 8)))
                 (if (memq i (list 0 (/ n 4) (/ n 2) (/ (* 3 n) 4)))
                     (insert "DEADLINE: <2026-12-17 Thu> SCHEDULED: <2026-12-17 Thu>\n")
                   (insert "DEADLINE: <2027-06-15 Tue> SCHEDULED: <2027-06-15 Tue>\n"))
                 (insert (format "Body line %d.\n" i))))
             (let ((buf (find-file-noselect file)))
               (with-current-buffer buf
                 (org-mode)
                 (let ((org-agenda-buffer-name "*Org Agenda*")
                       (case-fold-search nil)
                       (date '(12 17 2026)))
                   (org-agenda-get-deadlines)
                   (org-agenda-get-scheduled))
                 (goto-char (point-min))
                 (search-forward "Body line 0")
                 (list buf file (point))))))
  :body (with-current-buffer (nth 0 it)
          (let ((pos (nth 2 it)))
            (dotimes (_ 20)
              (goto-char pos)
              (insert "x")
              (org-element-at-point (point-max))
              (goto-char pos)
              (delete-char 1)
              (org-element-at-point (point-max)))))
  :cleanup (progn
             (when (buffer-live-p (nth 0 it)) (kill-buffer (nth 0 it)))
             (when (file-exists-p (nth 1 it)) (delete-file (nth 1 it)))))
