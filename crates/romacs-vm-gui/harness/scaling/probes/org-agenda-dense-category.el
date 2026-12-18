;;; org-agenda-dense-category.el --- scaling probe  -*- lexical-binding: t -*-

;; Collecting the TODO entries of an N-heading Org file with no
;; #+CATEGORY keyword.  Each entry asks inherited properties (category,
;; tags, archived, commented) of a fresh native `org-data', whose
;; deferred properties scan the whole buffer for #+CATEGORY unless the
;; scan is memoized on the text: N entries must stay O(N), not O(N^2).
;; TODO entries are collected for today only.
(defvar date)
(scaling-probe org-agenda-dense-category :n 500 :k 4
  :setup (progn
           (require 'org)
           (require 'org-agenda)
           (let ((file (make-temp-file "scaling-org-dense-" nil ".org")))
             (with-temp-file file
               (dotimes (i n)
                 (insert (format "* TODO Task %d\nSCHEDULED: <2026-12-17 Thu>\nBody %d.\n" i i))))
             (let ((org-agenda-files (list file)))
               (org-agenda-prepare-buffers org-agenda-files))
             (let ((buf (find-file-noselect file)))
               (with-current-buffer buf (org-element-at-point (point-min)))
               (list buf file))))
  :body (let ((org-agenda-files (list (nth 1 it)))
              (date (calendar-gregorian-from-absolute (org-today))))
          (unless (= n (length (org-agenda-get-day-entries (nth 1 it) date :todo)))
            (error "Expected %d TODO entries" n)))
  :cleanup (progn
             (when (buffer-live-p (nth 0 it)) (kill-buffer (nth 0 it)))
             (when (file-exists-p (nth 1 it)) (delete-file (nth 1 it)))))
