;;; computation.el --- Work on the main VM during a worker computation  -*- lexical-binding: t -*-

;; The main VM probes a fixed number of back edges. Start a worker
;; before measuring so the body counts only dispatch, waiting and return.
;; The 4M to 16M trial grew by under 16k instructions. Leave room for
;; extra wakeups under load (1.2M instructions), still well below the
;; cost of a single VM instruction per additional iteration.
(scaling-probe computation :n 4000000 :slope 0.1
  :setup (progn
           (romacs-compute-eval '(let ((i 0)) (while (< i 200000) (setq i (1+ i))) i))
           `(let ((i 0)) (while (< i ,n) (setq i (1+ i))) i))
  :body (unless (= n (romacs-compute-eval it)) (error "Wrong loop result")))
