;;; regex-backward-point.el --- scaling probe  -*- lexical-binding: t -*-

;; Font Lock checks for the end of a comment at each region boundary.
;; Both checks miss inside one N-byte line, at 130000 and 140000 for 256 KiB.
;; At 64 KiB and 2 MiB three runs measured 0.114 instructions per byte.
;; Leave 0.01 for variation, then round up to hundredths.
(scaling-probe regex-backward-point :n 65536 :k 32 :slope 0.13
  :setup (with-current-buffer (generate-new-buffer " *scaling-regex-backward-point*")
           (require 'font-lock)
           (require 'newcomment)
           (let ((runs (/ (- n 2) 80)) (pad (make-string 72 ?a)))
             (dotimes (i runs)
               (insert (format ";;%05d " i) pad))
             (insert ";" (make-string (- n (* runs 80) 2) ?a) "\n"))
           (unless (= n (buffer-size)) (error "Wrong fixture size"))
           (emacs-lisp-mode)
           (comment-normalize-vars)
           (current-buffer))
  :body (with-current-buffer it
          (dotimes (_ 16)
            (let ((start (* 10000 (/ n 20000))))
              (dolist (pos (list start (+ start 10000)))
                (goto-char pos)
                (when (looking-back (or font-lock-comment-end-skip comment-end-skip)
                                    (line-beginning-position) t)
                  (error "Spurious comment end at %d" pos))
                (unless (= (point) pos)
                  (error "Looking back moved point from %d to %d" pos (point))))))))
