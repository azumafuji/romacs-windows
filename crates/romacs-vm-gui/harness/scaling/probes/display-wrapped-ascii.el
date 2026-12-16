;;; display-wrapped-ascii.el --- scaling probe  -*- lexical-binding: t -*-

;; One new character at the visible end of one continued line.  The
;; mode line must find the column without walking the offscreen prefix.
;; Three runs stayed below 0.069 instructions per added byte per edit.
;; Allow 0.01 for variation, rounded up to the next hundredth.
(scaling-probe display-wrapped-ascii :gui t :n 32768 :k 32 :steps 20 :slope 0.08
  :setup (let ((buffer (switch-to-buffer (get-buffer-create "scaling-wrapped-ascii"))))
           (erase-buffer)
           (customize-set-variable 'romacs-pane-header-style 'none)
           (setq-local truncate-lines nil
                       truncate-partial-width-windows nil
                       word-wrap nil
                       char-property-alias-alist '((face font-lock-face))
                       column-number-mode t
                       mode-line-format '((column-number-mode "%c")))
           (insert (make-string n ?x))
           (unless (equal (format-mode-line mode-line-format) (number-to-string n))
             (error "Mode line did not show column %d" n))
           buffer)
  :body (with-current-buffer it
          (unless (and (eq (window-buffer) it) (= (point) (point-max) (+ n i 1)))
            (error "Lost the end of the continued line at step %d" i))
          (romacs--display-stats t)
          (insert (+ ?a i)))
  :ready (let ((stats (romacs--display-stats)))
           (unless (and (< 1 (window-start) (window-point))
                        (= (window-end) (window-point))
                        (> (alist-get 'band-expansions stats) 0))
             (error "Redisplay start %S point %S end %S bands %S" (window-start) (window-point) (window-end) (alist-get 'band-expansions stats)))
           t))
