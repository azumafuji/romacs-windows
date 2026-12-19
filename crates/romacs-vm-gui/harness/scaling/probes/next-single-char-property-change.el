;;; next-single-char-property-change.el --- scaling probe  -*- lexical-binding: t -*-

;; Querying `next-single-char-property-change' for `invisible' across N
;; unrelated `face' runs in both a buffer and a multibyte string: each
;; query skips the unrelated runs in O(log N) via `Runs::single_prop_change'
;; rather than stepping through every run in O(N log N).  Held by slope
;; (instructions per extra run across 200 buffer + 200 string queries;
;; measured residue ~1.6): a linear walk costs ~15,000 insns per run.
(scaling-probe next-single-char-property-change :n 4000 :slope 25
  :setup (let ((s (make-string (+ (* 2 n) 4) ?λ)))
           (dotimes (i n)
             (put-text-property (* 2 i) (+ 2 (* 2 i)) 'face (if (cl-evenp i) 'bold 'italic) s))
           (put-text-property (* 2 n) (+ (* 2 n) 4) 'invisible t s)
           (with-current-buffer (get-buffer-create " scaling-nscpc")
             (erase-buffer)
             (dotimes (i n)
               (let ((p (point)))
                 (insert "line text\n")
                 (put-text-property p (point) 'face (if (cl-evenp i) 'bold 'italic))))
             (let ((tail (point)))
               (insert "hidden\n")
               (put-text-property tail (point) 'invisible t))
             (cons (current-buffer) s)))
  :body (pcase-let ((`(,buf . ,str) it) (acc 0))
          (with-current-buffer buf
            (dotimes (_ 200)
              (setq acc (+ acc (next-single-char-property-change (point-min) 'invisible)))))
          (dotimes (_ 200)
            (setq acc (+ acc (next-single-char-property-change 0 'invisible str))))
          acc))
