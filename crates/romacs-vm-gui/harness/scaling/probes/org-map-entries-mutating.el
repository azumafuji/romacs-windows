;;; org-map-entries-mutating.el --- scaling probe  -*- lexical-binding: t -*-

;; Mutating `org-map-entries' edits every heading in an N-heading Org
;; buffer once.  With a bounded cursor and limit-stopped native heading
;; collection, work grows O(N log N) instead of O(N^2).
(scaling-probe org-map-entries-mutating :n 128 :k 4
  :setup (progn
           (require 'org)
           (require 'org-agenda)
           (with-current-buffer (get-buffer-create " scaling-org-map-mutating")
             (erase-buffer)
             (dotimes (i n)
               (insert (format "* Left %d :tag:\n" i)))
             (org-mode)
             (goto-char (point-min))
             (current-buffer)))
  :body (with-current-buffer it
          (let ((edits 0))
            (org-map-entries
             (lambda ()
               (setq edits (1+ edits))
               (end-of-line)
               (insert " x")))
            (unless (= edits n)
              (error "org-map-entries-mutating: expected %d edits, got %d" n edits)))))
