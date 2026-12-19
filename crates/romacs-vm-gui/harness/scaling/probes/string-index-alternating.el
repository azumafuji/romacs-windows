;;; string-index-alternating.el --- Distant interior reads  -*- lexical-binding: t -*-

;; The first two seeks are cold. Further reads should reuse both positions.
(scaling-probe string-index-alternating :n 16384 :k 8 :budget 0.25
  :setup (let ((text (make-string (* n 4) ?λ)))
           (aref text n)
           (aref text (* 2 n))
           text)
  :body (let ((other (* 2 n)))
          (dotimes (_ 4000)
            (aref it n)
            (aref it other))))
