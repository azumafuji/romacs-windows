;;; window-local.el --- Navigation on one frame  -*- lexical-binding: t -*-

;; The window order on the original frame is independent of other frames.
(scaling-probe window-local :n 32 :k 8 :budget 0.25
  :setup (let* ((frame (selected-frame))
                (first (selected-window))
                (second (split-window-right)))
           (dotimes (_ n)
             (romacs--create-frame `((parent-frame . ,frame) (width . 32) (height . 12))))
           (list first second))
  :body (let ((first (car it)) (second (cadr it)))
          (dotimes (_ 256)
            (unless (and (eq (next-window first) second)
                         (eq (previous-window first) second)
                         (equal (window-list (window-frame first) nil first) it))
              (error "Wrong frame-local window order")))))
