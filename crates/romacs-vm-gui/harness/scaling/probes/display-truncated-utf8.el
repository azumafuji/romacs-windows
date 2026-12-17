;;; display-truncated-utf8.el --- scaling probe  -*- lexical-binding: t -*-

;; Type in a horizontally scrolled window. Each logical line contains
;; tabs and multibyte text. Only the hidden tail grows. At 4096
;; characters, paired counts differed by 2.32M instructions.
;; At 32768 that is 0.51 per added character per step across all eight
;; lines. Allow twice that variation, rounded to one instruction.
(scaling-probe display-truncated-utf8 :gui t :n 32768 :k 8 :steps 20 :slope 1.0
  :setup (let ((buffer (switch-to-buffer (get-buffer-create "scaling-truncated-utf8"))))
           (erase-buffer)
           (setq-local truncate-lines t auto-hscroll-mode nil)
           (dotimes (_ 8)
             (insert "λ\t" (make-string 64 ?a) "界\t" (make-string n ?λ) "\n"))
           (goto-char 54)
           (set-window-start nil 1)
           (set-window-hscroll nil 40)
           buffer)
  :body (with-current-buffer it
          (romacs--display-stats t)
          (insert ?x))
  :ready (with-current-buffer (window-buffer)
           (let ((bytes (alist-get 'window-text-bytes (romacs--display-stats))))
             (unless (and (= (window-hscroll) 40) (= (window-end) (point-max))
                          (< 0 bytes 32768))
               (error "Scroll %s end %s maximum %s converted %s bytes"
                      (window-hscroll) (window-end) (point-max) bytes)))
           t))
