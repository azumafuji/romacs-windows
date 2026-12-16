;;; display-pane-column.el --- scaling probe  -*- lexical-binding: t -*-

;; The optional position segment of the native pane header has a
;; separate path from the mode line.
;; Three runs stayed below 0.070 instructions per added byte per edit.
;; Allow 0.01 for variation, rounded up to the next hundredth.
(scaling-probe display-pane-column :gui t :n 32768 :k 32 :steps 20 :slope 0.08
  :setup (let ((buffer (switch-to-buffer (get-buffer-create "scaling-pane-column"))))
           (erase-buffer)
           (customize-set-variable 'romacs-pane-header-segments '(position))
           (setq-local truncate-lines nil
                       truncate-partial-width-windows nil
                       word-wrap nil
                       column-number-mode t)
           (insert (make-string n ?x))
           (let ((text (romacs--pane-header-text)))
             (unless (string-match-p (format "1:%d" n) text)
               (error "Wrong initial header %S" text)))
           buffer)
  :body (with-current-buffer it
          (unless (and (eq (window-buffer) it) (= (point) (point-max) (+ n i 1)))
            (error "Lost the end of the continued line at step %d" i))
          (romacs--display-stats t)
          (insert (+ ?a i)))
  :ready (let ((stats (romacs--display-stats)))
           (unless (and (< 1 (window-start) (window-point))
                        (= (window-end) (window-point))
                        (> (alist-get 'pane-headers-built stats) 0))
             (error "No pane header displayed over the edited tail"))
           t))
