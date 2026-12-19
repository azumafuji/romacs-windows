;;; native-frames.el --- Paint shared text across top-level frames  -*- lexical-binding: t -*-

;; Each native root must find its monitor and redraw the same edit.  Count
;; the whole redisplay step so repeated searches through peers show up.
(scaling-probe native-frames :gui t :n 3 :steps 4
  :setup (let ((buffer (switch-to-buffer (get-buffer-create "scaling-shared"))))
           (dotimes (_ (1- n))
             (let ((frame (make-frame '((width . 32) (height . 12)))))
               (set-window-buffer (frame-selected-window frame) buffer)))
           buffer)
  :body (let ((members 0))
          (dolist (output (display-monitor-attributes-list))
            (dolist (frame (cdr (assq 'frames output)))
              (unless (frame-parent frame) (setq members (1+ members)))))
          (unless (= n members) (error "Expected %d roots, got %d" n members))
          (with-current-buffer it (insert "x"))))
