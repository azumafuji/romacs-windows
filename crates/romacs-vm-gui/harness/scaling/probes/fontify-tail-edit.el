;;; fontify-tail-edit.el --- scaling probe  -*- lexical-binding: t -*-

;; Tail edit in a large Emacs Lisp buffer followed by scroll-back to N/4:
;; retained prefix blocks serve the scroll-back in O(1) without falling back
;; to synchronous Font Lock or scanning from point-min.
;; Measured residual slope 0.94 instrs/char (baseline 59.17); budget 5 leaves
;; margin for minor noise while catching any full-drop regression.
(defvar romacs-fontify--state)
(defvar romacs-fontify--jobs)
(defvar romacs-fontify--block)
(defvar romacs-fontify--job)
(defvar romacs-fontify--timer)

(scaling-probe fontify-tail-edit :n 65536 :k 4 :slope 5
  :setup (progn
           (require 'romacs-fontify)
           (let ((buf (get-buffer-create "scaling-fontify-tail-edit"))
                 (i 0))
             (with-current-buffer buf
               (erase-buffer)
               (while (< (buffer-size) n)
                 (insert (format "(defun sc-fn-%d (x y)\n  (let ((z (+ x y %d)))\n    (when (> z 0) (list :ok z 'sym-%d))))\n\n"
                                 i i i))
                 (setq i (1+ i)))
               (emacs-lisp-mode)
               (let ((noninteractive nil)) (font-lock-mode 1))
               (font-lock-set-defaults)
               ;; Populate completed worker blocks in-process without spawning.
               (let* ((snap (save-restriction (widen) (buffer-snapshot)))
                      (state (romacs-fontify--new-state 1 snap nil)))
                 (setq romacs-fontify--state state)
                 (puthash 1 buf romacs-fontify--jobs)
                 (add-hook 'before-change-functions #'romacs-fontify--before-change nil t)
                 (add-hook 'after-change-functions #'romacs-fontify--changed 90 t)
                 (cl-letf (((symbol-function 'isolate-send)
                            (lambda (_dest msg) (romacs-fontify--receive nil msg))))
                   (funcall (eval romacs-fontify--job t) snap 1 romacs-fontify--block 1))
                 (aset state 5 t)
                 (when (> (length state) 7)
                   (aset state 7 (length (aref state 4)))))
               ;; Cold session state at N/4 so scroll-back must hit cache or fontify.
               (syntax-ppss-flush-cache 1)
               (with-silent-modifications
                 (put-text-property (point-min) (point-max) 'fontified nil)))
             buf))
  :body (with-current-buffer it
          (let* ((tail (max 1 (- (point-max) 1024)))
                 (mid (max 1 (/ (point-max) 4)))
                 (mid-end (min (point-max) (+ mid 2048))))
            (dotimes (step 8)
              (goto-char tail)
              (insert (if (zerop (% step 2)) " " "\n"))
              (delete-char -1)
              (with-silent-modifications
                (put-text-property mid mid-end 'fontified nil))
              (jit-lock-fontify-now mid mid-end)
              (when (timerp romacs-fontify--timer)
                (cancel-timer romacs-fontify--timer)
                (setq romacs-fontify--timer nil)))))
  :cleanup (when (buffer-live-p it)
             (with-current-buffer it (romacs-fontify--drop))
             (kill-buffer it)))
