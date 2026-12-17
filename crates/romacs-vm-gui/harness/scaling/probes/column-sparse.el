;;; column-sparse.el --- scaling probe  -*- lexical-binding: t -*-

;; The tab depends on the preceding column. Only three chunks need decoding.
;; Measured 0.018 instructions per extra byte. Allow for chunk realignment.
(scaling-probe column-sparse :n 65536 :k 4 :slope 1
  :setup (with-current-buffer (get-buffer-create " scaling-column-sparse")
           (erase-buffer)
           (insert "λ" (make-string n ?a) "\t" (make-string n ?b) "β")
           (current-buffer))
  :body (with-current-buffer it
          (dotimes (_ 20)
            (unless (= (current-column) (+ (* 2 n) 9))
              (error "Wrong column after tab")))))
