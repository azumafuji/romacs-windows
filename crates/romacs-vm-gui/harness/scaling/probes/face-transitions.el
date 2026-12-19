;;; face-transitions.el --- scaling probe  -*- lexical-binding: t -*-

;; A word in view changing face in place, as fontification does, in a
;; buffer of N lines: each step gives its twelve characters another face,
;; a keyword's colour then bold, and the frame that shows it is the one
;; the render thread compares with the last to ease the word into its new
;; face (render_thread/face_transitions.rs).  What a step costs follows the
;; word and the window, never how long the buffer is.  This counts the
;; evaluator's part, the property change and the frame it lays out; the
;; render thread's comparison walks only the frame's cells and is held by
;; its own tests.
(scaling-probe face-transitions :gui t :n 400 :k 4 :steps 12 :budget 0.15
  :setup (with-current-buffer (switch-to-buffer (scaling--lines-buffer "scaling-face-transitions" n))
           (goto-char (/ (point-max) 2))
           (search-forward "some ordinary")
           (recenter)
           (cons (current-buffer) (- (point) (length "some ordinary"))))
  :body (with-current-buffer (car it)
          (let ((beg (cdr it)))
            (put-text-property beg (+ beg 12) 'face
                               (if (zerop (% i 2)) 'font-lock-keyword-face 'bold)))))
