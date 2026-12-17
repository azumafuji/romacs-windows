;;; session-longevity.el --- Fixed editing work in a growing session  -*- lexical-binding: t -*-

;; Keep unrelated visiting buffers and future timers alive.  Repeatedly
;; resolve the same file and edit it from one immediate timer.  Neither
;; lookup nor dispatch should enumerate all the unrelated session state.
(scaling-probe session-longevity :n 128 :k 8 :budget 0.25
  :setup (let ((target (generate-new-buffer " scaling-active")))
           (with-current-buffer target
             (setq buffer-file-name (expand-file-name "active" temporary-file-directory)))
           (dotimes (i n)
             (with-current-buffer (generate-new-buffer " scaling-idle")
               (setq buffer-file-name
                     (expand-file-name (format "idle-%d" i) temporary-file-directory)))
             (run-at-time (+ 3600 i) nil #'ignore))
           target)
  :body (let ((file (buffer-file-name it)))
          (dotimes (_ 40)
            (run-at-time 0 nil
                         (lambda ()
                           (with-current-buffer (get-file-buffer file)
                             (insert "x"))))
            (romacs--timer-check))
          (unless (= (buffer-size it) 40)
            (error "Expected 40 edits in the original visiting buffer"))))
