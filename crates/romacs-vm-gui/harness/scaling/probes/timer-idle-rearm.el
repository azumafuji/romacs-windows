;;; timer-idle-rearm.el --- Idle rearm when no idle timer fired  -*- lexical-binding: t -*-

(scaling-probe timer-idle-rearm :n 256 :k 8 :budget 0.25
  :setup (dotimes (i n)
           (run-with-idle-timer (+ 3600 i) nil #'ignore))
  :body (dotimes (_ 800)
          (romacs--timer-stop-idle)
          (romacs--timer-start-idle)))
