;;; column-dense.el --- Columns while appending to a long line  -*- lexical-binding: t -*-

;; Count only the new suffix after the first column query.
(scaling-probe column-dense :n 4096 :k 8 :budget 0.25
  :setup (with-current-buffer (get-buffer-create " scaling-column-dense")
           (erase-buffer)
           (insert (make-string n ?λ))
           (unless (= (current-column) n) (error "Wrong initial column"))
           (current-buffer))
  :body (with-current-buffer it
          (dotimes (i 256)
            (insert "λ")
            (unless (= (current-column) (+ n i 1))
              (error "Wrong column after append")))))
