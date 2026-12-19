;;; shell-eval-command-tests.el --- What shell-eval-command returns -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; `shell-eval-command' (shell.el) sends a command and reads its output
;; up to the prompt, a line without a newline.  Where a read ends decides
;; what it takes for the prompt, so most tests here hand it one chunk per
;; wait themselves.  Only GNU's functions, so GNU passes the file too.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'shell)

(defun shell-eval-command-tests--child (script)
  "A process running sh SCRIPT on pipes, in a new buffer."
  (make-process :name "shell-eval-command-tests" :command (list "sh" "-c" script)
                :buffer (generate-new-buffer " shell-eval-command-tests")
                :connection-type 'pipe :noquery t))

(defmacro shell-eval-command-tests--with-child (var script &rest body)
  "Run BODY in a buffer whose process, VAR, runs sh SCRIPT."
  (declare (indent 2))
  `(let ((,var (shell-eval-command-tests--child ,script)))
     (unwind-protect (with-current-buffer (process-buffer ,var) ,@body)
       (delete-process ,var)
       (kill-buffer (process-buffer ,var)))))

(defun shell-eval-command-tests--read (chunks)
  "What `shell-eval-command' returns when each wait reads the next of CHUNKS.
Return its result and the chunks it left unread."
  (shell-eval-command-tests--with-child process "cat >/dev/null"
    (cl-letf (((symbol-function 'accept-process-output)
               (lambda (proc &rest _) (funcall (process-filter proc) proc (pop chunks)) t)))
      (list (shell-eval-command "command\n") chunks))))

(ert-deftest shell-eval-command-reads-up-to-a-line-without-newline ()
  (dolist (case '((("out\n" "$ ") ("out\n" nil))
                  (("a\n" "b\n" "c\n" "$ ") ("a\nb\nc\n" nil))
                  (("$ ") ("$ " nil))
                  (("\n" "\n" "$ ") ("\n\n" nil))
                  (("" "x\n" "" "$ ") ("x\n" nil))
                  (("out\n$" " ") ("out\n" (" ")))
                  (("a\nb" "c\n$ ") ("a\n" ("c\n$ ")))
                  (("out\n" "pro" "mpt$ ") ("out\n" ("mpt$ ")))
                  (("ü\n" "ψ\n" "λ$ ") ("ü\nψ\n" nil))))
    (should (equal (shell-eval-command-tests--read (car case)) (cadr case)))))

(ert-deftest shell-eval-command-leaves-later-output-to-the-old-filter ()
  (let (later)
    (shell-eval-command-tests--with-child process
        "read -r command; printf 'out\\npar'; read -r go; printf 'tial\\n$ '; cat >/dev/null"
      (let ((filter (lambda (_proc text) (setq later (concat later text)))))
        (set-process-filter process filter)
        (should (equal (shell-eval-command "command\n") "out\n"))
        (should (eq (process-filter process) filter))
        (process-send-string process "go\n")
        (with-timeout (10 (error "No output after the prompt"))
          (while (not (equal later "tial\n$ ")) (accept-process-output process 0.05)))))))

(ert-deftest shell-eval-command-restores-the-filter-on-quit ()
  (shell-eval-command-tests--with-child process "cat >/dev/null"
    (let ((filter (process-filter process)))
      (cl-letf (((symbol-function 'accept-process-output)
                 (lambda (&rest _) (signal 'quit nil))))
        ;; `should-error' handles errors only, and a quit is none.
        (should (eq (condition-case nil (shell-eval-command "command\n") (quit 'quit)) 'quit)))
      (should (eq (process-filter process) filter)))))

;;; shell-eval-command-tests.el ends here
