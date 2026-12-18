;;; romacs-agent-actions.el --- Modes, approvals and settlement  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; A command and a followed chat act on the same recorded session.
;; Check a plan or approval again at the moment of answering.

;;; Code:

(require 'cl-lib)
(require 'romacs-mcp)
(require 'romacs-agent-selection)
(require 'romacs-agent-launch)
(require 'romacs-agent-queue)
(require 'romacs-agent-fold)
(require 'romacs-agent-index)

(defun romacs-agent--check-mode-relaunch (session mode)
  "Refuse a mode relaunch of SESSION to MODE while held, selecting, or busy."
  (when (or (romacs-agent--held-p session) (romacs-agent-pending-selection session))
    (user-error "Session %s is switching, rolling back, or renewing: switch mode after" (romacs-agent-title session)))
  (unless (romacs-agent--harness-free-p session)
    (user-error "Session %s is busy: switch to %s once this turn ends" (romacs-agent-title session) mode)))

(defun romacs-agent-set-mode (session mode)
  "Switch SESSION to harness permission MODE (one of `romacs-agent-modes').
Switching to \"plan\" delegates to `romacs-agent-set-plan' so the prior
mode is kept; any other mode leaves plan mode and asks the driver's
`:set-mode' to apply it live, relaunch the harness when required, or take
effect on the next turn."
  (let* ((modes (romacs-agent-modes session))
         (entry (and modes (assoc mode modes))))
    (when (and modes (not entry))
      (user-error "Mode %s is not offered by %s" mode (romacs-agent-harness session)))
    (if (equal mode "plan")
        (romacs-agent-set-plan session t)
      (let* ((options (romacs-agent-options session))
             (was-plan (plist-get options :plan))
             (now (romacs-agent-permission-mode session)))
        (unless (and (not was-plan) (equal mode now) (equal mode (plist-get options :mode)))
          (romacs-agent--check-note session)
          (let* ((setter (romacs-agent--harness-get session :set-mode))
                 (plan-fn (and was-plan (not setter) (romacs-agent--harness-get session :plan)))
                 (live (process-live-p (romacs-agent-connection session)))
                 (action (cond (setter (funcall setter session mode))
                               (plan-fn (funcall plan-fn session nil mode))))
                 (relaunch (and live (eq action 'restart))))
            (when relaunch (romacs-agent--check-mode-relaunch session mode))
            (romacs-agent--set-options
             session (append (list :mode mode) (romacs-agent--without options '(:plan :plan-from :mode))))
            (when (and live (hash-table-p action)) (romacs-agent--line session action))
            (let ((label (or (and entry (plist-get (cdr entry) :label)) mode)))
              (romacs-agent--note session (romacs-mcp--object "type" "mode" "mode" mode "label" label)))
            (when relaunch (romacs-agent--relaunch session))))))))

(defun romacs-agent-set-plan (session on)
  "Put SESSION in its harness's own plan mode when ON, else back in the
mode it had: what plan mode lets it do is the harness's to say.  A
harness running takes it now (its driver's :plan), else at its next
launch."
  (let* ((options (romacs-agent-options session))
         (now (romacs-agent-permission-mode session))
         ;; The mode to go back to: never plan itself, unknown till the
         ;; harness says (`mode' events fill it in).
         (from (or (plist-get options :plan-from) (and now (not (equal now "plan")) now)
                   (plist-get options :mode))))
    (unless (eq (and (plist-get options :plan) t) (and on t))
      ;; Its note able to go first: never the option changed and its note lost.
      (romacs-agent--check-note session)
      (romacs-agent--set-options
       session (append (and on (list :plan t)) (and on from (list :plan-from from))
                       (romacs-agent--without options '(:plan :plan-from))))
      (when-let* ((line (romacs-agent--harness-get session :plan))
                  ((process-live-p (romacs-agent-connection session)))
                  (object (funcall line session on from)))
        (romacs-agent--line session object))
      (romacs-agent--note session (romacs-mcp--object "type" "plan" "on" (if on t :false))))))

(defun romacs-agent-proceed (id seq)
  "Proceed with the plan session ID offers, its event's SEQ: it leaves
plan mode (`romacs-agent-set-plan'), and its next message carries the
plan out.  Refused unless SEQ is the plan it offers
\(`romacs-agent-plan-offered'): asked first of its row while it is not
loaded, so a stale SEQ loads nothing, then of its loaded record once
every record of it is folded in (`romacs-agent--read-through-p'): an offer
its row or kept state still names may since be replaced, proceeded with
or taken back."
  (cl-flet ((offered (session)
              (unless (and seq session (eql seq (romacs-agent-plan-offered session)))
                (user-error "That plan is no longer offered"))
              session))
    (offered (romacs-agent-get id t))
    (let ((session (romacs-agent-get id)))
      (unless (and session (romacs-agent--read-through-p session))
        (user-error "Its records are still being read: try again once it has caught up"))
      (romacs-agent-set-plan (offered session) nil))))

(defun romacs-agent--answer-unasked (session id)
  "Allow SESSION's request ID that no user is asked, under the `allow'
policy: only while it still waits.  Romacs denies nothing on its user's
behalf: what it does not allow waits on the user."
  (when (and (romacs-agent--live-p session) (gethash id (romacs-agent-approvals session))
             (not (romacs-agent--user-answers-p session id)))
    (condition-case err
        (romacs-agent-respond session id t nil 'policy)
      (error (message "Romacs could not answer %s: %s" id (error-message-string err))))))

(setq romacs-agent--auto-answer-function #'romacs-agent--answer-unasked)

(defun romacs-agent-respond (session request-id allow &optional message by)
  "Answer SESSION's approval REQUEST-ID: ALLOW, as a driver's :respond
takes it, allows (t, or a plist of :answers or :always), else it is denied
with MESSAGE.  BY is who answered: `user' or `policy' (this editor's), or
an actor, a plist of :kind (`user' or `policy'), :login and :client.  A
note says so in SESSION's records first, so every view shows who decided
\(doc/agent-protocol.org, Attribution).  A request is
answered once in its run, by whoever answers first: an editor's user,
its policy, or another machine's through its service."
  (unless (gethash request-id (romacs-agent-approvals session)) (user-error "No such approval request"))
  (when (member request-id (plist-get (romacs-agent-driver-state session) :answered))
    (user-error "That request is answered"))
  (let ((plan (when-let* ((plan-p (romacs-agent--harness-get session :presented-plan-p)))
                (funcall plan-p session request-id))))
    ;; Claimed before anything is written, which may wait on the host:
    ;; let go of only should its answer not be written.
    (setf (romacs-agent-driver-state session)
          (plist-put (romacs-agent-driver-state session) :answered
                     (cons request-id (plist-get (romacs-agent-driver-state session) :answered))))
    (condition-case err
        (romacs-agent--answer session request-id (if (and plan allow) t allow) message by)
      ((error quit)
       (setf (romacs-agent-driver-state session)
             (plist-put (romacs-agent-driver-state session) :answered
                        (delete request-id (plist-get (romacs-agent-driver-state session) :answered))))
       (signal (car err) (cdr err))))
    ;; Written: whatever follows, it stays answered.  Its presented plan
    ;; allowed: the harness back in the mode it had before plan mode, as
    ;; its own client does.
    (when (and plan allow) (romacs-agent-set-plan session nil))))

(defun romacs-agent--answer (session request-id allow message by)
  "Write SESSION's answer ALLOW (MESSAGE) to REQUEST-ID, BY's note first.
A presented plan is allowed once: its ALLOW is t, no rule for the session."
  (let ((line (funcall (romacs-agent--harness-get session :respond) session request-id allow message)))
    (when-let* ((actor (romacs-agent--actor by)))
      (let ((note (romacs-mcp--object
                   "type" "answer" "request" request-id "by" (symbol-name (plist-get actor :kind))
                   "login" (or (plist-get actor :login) :null) "client" (or (plist-get actor :client) :null)
                   "decision" (if allow "allow" "deny")
                   "scope" (if (and (consp allow) (plist-get allow :always)) "session" "once")
                   "reason" (or message :null)
                   "answers" (let ((object (romacs-mcp--object)))
                               (pcase-dolist (`(,question . ,answer) (and (consp allow) (plist-get allow :answers)))
                                 (puthash question answer object))
                               object))))
        (romacs-agent--note session note)
        (when-let* ((turn-uuid (gethash session romacs-agent--turn-uuids)))
          (let ((copy (copy-hash-table note)))
            (puthash "turnUuid" turn-uuid copy)
            (romacs-agent--romacs-log session copy)))))
    (romacs-agent--line session line)))

(defun romacs-agent-settle-recorded (id &optional undo)
  "Settle the thread ID without loading it, or bring it back with UNDO.
What is asked is done, whatever the thread says now: a view passes what
the user saw, never a toggle of state that may be a moment ahead of its
draw.  Return nil when the thread is gone."
  (let* ((live (gethash id romacs-agent--sessions))
         (session (or live (romacs-agent-index-session id))))
    (when (and session (or live (file-readable-p (expand-file-name "manifest.json" (romacs-agent-dir session)))))
      (if live (romacs-agent-settle live undo)
        (romacs-agent--keep-settlement session undo)
        (unless undo (remhash id romacs-agent--quiet))
        (romacs-agent--raise session (list :type 'settled))
        (when (and undo (not (gethash id romacs-agent--sessions)))
          (romacs-agent--unloaded-p (romacs-agent-dir session))))
      t)))

(provide 'romacs-agent-actions)
;;; romacs-agent-actions.el ends here
