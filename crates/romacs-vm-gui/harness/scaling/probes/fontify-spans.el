;;; fontify-spans.el --- Indexed Font Lock lookups  -*- lexical-binding: t -*-

;; One 8192-character block can contain almost 4096 alternating holes
;; and face runs.  Doubling binary search depth allows up to 2.8x work
;; over 64x as many intervals, while a linear walk grows about 64x.
(scaling-probe fontify-spans :n 64 :k 64 :budget 0.25
  :setup (progn
           (require 'romacs-fontify)
           (let ((holes (make-vector (* n 2) 0))
                 (runs (make-vector (* n 3) 0)))
             (dotimes (j n)
               (let ((pos (1+ (* j 2))))
                 (aset holes (* j 2) pos)
                 (aset holes (1+ (* j 2)) (1+ pos))
                 (aset runs (* j 3) (1+ pos))
                 (aset runs (1+ (* j 3)) (+ pos 2))))
             (list [(face bold)] runs holes '(face) nil)))
  :body (let ((last (* n 2)))
          (dotimes (_ 200)
            (romacs-fontify--block-run-at it (1- last))
            (romacs-fontify--block-run-at it last)
            (romacs-fontify--hole-in (nth 2 it) last (1+ last)))))
