;;; gc-minor-side-tables.el --- scaling probe  -*- lexical-binding: t -*-

;; The runner promotes N lexical pairs, cached lambda lists and registered
;; finalizers.  Churn the same nursery eight times with no further writes
;; to those tables.  Fill the holes left by compilation, then leave a
;; nursery of free conses below a live tail so neither size has to grow
;; the table.  The old-heap probe covers allocation in a sparse heap.
;; Measured about two instructions per group across all eight minors.
;; Allow five per minor for placement variation, below a finalizer scan.
(scaling-probe gc-minor-side-tables :n 4000 :slope 40
  :setup (let (all)
           (dotimes (i n)
             (let ((form (list 'lambda nil i)))
               (funcall form)
               (push (vector form (make-finalizer #'ignore)
                             (make-interpreted-closure nil '(x) (list (cons 'x i) t) nil nil))
                     all)))
           (setq scaling--live all)
           (garbage-collect)
           (let ((gc-cons-threshold most-positive-fixnum))
             (push (make-list 262144 nil) scaling--live)
             (make-list 300000 nil)
             (push t scaling--live))
           nil)
  :body (scaling-collecting
         (let ((until (+ gcs-done 8)))
           (while (< gcs-done until) (make-list 1000 nil)))))
