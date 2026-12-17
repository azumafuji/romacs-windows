;;; current-indentation-long-line.el --- scaling probe  -*- lexical-binding: t -*-

;; `current-indentation' on a long line with a fixed 4-space prefix in both
;; multibyte and unibyte buffers, at bol and eol: streaming only the leading
;; whitespace prefix keeps the work independent of the line tail length.
;; Measured 0.43 instructions per extra byte, allowing for tree depth changes.
(scaling-probe current-indentation-long-line :n 16384 :k 16 :slope 1.0
  :setup (let ((mb (get-buffer-create "scaling-indent-mb"))
               (ub (get-buffer-create "scaling-indent-ub"))
               (tail (make-string n ?a)))
           (with-current-buffer mb
             (erase-buffer)
             (insert "    " tail))
           (with-current-buffer ub
             (erase-buffer)
             (set-buffer-multibyte nil)
             (insert "    " tail))
           (cons mb ub))
  :body (dolist (buf (list (car it) (cdr it)))
          (with-current-buffer buf
            (goto-char (point-min))
            (dotimes (_ 110)
              (unless (= (current-indentation) 4)
                (error "Wrong bol indentation")))
            (goto-char (point-max))
            (dotimes (_ 110)
              (unless (= (current-indentation) 4)
                (error "Wrong eol indentation"))))))
