;;; column-backward-tabs.el --- Retreat over tabs in long Unicode lines  -*- lexical-binding: t -*-

;; The prefix cache starts warm. Every other move crosses a tab, whose
;; width depends on the column before it.
(scaling-probe column-backward-tabs :n 4096 :k 8 :budget 0.25
  :setup (with-current-buffer (get-buffer-create " scaling-column-backward-tabs")
           (erase-buffer)
           (setq-local tab-width 7)
           (insert (apply #'concat (make-list n "λ\t")))
           (unless (= (current-column) (* 7 n)) (error "Wrong initial column"))
           (current-buffer))
  :body (with-current-buffer it
          (dotimes (i 256)
            (backward-char 1)
            (unless (= (current-column) (1+ (* 7 (- n i 1))))
              (error "Wrong column before tab"))
            (backward-char 1)
            (unless (= (current-column) (* 7 (- n i 1)))
              (error "Wrong column after tab")))))
