;;; timer-idle-one.el --- Rearm one triggered timer  -*- lexical-binding: t -*-

(scaling-probe timer-idle-one :n 256 :k 8 :budget 0.25
  :setup (progn
           (dotimes (i n)
             (run-with-idle-timer (+ 3600 i) nil #'ignore))
           (run-with-idle-timer 60 t #'ignore))
  :body (dotimes (_ 40)
          (romacs--timer-stop-idle)
          (romacs--timer-aset it 0 t)
          (romacs--timer-start-idle)
          (when (aref it 0) (error "Idle timer still triggered"))))
