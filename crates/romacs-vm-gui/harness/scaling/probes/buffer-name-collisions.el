;;; buffer-name-collisions.el --- First unused buffer name  -*- lexical-binding: t -*-

;; The prefix is dense except for a hole that is filled during the probe.
;; Sparse names beyond it rule out scanning the occupied ranges.
;; Grow the number of unrelated suffix families at the same time.
(scaling-probe buffer-name-collisions :n 256 :k 8 :budget 0.25
  :setup (let ((base "scaling-collision"))
           (get-buffer-create base t)
           (dotimes (i (1- n))
             (get-buffer-create (format "family-%d<2>" i) t)
             (unless (= (+ i 2) (/ n 2))
               (get-buffer-create (format "%s<%d>" base (+ i 2)) t))
             (get-buffer-create (format "%s<%d>" base (+ n 3 (* 2 i))) t))
           base)
  :body (let ((hole (format "%s<%d>" it (/ n 2)))
              (next (format "%s<%d>" it (1+ n))))
          (unless (equal (generate-new-buffer-name it) hole)
            (error "Lost the first gap"))
          (get-buffer-create hole t)
          (dotimes (_ 256)
            (unless (and (equal (generate-new-buffer-name it) next)
                         (equal (generate-new-buffer-name it hole) hole))
              (error "Wrong first free or ignored suffix")))))
