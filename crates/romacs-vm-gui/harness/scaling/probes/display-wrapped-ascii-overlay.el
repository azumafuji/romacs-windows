;;; display-wrapped-ascii-overlay.el --- scaling probe  -*- lexical-binding: t -*-

;; One new character at the visible end of one continued ASCII line while an
;; unrelated face-only overlay covers a preceding logical line (flush to the
;; line boundary, as `hl-line-mode' does).  Wrapped plain ASCII projection must
;; stay bounded to the visible rows instead of publishing the whole line.
;; Measured 0.05 instructions per byte per step. Allow the same headroom as plain ASCII.
(scaling-probe display-wrapped-ascii-overlay :gui t :n 32768 :k 32 :steps 20 :slope 0.09
  :setup (let ((buffer (switch-to-buffer (get-buffer-create "scaling-wrapped-ascii-overlay"))))
           (erase-buffer)
           (customize-set-variable 'romacs-pane-header-style 'none)
           (setq-local truncate-lines nil
                       truncate-partial-width-windows nil
                       word-wrap nil
                       char-property-alias-alist nil
                       column-number-mode t
                       mode-line-format '((column-number-mode "%c")))
           (insert "header\n")
           (insert (make-string n ?x))
           (let ((ov (make-overlay 1 8)))
             (overlay-put ov 'face 'bold))
           (unless (equal (format-mode-line mode-line-format) (number-to-string n))
             (error "Mode line did not show column %d" n))
           buffer)
  :body (with-current-buffer it
          (unless (and (eq (window-buffer) it) (= (point) (point-max) (+ n i 8)))
            (error "Lost the end of the continued line at step %d" i))
          (romacs--display-stats t)
          (insert (+ ?a i)))
  :ready (let ((stats (romacs--display-stats)))
           (unless (and (< 8 (window-start) (window-point))
                        (= (window-end) (window-point))
                        (> (alist-get 'band-expansions stats) 0))
             (error "Redisplay start %S point %S end %S bands %S" (window-start) (window-point) (window-end) (alist-get 'band-expansions stats)))
           t))
