;;; process-make-same-name.el --- scaling probe  -*- lexical-binding: t -*-

;; Making same-name processes (`romacs--proc-make') when N processes with
;; that base name already exist in `Vprocess_alist': one pass instead of
;; quadratic suffix probing.
(scaling-probe process-make-same-name :n 500
  :setup (progn
           (dotimes (_ n) (romacs--proc-make "scaling-same"))
           nil)
  :body (let ((last nil))
          (dotimes (_ 32)
            (setq last (romacs--proc-make "scaling-same")))
          (unless (string= (process-name last) (format "scaling-same<%d>" (+ n 31)))
            (error "process-make-same-name: got %S" (process-name last)))
          last)
  :cleanup (dolist (p (process-list))
             (when (string-prefix-p "scaling-same" (process-name p))
               (romacs--proc-remove p))))
