;;; romacs-agent-budget.el --- An agent call's time budget -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:

;; A call an agent makes into the editor (romacs_eval, an option's
;; setter) runs under its budgetMs: past it, the call is quit at its next
;; safepoint, as by C-g (`romacs--call-deadline').  A quit that comes once
;; the budget has run out is the deadline's, since the deadline never
;; fires early, and the call says so (`romacs-agent-deadline'): what ran
;; out, and how to wait without holding the main VM.  A quit before then
;; is the user's C-g, and goes on as one.

;;; Code:

(require 'cl-lib)

(defcustom romacs-agent-eval-budget 0
  "Milliseconds an agent's `romacs_eval' may run before it is quit, as
by C-g, at its next safepoint.  0 means no budget."
  :type 'integer :group 'romacs-agent)

(defvar romacs-agent-budget--generation 0
  "The last evaluation's deadline generation.")

(define-error 'romacs-agent-deadline
  "Deadline: the call ran past its budgetMs and was quit, as by C-g. A wait \
inside it (sleep-for, a loop on accept-process-output or sit-for) keeps it from \
answering until the wait ends: start a timer (run-at-time), a process sentinel \
or a worker VM (isolate-spawn) and return; romacs_dev_guide \"sleep-for\" says \
more. budgetMs")

(put 'sleep-for 'romacs-lint-hint
     "a call that waits in it answers only once the wait ends, and an agent call's \
budgetMs quits it: start a timer (run-at-time), a process sentinel or a worker VM \
\(isolate-spawn) and return")

(defun romacs-agent-budget--milliseconds (arguments)
  "The budget ARGUMENTS give in budgetMs, else `romacs-agent-eval-budget'."
  (let ((given (gethash "budgetMs" arguments)))
    (if (integerp given) given romacs-agent-eval-budget)))

(defun romacs-agent-budget--spent-p (budget start now)
  "Whether a call that started at START has run past BUDGET milliseconds
at NOW, both `float-time's; a BUDGET of 0 or less never runs out."
  (and (> budget 0) (>= (* 1000 (- now start)) budget)))

(defun romacs-agent-budget-call (arguments run)
  "Call RUN, a function of no arguments, within the budget ARGUMENTS give
\(`romacs-agent-budget--milliseconds') and return its value.  Past the
budget RUN is quit at its next safepoint, as by C-g, and the call signals
`romacs-agent-deadline' with the budget; a quit before then goes on as a
quit."
  (let ((budget (romacs-agent-budget--milliseconds arguments))
        (generation (cl-incf romacs-agent-budget--generation))
        (start (float-time)))
    (when (> budget 0) (romacs--call-deadline generation budget))
    (condition-case quit
        (unwind-protect (funcall run)
          (romacs--call-deadline nil))
      (quit (if (romacs-agent-budget--spent-p budget start (float-time))
                (signal 'romacs-agent-deadline (list budget))
              (signal (car quit) (cdr quit)))))))

(provide 'romacs-agent-budget)
;;; romacs-agent-budget.el ends here
