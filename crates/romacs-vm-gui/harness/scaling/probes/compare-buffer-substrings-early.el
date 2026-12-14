;;; compare-buffer-substrings-early.el --- scaling probe  -*- lexical-binding: t -*-

;; 400 `compare-buffer-substrings' calls (both case-sensitive and
;; `case-fold-search' enabled) on two N-byte buffers that differ at char 100:
;; streaming comparison stops at the first mismatch in O(k) time and O(1)
;; space instead of decoding both full ranges in O(N).
(scaling-probe compare-buffer-substrings-early :n 65536 :slope 5
  :setup (let ((b1 (get-buffer-create " scaling-cmp-1"))
               (b2 (get-buffer-create " scaling-cmp-2"))
               (s (make-string n ?a)))
           (with-current-buffer b1 (erase-buffer) (insert s))
           (with-current-buffer b2
             (erase-buffer)
             (insert s)
             (goto-char 100)
             (delete-char 1)
             (insert "b"))
           (cons b1 b2))
  :body (let ((b1 (car it)) (b2 (cdr it)) (acc 0))
          (let ((case-fold-search nil))
            (dotimes (_ 200)
              (setq acc (+ acc (compare-buffer-substrings b1 nil nil b2 nil nil)))))
          (let ((case-fold-search t))
            (dotimes (_ 200)
              (setq acc (+ acc (compare-buffer-substrings b1 nil nil b2 nil nil)))))
          acc))
