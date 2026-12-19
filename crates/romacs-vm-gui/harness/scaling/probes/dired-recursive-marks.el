;;; dired-recursive-marks.el --- scaling probe  -*- lexical-binding: t -*-

;; A recursive listing of N directories, five files each.  Marking its
;; files by regexp and collecting them asks every line for its
;; subdirectory: a scan of `dired-subdir-alist' per line made each pass
;; quadratic in N.
(scaling-probe dired-recursive-marks :n 100 :k 4
  :setup (let ((root (make-temp-file "scaling-dired-" t)))
           (require 'dired)
           (require 'dired-aux)
           (dotimes (d n)
             (let ((dir (expand-file-name (format "g%d/d%d" (% d 10) d) root)))
               (make-directory dir t)
               (dotimes (f 5)
                 (write-region "" nil (expand-file-name (format "f%d.txt" f) dir)
                               nil 'silent))))
           (dired-noselect root "-alR"))
  :body (with-current-buffer it
          (let ((files (* 5 n)))
            (unless (and (eql (dired-mark-files-regexp "\\.txt\\'") files)
                         (= (length (dired-get-marked-files)) files))
              (error "Wrong recursive marks"))))
  :cleanup (let ((root (buffer-local-value 'default-directory it)))
             (kill-buffer it)
             (delete-directory root t)))
