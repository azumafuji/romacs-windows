;;; display-wrapped-lisp.el --- scaling probe  -*- lexical-binding: t -*-

;; Font Lock, the hidden argument matcher and mode-line column must all
;; follow the visible edit. Measure the warm middle of a Lisp comment.
;; The foreground walk is the unit here.  Background jobs can span
;; several edits and have their own setup, handoff and completion costs.
;; Three runs gave 0.038..0.066 instructions per added character per
;; edit.  Allow another observed spread, rounded up to a hundredth.
(scaling-probe display-wrapped-lisp :gui t :n 262144 :k 8 :steps 20 :slope 0.10
  :setup (let ((buffer (switch-to-buffer (get-buffer-create "scaling-wrapped-lisp"))))
           (require 'romacs-fontify)
           (erase-buffer)
           (let ((runs (/ (- n 2) 80)) (pad (make-string 70 ?a)))
             (dotimes (i runs)
               (insert (format ";;%07d " i) pad))
             (insert ";" (make-string (- n (* runs 80) 2) ?a) "\n"))
           (emacs-lisp-mode)
           (font-lock-mode 1)
           (set-buffer-modified-p nil)
           (setq-local romacs-fontify-isolate nil
                       truncate-lines nil
                       word-wrap nil
                       column-number-mode t)
           (goto-char (/ n 2))
           (recenter)
           buffer)
  :body (with-current-buffer it
          (unless (and (eq (window-buffer) it)
                       (= (point) (+ (/ n 2) (% i 2)))
                       (= (buffer-size) (+ n (% i 2))))
            (error "Lost the middle edit on step %d" i))
          (if (zerop (% i 2))
              (insert (+ ?a i))
            (delete-char -1)))
  :ready (with-current-buffer (window-buffer)
           (let ((at (1- (window-point))))
             (unless (and (eq major-mode 'emacs-lisp-mode)
                          font-lock-mode (not romacs-fontify-isolate)
                          (< 1 (window-start) at (window-end))
                          (get-text-property at 'fontified)
                          (eq (get-text-property at 'face) 'font-lock-comment-face))
               (error "Unpainted comment, mode %S, face %S at %S in %S..%S"
                      major-mode (get-text-property at 'face) at
                      (window-start) (window-end)))
             t)))
