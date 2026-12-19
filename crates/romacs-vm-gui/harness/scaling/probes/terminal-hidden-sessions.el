;;; terminal-hidden-sessions.el --- scaling probe  -*- lexical-binding: t -*-

;; Repeat tracking between paints so a scan per command stands out above
;; fixed redisplay costs. Four windows show the same ordinary buffer.
;; Measured 68–191 extra instructions per session per step. Allow up to
;; 5% variation in a 21M-instruction run over 24 extra sessions and 8 steps.
(scaling-probe terminal-hidden-sessions :gui t :n 8 :k 4 :steps 8 :slope 5000
  :setup (progn
           (require 'romacs-term)
           (setq romacs-keeper-enabled nil)
           (let (sessions)
             (dotimes (j n)
               (let ((buf (romacs-term-create-buffer
                           (format "*scaling-hidden-term-%d*" j) "/bin/cat" "/" 80 24)))
                 (push (buffer-local-value 'romacs-term-session buf) sessions)))
             (let ((deadline (+ (float-time) 10)))
               (while (cl-some (lambda (s) (null (plist-get (romacs--term-state s) :cursor)))
                               sessions)
                 (when (> (float-time) deadline)
                   (error "Missing initial terminal publication"))
                 (sit-for 0.02))))
           (switch-to-buffer (get-buffer-create "scaling-hidden-typing"))
           (delete-other-windows)
           (with-selected-window (split-window-below) (split-window-right))
           (split-window-right)
           (current-buffer))
  :body (with-current-buffer it
          (let ((last-command-event ?x)) (self-insert-command 1))
          (dotimes (_ 100) (romacs--term-track))))
