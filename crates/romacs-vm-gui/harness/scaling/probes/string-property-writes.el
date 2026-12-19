;;; string-property-writes.el --- scaling probe  -*- lexical-binding: t -*-

;; N text-property writes into a multibyte string of 2*N non-ASCII chars:
;; byte offsets resolve through the string's two-cursor cache in amortized
;; O(1) instead of re-decoding from byte 0 on every write.
(scaling-probe string-property-writes :n 4000
  :setup (make-string (* 2 n) ?λ)
  :body (dotimes (i n)
          (put-text-property (* 2 i) (+ 2 (* 2 i)) 'face (if (cl-evenp i) 'bold 'italic) it)))
