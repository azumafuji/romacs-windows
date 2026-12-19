;;; romacs-fontify-tests.el --- Fontification worker capacity tests  -*- lexical-binding: t; -*-

(require 'ert)
(require 'cl-lib)
(require 'romacs-fontify)

(defun romacs-fontify-tests--stop-workers ()
  (isolate-kill-all)
  (let ((deadline (+ (float-time) 10)))
    (while (and (isolate-list) (< (float-time) deadline))
      (romacs--isolate-pump 0.1))
    (should-not (isolate-list))))

(ert-deftest romacs-fontify-retries-only-when-a-worker-will-free-room ()
  (let ((isolate-boot 'bare)
        (isolate-zygotes nil)
        (isolate-pool-size 1))
    (with-temp-buffer
      (cl-letf (((symbol-function 'romacs-fontify--wanted-p) (lambda () t)))
        (unwind-protect
            (progn
              (let ((isolate-queue-limit 0))
                (romacs-fontify--start)
                (should-not romacs-fontify--timer)
                (should-not (isolate-list)))
              (let ((isolate-process-limit 0))
                (romacs-fontify--start)
                (should-not romacs-fontify--timer))
              (let ((job (isolate-spawn 'list)))
                (romacs-fontify--start)
                (should (timerp romacs-fontify--timer))
                (should (eq (timer--function romacs-fontify--timer) #'romacs-fontify--retry))
                (should-not romacs-fontify--state)
                (should-not (isolate-await job 10))))
          (romacs-fontify--drop)
          (romacs-fontify-tests--stop-workers))))))

;; emacs-lisp-mode once changed the Font Lock setup every Lisp mode's
;; buffers share: a lisp-data buffer then digested to another fingerprint
;; than the worker's, which never runs emacs-lisp-mode, and every job of
;; one was refused.
(ert-deftest romacs-fontify-lisp-data-worker-matches-after-an-elisp-buffer ()
  (let ((isolate-boot 'source)
        (isolate-zygotes nil)
        (romacs-fontify-isolate-delay 60)
        (managed (lambda () (alist-get 'font-lock-extra-managed-props (nthcdr 5 font-lock-defaults))))
        before)
    (with-temp-buffer (lisp-data-mode) (setq before (copy-tree font-lock-defaults)))
    (with-temp-buffer (emacs-lisp-mode))
    (with-temp-buffer
      (insert "(a b \"c\" ; d\n 1 2)\n")
      (lisp-data-mode)
      (should (equal font-lock-defaults before))
      (should (equal (funcall managed) '(help-echo)))
      (font-lock-set-defaults)
      (cl-letf (((symbol-function 'romacs-fontify--wanted-p) (lambda () t)))
        (unwind-protect
            (progn
              (romacs-fontify--start)
              (let* ((future (aref romacs-fontify--state 2))
                     (done (isolate-await future 60)))
                (should (equal (nth 1 done) (romacs-fontify-fingerprint))))
              (let ((deadline (+ (float-time) 5)))
                (while (and romacs-fontify--state (not (aref romacs-fontify--state 5)) (< (float-time) deadline))
                  (romacs--isolate-pump 0.1)))
              (should-not romacs-fontify--refused))
          (romacs-fontify--drop)
          (romacs-fontify-tests--stop-workers))))))

(ert-deftest romacs-fontify-retries-after-preparation-frees-the-only-queue-slot ()
  (let ((isolate-boot 'source)
        (isolate-zygotes nil)
        (isolate-queue-limit 1)
        (romacs-fontify-isolate-delay 60))
    (with-temp-buffer
      (insert "(defun f () t)")
      (let ((emacs-lisp-mode-hook (remq #'ert--activate-font-lock-keywords emacs-lisp-mode-hook)))
        (emacs-lisp-mode))
      (font-lock-set-defaults)
      (cl-letf (((symbol-function 'romacs-fontify--wanted-p) (lambda () t)))
        (unwind-protect
            (progn
              (romacs-fontify--start)
              (should (timerp romacs-fontify--timer))
              (let* ((worker (car (isolate-list)))
                     (deadline (+ (float-time) 20)))
                (while (and (> (isolate-pending worker) 0) (< (float-time) deadline))
                  (romacs--isolate-pump 0.1))
                (should (zerop (isolate-pending worker)))
                (cancel-timer romacs-fontify--timer)
                (romacs-fontify--start)
                (should-not romacs-fontify--timer)
                (let ((future (aref romacs-fontify--state 2)))
                  (should (eq worker (isolate-future-isolate future)))
                  (isolate-await future 20)
                  (should (isolate-future-done-p future)))
                (should-not romacs-fontify--refused)
                (romacs-fontify--region (lambda (&rest _) (ert-fail "No worker block"))
                                        (point-min) (point-max))
                (should (text-property-any (point-min) (point-max) 'face 'font-lock-function-name-face))))
          (romacs-fontify--drop)
          (romacs-fontify-tests--stop-workers))))))

(ert-deftest romacs-fontify-retries-a-busy-pool-only-after-the-idle-delay ()
  (with-temp-buffer
    (let ((started 0)
          (romacs-fontify-isolate-delay 2.0))
      (cl-letf (((symbol-function 'romacs-fontify--start) (lambda (_buffer) (cl-incf started))))
        (unwind-protect
            (progn
              ;; Even in a pause between keys: nothing runs now; an idle
              ;; timer of the full delay waits.
              (romacs-fontify--retry (current-buffer))
              (should (zerop started))
              (should (timer--idle-delay romacs-fontify--timer))
              (should (= (float-time (timer--time romacs-fontify--timer)) 2.0))
              (should (eq (timer--function romacs-fontify--timer) #'romacs-fontify--start)))
          (when (timerp romacs-fontify--timer) (cancel-timer romacs-fontify--timer)))))))

(ert-deftest romacs-fontify-an-edit-gets-a-new-delay-during-an-idle-spell ()
  ;; A timer or a process can edit a buffer after a long idle spell.
  ;; The next input should still get its own full delay.
  (with-temp-buffer
    (let ((romacs-fontify-isolate-delay 2.0))
      (unwind-protect
          (progn
            (cl-letf (((symbol-function 'current-idle-time) (lambda () (seconds-to-time 7200))))
              (let ((before (current-time)))
                (romacs-fontify--drop t)
                (let ((timer romacs-fontify--timer))
                  (should-not (timer--idle-delay timer))
                  (should (time-less-p (time-add before 1) (timer--time timer)))
                  (cancel-timer timer)
                  (apply (timer--function timer) (timer--args timer)))))
            (should (timer--idle-delay romacs-fontify--timer))
            (should (= (float-time (timer--time romacs-fontify--timer)) 2.0))
            (should (eq (timer--function romacs-fontify--timer) #'romacs-fontify--start)))
        (romacs-fontify--drop)))))

(ert-deftest romacs-fontify-a-key-needs-only-the-idle-timer ()
  (with-temp-buffer
    (let ((romacs-fontify-isolate-delay 2.0))
      (unwind-protect
          (cl-letf (((symbol-function 'current-idle-time) (lambda () nil)))
            (romacs-fontify--drop t)
            (should (timer--idle-delay romacs-fontify--timer))
            (should (= (float-time (timer--time romacs-fontify--timer)) 2.0))
            (should (eq (timer--function romacs-fontify--timer) #'romacs-fontify--start)))
        (romacs-fontify--drop)))))

(defun romacs-fontify-tests--as-session (function)
  "Call FUNCTION with Font Lock turned on in each new major mode, as a
session's `global-font-lock-mode' does (before `find-file-hook' runs)."
  (let ((noninteractive nil)
        (after-change-major-mode-hook (cons (lambda () (font-lock-mode 1)) after-change-major-mode-hook)))
    (funcall function)))

(defconst romacs-fontify-tests--text "(defun f (x)\n  \"Doc.\"\n  (list x 'a \"s\"))\n")

(defun romacs-fontify-tests--visit (dir count)
  "COUNT Emacs Lisp files in DIR, visited as a session visits them (Font
Lock on) and not shown."
  (let (buffers)
    (dotimes (i count)
      (let ((file (expand-file-name (format "f%d.el" i) dir)))
        (with-temp-file file (insert romacs-fontify-tests--text))
        (romacs-fontify-tests--as-session
         (lambda () (push (find-file-noselect file) buffers)))))
    (nreverse buffers)))

(defun romacs-fontify-tests--kill (buffers dir)
  (dolist (buffer buffers)
    (when (buffer-live-p buffer)
      (with-current-buffer buffer (romacs-fontify--drop))
      (kill-buffer buffer)))
  (delete-directory dir t))

(ert-deftest romacs-fontify-starts-for-shown-buffers-only ()
  (let ((dir (make-temp-file "romacs-fontify" t))
        (isolate-boot 'world) (isolate-world t)
        (romacs-fontify-isolate t) (romacs-fontify-isolate-size 1)
        (jit-lock-stealth-time nil)
        (submitted nil) (buffers nil))
    (cl-letf (((symbol-function 'isolate-pooled-worker) (lambda (&rest _) 'worker))
              ((symbol-function 'romacs-fontify--submit)
               (lambda (&rest _) (push (current-buffer) submitted))))
      (unwind-protect
          (progn
            (setq buffers (romacs-fontify-tests--visit dir 20))
            ;; Redisplay's window change step: no window shows them.
            (romacs--run-window-change-functions)
            (dolist (buffer buffers)
              (with-current-buffer buffer
                (should (and font-lock-mode jit-lock-mode))
                (should-not romacs-fontify--timer)
                ;; A timer armed before (a retry, an edit) starts nothing.
                (romacs-fontify--start)
                (should-not romacs-fontify--timer)))
            (should-not submitted)
            (should (memq #'romacs-fontify--arm font-lock-mode-hook))
            (set-window-buffer (selected-window) (car buffers))
            (romacs--run-window-change-functions)
            (dolist (buffer (cdr buffers))
              (should-not (buffer-local-value 'romacs-fontify--timer buffer)))
            (let ((timer (buffer-local-value 'romacs-fontify--timer (car buffers))))
              (should (timerp timer))
              (should (timer--idle-delay timer))
              (apply (timer--function timer) (timer--args timer)))
            (should (equal submitted (list (car buffers)))))
        (romacs-fontify-tests--kill buffers dir)))))

(defmacro romacs-fontify-tests--with-jobs (&rest body)
  "Run BODY where a buffer that wants a worker gets a job at once, with
no worker: `isolate-spawn' answers a future that never resolves."
  (declare (indent 0))
  `(let ((isolate-boot 'world) (isolate-world t)
         (romacs-fontify-isolate t) (romacs-fontify-isolate-size 1))
     (cl-letf (((symbol-function 'isolate-pooled-worker) (lambda (&rest _) 'worker))
               ((symbol-function 'isolate-spawn) (lambda (&rest _) 'future))
               ((symbol-function 'isolate-on-done) #'ignore)
               ((symbol-function 'isolate-future-done-p) (lambda (_) t)))
       ,@body)))

(defun romacs-fontify-tests--fire ()
  "Run the current buffer's due start as its idle timer would; its job token."
  (let ((timer romacs-fontify--timer))
    (should (timerp timer))
    (cancel-timer timer)
    (apply (timer--function timer) (timer--args timer))
    (should romacs-fontify--state)
    (aref romacs-fontify--state 0)))

(defun romacs-fontify-tests--rearmed-p (token)
  "Whether the current buffer forgot job TOKEN and armed a new start."
  (and (not romacs-fontify--state)
       (not (gethash token romacs-fontify--jobs))
       (timerp romacs-fontify--timer)
       (eq (timer--function romacs-fontify--timer) #'romacs-fontify--start)))

(ert-deftest romacs-fontify-revert-of-a-shown-buffer-arms-again ()
  (let ((dir (make-temp-file "romacs-fontify" t)) (buffers nil))
    (romacs-fontify-tests--with-jobs
      (unwind-protect
          (let ((buffer (car (setq buffers (romacs-fontify-tests--visit dir 1)))))
            (set-window-buffer (selected-window) buffer)
            (romacs--run-window-change-functions)
            (with-current-buffer buffer
              ;; The file unchanged: the revert changes no text.
              (let ((token (romacs-fontify-tests--fire)))
                (romacs-fontify-tests--as-session (lambda () (revert-buffer t t)))
                (should (romacs-fontify-tests--rearmed-p token)))
              ;; The file grown.
              (let ((token (romacs-fontify-tests--fire)))
                (write-region (concat romacs-fontify-tests--text romacs-fontify-tests--text)
                              nil buffer-file-name)
                (romacs-fontify-tests--as-session (lambda () (revert-buffer t t)))
                (should (> (buffer-size) (length romacs-fontify-tests--text)))
                (should (romacs-fontify-tests--rearmed-p token)))))
        (romacs-fontify-tests--kill buffers dir)))))

(ert-deftest romacs-fontify-mode-change-of-a-shown-buffer-arms ()
  (let ((dir (make-temp-file "romacs-fontify" t)) (buffers nil))
    (romacs-fontify-tests--with-jobs
      (unwind-protect
          (let ((file (expand-file-name "f.el" dir)) buffer)
            (with-temp-file file (insert romacs-fontify-tests--text))
            (romacs-fontify-tests--as-session (lambda () (setq buffer (find-file-literally file))))
            (push buffer buffers)
            (romacs--run-window-change-functions)
            (with-current-buffer buffer
              (should (eq (window-buffer (selected-window)) buffer))
              (should-not romacs-fontify--timer)
              (romacs-fontify-tests--as-session #'emacs-lisp-mode)
              (let ((token (romacs-fontify-tests--fire)))
                (romacs-fontify-tests--as-session #'lisp-data-mode)
                (should (romacs-fontify-tests--rearmed-p token)))))
        (romacs-fontify-tests--kill buffers dir)))))

(provide 'romacs-fontify-tests)
;;; romacs-fontify-tests.el ends here
