;;; line-move-down-hidden.el --- scaling probe  -*- lexical-binding: t -*-

;; Forward `line-move' across a folded invisible region of N lines (text
;; property and overlay) with `line-move-ignore-invisible': `next_visible_line'
;; jumps past the hidden run in O(log R + log O) via `hidden_run_end'
;; instead of stepping newline by newline in O(N log R).  Held by slope
;; (instructions per extra hidden line across 200 moves; measured residue
;; ~9.5): a newline-by-newline walk costs ~4,000 insns per line.
(scaling-probe line-move-down-hidden :n 4000 :slope 50
  :setup (with-current-buffer (get-buffer-create " scaling-line-move-hidden")
           (erase-buffer)
           (insert "header\n")
           (let ((start (1- (point))))
             (dotimes (_ n) (insert "folded body line\n"))
             (put-text-property start (point) 'invisible t))
           (insert "footer\n")
           (current-buffer))
  :body (with-current-buffer it
          (let ((line-move-ignore-invisible t)
                (line-move-visual nil)
                (acc 0))
            (dotimes (_ 200)
              (goto-char (point-min))
              (line-move 1)
              (setq acc (+ acc (point))))
            acc)))
