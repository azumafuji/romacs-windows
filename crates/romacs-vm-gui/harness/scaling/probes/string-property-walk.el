;;; string-property-walk.el --- scaling probe  -*- lexical-binding: t -*-

;; A string's N property runs walked as a buffer's are: forward and back
;; by any change and by one property's, reading each run's properties on
;; the way, as callers that serialize propertized text do.  The string
;; is multibyte, as `buffer-substring's are, so a position is no byte:
;; each run's position is found from a cached cursor, not by decoding the
;; string from its start (romacs#284: 8,000 runs cost 32.7G instructions,
;; a buffer's 20M).
(scaling-probe string-property-walk :n 2000
  :setup (let ((s (make-string (* 2 n) ?λ)))
           (dotimes (i n)
             (put-text-property (* 2 i) (1+ (* 2 i)) 'face (if (cl-evenp i) 'bold 'italic) s)
             (put-text-property (1+ (* 2 i)) (+ 2 (* 2 i)) 'mark i s))
           s)
  :body (let ((pos 0) (c 0))
          (while (setq pos (next-property-change pos it))
            (text-properties-at pos it)
            (get-text-property pos 'face it)
            (setq c (1+ c)))
          (setq pos (length it))
          (while (setq pos (previous-property-change pos it)) (setq c (1+ c)))
          (setq pos 0)
          (while (setq pos (next-single-property-change pos 'face it)) (setq c (1+ c)))
          (setq pos (length it))
          (while (setq pos (previous-single-property-change pos 'face it)) (setq c (1+ c)))
          c))
