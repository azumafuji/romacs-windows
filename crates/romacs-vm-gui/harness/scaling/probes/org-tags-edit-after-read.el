;;; org-tags-edit-after-read.el --- scaling probe  -*- lexical-binding: t -*-

;; Editing prose inside the first heading of an N-heading Org buffer and
;; querying the last heading after calling `org-get-buffer-tags': native
;; read-only cache-map keeps `org-element--cache-size' at 0, so each
;; edit+query stays O(log N) instead of linearly shifting N AVL nodes.
(scaling-probe org-tags-edit-after-read :n 500 :k 4 :budget 0.25
  :setup (progn
           (require 'org)
           (with-current-buffer (get-buffer-create " scaling-org-tags")
             (erase-buffer)
             (insert "#+title: Scaling\n")
             (dotimes (i n)
               (insert (format "* Heading %d :tag%d:\nBody line %d.\n" i (mod i 8) i)))
             (org-mode)
             (org-get-buffer-tags)
             (goto-char (point-min))
             (search-forward "Body line 0")
             (cons (current-buffer) (point))))
  :body (with-current-buffer (car it)
          (let ((pos (cdr it)))
            (dotimes (_ 20)
              (goto-char pos)
              (insert "x")
              (org-element-at-point (point-max))
              (goto-char pos)
              (delete-char 1)
              (org-element-at-point (point-max))))))
