;;; romacs-agent-budget-tests.el --- An agent call's time budget -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
(require 'ert)
(require 'cl-lib)
(require 'romacs-mcp)

;; Loading romacs-agent installs romacs-agent-tools: the endpoint's
;; registrations are left as they were.
(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent)
  (require 'romacs-agent-tools))

(defvar romacs-agent-budget-tests--stopped nil
  "Whether the last call through `romacs-agent-budget-tests--eval' stopped
its request drain, as a C-g does (`romacs-mcp--quitted').")

(defun romacs-agent-budget-tests--eval (code budget)
  "Call romacs_eval on CODE with BUDGET as a client would: the answer's
text and whether it is an error."
  (let ((romacs-mcp--active (list :peer nil :message nil :quit nil))
        (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
    (cl-letf (((symbol-function 'run-at-time) #'ignore))
      (romacs-mcp-register-tool "romacs_eval" "Budgeted."
                                (romacs-mcp--schema '(("code" . "string") ("budgetMs" . "integer")) '("code"))
                                #'romacs-agent-tools--eval))
    (let ((result (romacs-mcp--call
                   (romacs-mcp--object "name" "romacs_eval"
                                       "arguments" (romacs-mcp--object "code" code "budgetMs" budget))
                   t)))
      (setq romacs-agent-budget-tests--stopped (plist-get romacs-mcp--active :quit))
      (cons (gethash "text" (aref (gethash "content" result) 0))
            (eq (gethash "isError" result) t)))))

(ert-deftest romacs-agent-budget-a-deadline-says-what-ran-out ()
  ;; A wait that blocks the main VM, quit by its budget: the caller reads
  ;; that the deadline fired, its length, and how to wait instead, never
  ;; a bare "Quit".
  (pcase-let ((`(,text . ,failed)
               (romacs-agent-budget-tests--eval
                "(let ((end (+ (float-time) 5))) (while (< (float-time) end)) 'ran-out)" 100)))
    (should failed)
    (should (string-prefix-p "Deadline: the call ran past its budgetMs" text))
    (should (string-suffix-p "budgetMs: 100" (car (split-string text "\n"))))
    (should (string-match-p "run-at-time" text))
    (should (string-match-p "isolate-spawn" text))
    (should (string-match-p "romacs_dev_guide \"sleep-for\"" text))
    ;; It ends its own call, not the drain of the requests after it.
    (should-not romacs-agent-budget-tests--stopped)))

(ert-deftest romacs-agent-budget-a-deadline-ends-a-sleep ()
  ;; A sleep-for past the budget answers the deadline once it is taken.
  (let ((start (float-time)))
    (pcase-let ((`(,text . ,failed) (romacs-agent-budget-tests--eval "(sleep-for 0.5) 'slept" 100)))
      (should failed)
      (should (string-prefix-p "Deadline: the call ran past its budgetMs" text))
      (should (string-suffix-p "budgetMs: 100" (car (split-string text "\n"))))
      (should (< (- (float-time) start) 5)))))

(ert-deftest romacs-agent-budget-a-quit-before-the-budget-stays-a-quit ()
  ;; The user's C-g, well inside the budget, is a quit as before.
  (pcase-let ((`(,text . ,failed) (romacs-agent-budget-tests--eval "(signal 'quit nil)" 60000)))
    (should failed)
    (should (equal text "Quit"))
    (should romacs-agent-budget-tests--stopped))
  (should (eq (condition-case err
                  (romacs-agent-budget-call (romacs-mcp--object "budgetMs" 60000)
                                            (lambda () (signal 'quit nil)))
                (quit (car err)))
              'quit))
  ;; With no budget there is no deadline to blame.
  (should (eq (condition-case err
                  (romacs-agent-budget-call (romacs-mcp--object "budgetMs" 0)
                                            (lambda () (signal 'quit nil)))
                (quit (car err)))
              'quit)))

(ert-deftest romacs-agent-budget-a-call-within-its-budget-answers ()
  (should (equal (romacs-agent-budget-tests--eval "(+ 1 2)" 60000) '("3" . nil)))
  (should-not (romacs-agent-budget--spent-p 0 0 100))
  (should-not (romacs-agent-budget--spent-p 100 10.0 10.05))
  (should (romacs-agent-budget--spent-p 100 10.0 10.25)))

(ert-deftest romacs-agent-budget-the-guide-names-the-way-to-wait ()
  ;; The guide the deadline's message names says how to wait.
  (require 'romacs-dev-guide)
  (let ((guide (romacs-dev-guide "sleep-for")))
    (should (string-match-p "callers are told: .*run-at-time" guide))
    (should (string-match-p "isolate-spawn" guide))))

(provide 'romacs-agent-budget-tests)
;;; romacs-agent-budget-tests.el ends here
