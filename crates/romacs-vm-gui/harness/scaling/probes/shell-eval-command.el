;;; shell-eval-command.el --- scaling probe  -*- lexical-binding: t -*-

;; `shell-eval-command' (shell.el) reading N lines of a command's output
;; and then its prompt, as a slow child gives them: one 4096-byte chunk
;; of 64 lines each time it waits.  Each wait looks at the newest chunk
;; alone and the output is joined once, so the work is linear in N;
;; joining and splitting all the output so far at each chunk was
;; quadratic.  The chunks come from the probe, not a child's timing.
(scaling-probe shell-eval-command :n 4096
  :setup (let ((buffer (get-buffer-create " scaling-shell"))
               (line (concat (make-string 63 ?0) "\n")))
           (require 'shell)
           (make-process :name "scaling-shell" :buffer buffer :noquery t :connection-type 'pipe
                         :command '("sh" "-c" "cat >/dev/null"))
           (cons buffer (append (make-list (/ n 64) (apply #'concat (make-list 64 line))) '("$ "))))
  :body (let ((chunks (cdr it)))
          (cl-letf (((symbol-function 'accept-process-output)
                     (lambda (process &rest _)
                       (funcall (process-filter process) process (pop chunks))
                       t)))
            (with-current-buffer (car it)
              (let ((output (shell-eval-command "seq\n")))
                (unless (= (length output) (* 64 n))
                  (error "shell-eval-command: %d bytes" (length output)))))))
  :cleanup (delete-process (get-buffer-process (car it))))
