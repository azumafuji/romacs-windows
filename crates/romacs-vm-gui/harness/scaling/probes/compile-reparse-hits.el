;;; compile-reparse-hits.el --- Grep buffer reparse scaling  -*- lexical-binding: t -*-

;; Reparse N grep matches in one file whose locations and markers the first
;; parse in :setup made.  Each match reuses its location
;; (`compilation--known-locs'); walking the file's line list from the top
;; for each one is quadratic in N.
(scaling-probe compile-reparse-hits :n 1000
  :setup (progn
           (require 'grep)
           (let ((dir (file-name-as-directory (make-temp-file "scaling-compile" t)))
                 (buf (generate-new-buffer "*scaling-compile-reparse*")))
             (with-temp-file (expand-file-name "matches.txt" dir)
               (dotimes (i n) (insert (format "match line %d\n" (1+ i)))))
             (with-current-buffer buf
               (setq default-directory dir)
               (let ((inhibit-read-only t))
                 (dotimes (i n) (insert (format "matches.txt:%d:match line %d\n" (1+ i) (1+ i)))))
               (grep-mode)
               (compilation--ensure-parse (point-max))
               (let ((first (text-property-not-all (point-min) (point-max) 'compilation-message nil)))
                 (compilation--update-markers
                  (compilation--message->loc (get-text-property first 'compilation-message))
                  (make-marker) nil 1)))
             (cons buf dir)))
  :body (with-current-buffer (car it)
          (compilation--flush-parse (point-min) nil)
          (compilation--ensure-parse (point-max))
          (unless (get-text-property (line-beginning-position 0) 'compilation-message)
            (error "The reparse left the last match without a message")))
  :cleanup (progn
             (kill-buffer (car it))
             (let ((visited (find-buffer-visiting (expand-file-name "matches.txt" (cdr it)))))
               (when visited (kill-buffer visited)))
             (delete-directory (cdr it) t)))
