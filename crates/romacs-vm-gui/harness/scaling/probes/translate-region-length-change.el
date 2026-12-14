;;; translate-region-length-change.el --- scaling probe  -*- lexical-binding: t -*-

;; `translate-region-internal' over an N-character buffer where 20% of
;; characters undergo a length-changing replacement (?a -> [?x ?y]):
;; single-pass planning and bulk replacement run in O(N) instead of O(N^2)
;; from per-character `Vec::splice' and per-character rope edits.
(scaling-probe translate-region-length-change :n 10000
  :setup (let ((tt (make-translation-table-from-alist (list (cons ?a [?x ?y]))))
               (buf (get-buffer-create " scaling-translate-region")))
           (with-current-buffer buf
             (erase-buffer)
             (dotimes (_ (/ n 5)) (insert "abbbb")))
           (cons buf tt))
  :body (with-current-buffer (car it)
          (translate-region-internal (point-min) (point-max) (cdr it))))
