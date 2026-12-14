;;; romacs-agent-settle.el --- Retire completed agent work  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Retire a completed session after its reply has been delivered.
;; Keep sessions with pending work or undelivered results active.

;;; Code:

(require 'romacs-agent-core)
(require 'subr-x)

(declare-function romacs-agent-tools--caller "romacs-agent-delegate" ())
(declare-function romacs-agent-tools--wanted-p "romacs-agent-wake" (session seq &optional summary))
(declare-function romacs-agent--held-p "romacs-agent-queue" (session))
(declare-function romacs-agent-resume-time "romacs-agent-reap" (session))
(declare-function romacs-agent-tools--moving-p "romacs-agent-reap" (session))
(declare-function romacs-agent-watch-active-p "romacs-agent-watch" (session))
(declare-function romacs-agent-ui--workers-live-p "romacs-agent-ui" (session))
(declare-function romacs-agent-settle "romacs-agent" (session &optional undo))
(declare-function romacs-agent-log-settle-recorded "romacs-agent-log" (id &optional undo))

(defvar romacs-agent-settle--grants (make-hash-table :test #'eq :weakness 'key)
  "Live root session to its user's permission or the input seq that used it.")

(defun romacs-agent-settle--written (session item)
  "Take permission only from a user ITEM written to SESSION's harness."
  (when (eq (romacs-agent-item-held item) 'written)
    (cond ((romacs-agent-item-user item)
           (if (and (not (plist-get (romacs-agent-options session) :parent))
                    (not (romacs-agent-item-messages item))
                    (let ((case-fold-search nil))
                      (string-match-p "^/settle[[:space:]]*\\'" (romacs-agent-item-text item))))
               (puthash session 'allowed romacs-agent-settle--grants)
             (remhash session romacs-agent-settle--grants)))
          ((integerp (gethash session romacs-agent-settle--grants))
           (remhash session romacs-agent-settle--grants)))))

(defun romacs-agent-settle--undelivered-p (session)
  "Whether SESSION still owes its parent a result."
  (cl-some (lambda (end) (romacs-agent-tools--wanted-p session (car end))) (romacs-agent-ends session)))

(defun romacs-agent-settle--busy-p (session)
  "Whether SESSION still has work, a request or a result in flight."
  (or (romacs-agent-queue session)
      (> (romacs-agent-requests session) (romacs-agent-inputs session))
      (> (hash-table-count (romacs-agent-approvals session)) 0)
      (romacs-agent-asks session) (romacs-agent-questions session)
      (romacs-agent-plan-offer-waits session) (romacs-agent-pending-selection session)
      (romacs-agent--held-p session) (romacs-agent-watch-active-p session)
      (romacs-agent-resume-time session) (romacs-agent-tools--moving-p session)
      (romacs-agent-ui--workers-live-p session)
      (cl-some (lambda (child)
                 (or (memq (romacs-agent-state child) '(starting running waiting-approval))
                     (romacs-agent-settle--undelivered-p child)
                     (romacs-agent-settle--busy-p child)))
               (romacs-agent-children session))))

(defun romacs-agent-settle-request (caller)
  "Schedule CALLER's own settlement after its current successful reply."
  (let* ((session (and caller (romacs-agent-loaded caller)))
         (seq (and session (romacs-agent-input-seq session))))
    (unless (and seq (romacs-agent--live-p session) (romacs-agent--goes-on-p session)
                 (eq (romacs-agent-state session) 'running) (> seq (romacs-agent-done-seq session))
                 (not (plist-get (romacs-agent-options session) :parent)))
      (user-error "Only a running root session can settle itself"))
    (unless (memq (gethash session romacs-agent-settle--grants) (list 'allowed seq))
      (user-error "Only the user can authorize settlement with /settle on its own final line"))
    (when (romacs-agent-settle--busy-p session)
      (user-error "Work, messages or requests are still pending"))
    (puthash session seq romacs-agent-settle--grants)
    (romacs-mcp--object "scheduled" t "after" "a successful final reply with no pending work")))

(defun romacs-agent-settle--finish (session seq parent)
  "Settle SESSION only if its successful end SEQ is still current under PARENT."
  (when (and (romacs-agent--read-through-p session)
             (equal parent (plist-get (romacs-agent-options session) :parent))
             (romacs-agent--goes-on-p session)
             (eq (romacs-agent-state session) 'idle)
             (eql seq (romacs-agent-completed-seq session))
             (eql seq (romacs-agent-done-seq session))
             (not (or (romacs-agent-failed session) (romacs-agent-limited session)
                      (romacs-agent-interrupted session) (string-blank-p (or (romacs-agent-reply session) ""))
                      (romacs-agent-settle--busy-p session)
                      (romacs-agent-settle--undelivered-p session))))
    (if (featurep 'romacs-agent-log)
        (romacs-agent-log-settle-recorded (romacs-agent-id session))
      (romacs-agent-settle session))))

(defun romacs-agent-settle-delivered (session seq parent)
  "Check SESSION after PARENT received its result at SEQ, outside dispatch."
  (when parent
    (run-at-time 0 nil #'romacs-agent-settle--finish session seq parent)))

(defun romacs-agent-settle--event (session event)
  "Consume SESSION's one-shot permission when EVENT ends its turn."
  (when-let* ((grant (gethash session romacs-agent-settle--grants)))
    (pcase (plist-get event :type)
      ('done
       (when (or (integerp grant) (romacs-agent-failed session)
                 (not (romacs-agent-settle--busy-p session)))
         (remhash session romacs-agent-settle--grants))
       (when (and (integerp grant) (eql grant (romacs-agent-input-seq session))
                  (romacs-agent--live-p session) (not (romacs-agent-settle--busy-p session)))
         (run-at-time 0 nil #'romacs-agent-settle--finish session (plist-get event :seq) nil)))
      ('input (when (integerp grant) (remhash session romacs-agent-settle--grants)))
      ('settled (when (romacs-agent-settled-p session) (remhash session romacs-agent-settle--grants)))
      ((or 'exit 'reparented 'unstarted) (remhash session romacs-agent-settle--grants)))))

(add-hook 'romacs-agent-event-functions #'romacs-agent-settle--event)

(defun romacs-agent-tools--settle (arguments)
  "Request settlement for the relay calling with ARGUMENTS."
  (romacs-mcp-check-instance arguments)
  (romacs-agent-settle-request (romacs-agent-tools--caller)))

(provide 'romacs-agent-settle)
;;; romacs-agent-settle.el ends here
