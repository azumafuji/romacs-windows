;;; timer-firing.el --- Repeated passes amid future timers  -*- lexical-binding: t -*-

;; The harness collects after setup. Count one cold index rebuild too.
(scaling-probe timer-firing :n 128 :k 8 :budget 0.25
  :setup (progn
           (dotimes (i n) (run-at-time (+ i 3600) nil #'ignore))
           (let ((state (list 0)))
             (cl-labels ((tick ()
                           (setcar state (1+ (car state)))
                           (when (< (car state) 40) (run-at-time 0 nil #'tick))))
               (run-at-time 0 nil #'tick))
             state))
  :body (progn
          (dotimes (_ 40)
            (romacs--timer-check)
            (romacs--wait-state))
          (unless (= (car it) 40) (error "Expected 40 ripe timers"))))
