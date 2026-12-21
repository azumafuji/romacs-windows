;;; process-stderr-tests.el --- The stderr pipe of a child that did not start -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; `make-process' with :stderr naming a buffer makes a pipe process for it
;; before the child starts.  When the start fails, Romacs removes that pipe
;; with the process, closing its descriptors and running no sentinel; GNU
;; keeps it (VM2-PROC-STDERR1).  A pipe the caller passed as :stderr stays.

;;; Code:

(require 'ert)

(defun process-stderr-tests--fds ()
  "How many descriptors this process has open; 0 where /proc shows none."
  (if (file-directory-p "/proc/self/fd")
      (length (directory-files "/proc/self/fd" nil "\\`[0-9]"))
    0))

(defun process-stderr-tests--failed (contact)
  "Fail to start CONTACT's child; the error, and the processes and
descriptors gained, after reads that would run any sentinel."
  (let ((processes (process-list)) (fds (process-stderr-tests--fds)))
    (list (car (condition-case err (apply #'make-process :noquery t contact)
                 (error err)))
          (progn (accept-process-output nil 0.05)
                 (let (gained)
                   (dolist (process (process-list) gained)
                     (unless (memq process processes) (push process gained)))))
          (- (process-stderr-tests--fds) fds))))

(ert-deftest process-stderr-failed-start-removes-the-pipe-it-made ()
  (skip-unless (file-directory-p "/proc/self/fd"))
  (let ((buffer (generate-new-buffer " *process-stderr*")))
    (unwind-protect
        (dolist (case '((file-missing :command ("/romacs/no/such/program"))
                        (file-missing :command ("/romacs/no/such/program") :connection-type pty)
                        (wrong-type-argument :command ("true") :stop t)
                        (file-error :command ("true") :connection-type bogus)))
          (should (equal (process-stderr-tests--failed
                          (append (list :name "stderr-test" :stderr buffer) (cdr case)))
                         (list (car case) nil 0)))
          (should (buffer-live-p buffer))
          (should (equal (with-current-buffer buffer (buffer-string)) "")))
      (kill-buffer buffer))))

(ert-deftest process-stderr-failed-start-keeps-the-callers-pipes ()
  (let* ((given (make-pipe-process :name "stderr-given" :noquery t))
         (named (make-pipe-process :name "stderr-test stderr" :noquery t))
         (buffer (generate-new-buffer " *process-stderr*")))
    (unwind-protect
        (progn
          (should (equal (cadr (process-stderr-tests--failed
                                (list :name "stderr-test" :stderr given
                                      :command '("/romacs/no/such/program"))))
                         nil))
          (should (equal (cadr (process-stderr-tests--failed
                                (list :name "stderr-test" :stderr buffer
                                      :command '("/romacs/no/such/program"))))
                         nil))
          (should (memq given (process-list)))
          (should (memq named (process-list)))
          (should (eq (process-status given) 'open))
          (should (eq (get-process "stderr-test stderr") named)))
      (delete-process given)
      (delete-process named)
      (kill-buffer buffer))))

(ert-deftest process-stderr-started-child-keeps-its-pipe ()
  (let* ((buffer (generate-new-buffer " *process-stderr*"))
         (process (make-process :name "stderr-ok" :noquery t :connection-type 'pipe
                                :command '("sh" "-c" "echo e >&2") :stderr buffer
                                :sentinel #'ignore))
         (pipe (get-buffer-process buffer)))
    (unwind-protect
        (with-timeout (10 (error "Waited too long for %s" process))
          (while (or (process-live-p process) (process-live-p pipe))
            (accept-process-output nil 0.05))
          (should (string-prefix-p "e\n" (with-current-buffer buffer (buffer-string)))))
      (kill-buffer buffer))))

;;; process-stderr-tests.el ends here
