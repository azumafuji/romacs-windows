;;; forward-visible-line-hidden.el --- scaling probe  -*- lexical-binding: t -*-

;; `forward-visible-line' forward and back across a uniform invisible span of
;; N hidden newlines: jumps the span via `next-single-char-property-change' /
;; `previous-single-char-property-change' in O(log R + log O) instead of
;; stepping each hidden newline in O(N).  Held by slope (instructions per extra
;; hidden newline across 100 forward+backward moves).
;; Measured below 0.01 instructions per line. Allow for tree depth changes.
(scaling-probe forward-visible-line-hidden :n 4000 :slope 5
  :setup (with-current-buffer (get-buffer-create " scaling-forward-visible-line-hidden")
           (erase-buffer)
           (insert "head\n" (make-string n ?\n) "end\nfooter\n")
           (put-text-property 5 (+ n 6) 'invisible t)
           (current-buffer))
  :body (with-current-buffer it
          (let ((acc 0))
            (dotimes (_ 100)
              (goto-char (point-min))
              (forward-visible-line 1)
              (setq acc (+ acc (point)))
              (forward-visible-line -1)
              (setq acc (+ acc (point))))
            acc)))
