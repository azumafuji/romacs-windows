;;; equal-shared.el --- One shared leaf against distinct copies  -*- lexical-binding: t -*-

;; Cross the depth at which equal checks pairs for cycles.
(scaling-probe equal-shared :n 2000 :k 4 :budget 1.25
  :setup (let ((a (make-vector n (list 1))) (b (make-vector n nil)))
           (dotimes (i n) (aset b i (list 1)))
           (let ((last (aref b (1- n))))
             (dotimes (_ 11) (setq a (vector a) b (vector b)))
             (setcar last 2)
             (when (equal a b) (error "Lost unequal leaf"))
             (setcar last 1))
           (cons a b))
  :body (dotimes (_ 4)
          (unless (equal (car it) (cdr it)) (error "Shared leaf comparison failed"))))
