;;; romacs-agent-delivery.el --- When a harness can take a message  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Queue dispatch, account changes and harness drivers need the same
;; answer.  A hold can admit its own prompt while blocking every other
;; message.  Only the queue decides which item goes first.  When a
;; line goes out, commit the items and their drafts together so a
;; retry after an interrupted write cannot send them twice.

;;; Code:

(require 'cl-lib)
(require 'romacs-agent-core)
(require 'romacs-agent-drivers)
(require 'romacs-agent-journal)
(require 'romacs-agent-relay)

(defvar romacs-agent-hold-functions nil
  "Functions of a session saying whether something holds its messages:
any true holds them (`romacs-agent--held-p').")

(defun romacs-agent--held-p (session)
  "Whether SESSION's messages wait whatever its harness does: a rollback
or a renewal (romacs-agent-renew.el) holds them for the conversation it
leaves them to, a renewal until its new conversation's run starts, and a
relaunch until the run it ends has gone."
  (or (plist-get (romacs-agent-driver-state session) :rolling-back)
      (plist-get (romacs-agent-driver-state session) :relaunching)
      (romacs-agent-renewing session)
      (run-hook-with-args-until-success 'romacs-agent-hold-functions session)))

(defun romacs-agent--results-p (item)
  "Whether ITEM delivers delegated tasks' results: its text is theirs."
  (and (cl-some (lambda (m) (plist-get m :wake)) (romacs-agent-item-messages item)) t))

(defun romacs-agent--turn-under-way-p (session)
  "Whether SESSION's records, or the message written last, have a turn
under way: a new turn waits for its end."
  (or (memq (romacs-agent-state session) '(running waiting-approval))
      (> (or (romacs-agent-input-seq session) 0) (romacs-agent-completed-seq session))))

(defun romacs-agent--steerable-p (session)
  "Whether SESSION's harness takes a message into the turn under way: its
driver's :steerable says, else any turn may be steered."
  (funcall (or (romacs-agent--harness-get session :steerable) #'always) session))

(defun romacs-agent--may-write-p (session item)
  "Whether ITEM may be written to SESSION's harness now: the gate is open
for it (`romacs-agent--open-p') and it goes as a new turn or a steer
\(`romacs-agent--goes-p')."
  (and (romacs-agent--open-p session (romacs-agent-item-token item)) (romacs-agent--goes-p session item)))

(defun romacs-agent--open-p (session token)
  "Whether SESSION's harness takes a message now, whatever it is.  Nothing
goes while a worker folds SESSION, it waits at its usage limit to move
on (its `limited' says `:moving'), its selection changes, or a rollback, a
renewal or a relaunch holds it (but the holder's own prompt, of TOKEN).  A
per-turn harness's starts a turn when none runs.  A persistent harness's
goes on the current attachment only, once it has replayed its records
\(caught up), its driver is ready and the line it wrote last is journaled
back, never to a harness stopped or ended."
  (and (not (plist-get (romacs-agent-limited session) :moving))
       (not (romacs-agent-pending-selection session))
       (if token (eq token (romacs-agent--held-p session)) (not (romacs-agent--held-p session)))
       (if (romacs-agent--per-turn-p session)
           ;; Its last run retired: its supervisor gone.
           (not (or (process-live-p (romacs-agent-connection session))
                    (memq (romacs-agent-state session) '(starting running waiting-approval))))
         (and (process-live-p (romacs-agent-connection session))
              (romacs-agent-caught-up session)
              (not (memq (romacs-agent-state session) '(ended unstarted detached)))
              (romacs-agent--ready-p session)
              (not (romacs-agent-startup-pending session))
              ;; Its mark is a file: asked last.
              (not (romacs-agent-stopped session))))))

(defun romacs-agent--goes-p (session item)
  "Whether ITEM goes to SESSION's open harness now: a new turn when none
is under way, a delegated result for a running turn, any waiting
message when parked on background workers, or an explicit steer of
the turn it was sent into.  The driver decides when it can steer."
  (or (romacs-agent--per-turn-p session)
      (not (romacs-agent--turn-under-way-p session))
      (and (or (romacs-agent--background-waiting-p session)
               (and (eq (romacs-agent-state session) 'running) (romacs-agent--results-p item))
               (eql (romacs-agent-item-turn item) (romacs-agent-turns session)))
           (not (romacs-agent--compact-command-p (romacs-agent-item-text item)
                                                  (romacs-agent-item-own item) (romacs-agent-item-messages item)))
           (romacs-agent--steerable-p session)
           (not (romacs-agent--cwd-gone-p session)))))

(defun romacs-agent--pending-renewal-input (session)
  "The pending continuation of SESSION's automatic renewal, if any."
  (let ((state (romacs-agent-driver-state session)))
    (when (and (romacs-agent--live-p session) (not (romacs-agent-settled-p session))
               (or (romacs-agent-brief session)
                   (and (plist-get state :checkpoint-ready)
                        (not (romacs-agent--turn-under-way-p session))
                        (not (plist-get state :renew-block)))))
      (plist-get state :renew-continuation))))

(defun romacs-agent--ended-text (session)
  "What a refusal of SESSION, its harness ended, says."
  (format "Session %s has ended. Resume it to continue." (romacs-agent-title session)))

(defun romacs-agent--message-ended (session)
  "Refuse a message or a control line to SESSION until its harness is resumed."
  (user-error "%s" (romacs-agent--ended-text session)))

(defun romacs-agent--records-ended-p (session attached)
  "Whether SESSION's records say its harness ended: when ATTACHED, once
the replay has finished."
  (and (memq (romacs-agent-state session) '(ended unstarted))
       (or (not attached) (romacs-agent-caught-up session))))

(defun romacs-agent--check-message-run (session attached)
  "Refuse a message to SESSION if its records say its harness ended.
When ATTACHED, let the replay finish before deciding."
  (when (romacs-agent--records-ended-p session attached)
    (romacs-agent--message-ended session)))

(defun romacs-agent--ended-p (session)
  "Whether SESSION's harness has ended, so no message goes until it is
resumed (`romacs-agent--open' refuses one): its records say so, or it
is neither attached, starting, nor has a supervisor's socket to attach
to.  A per-turn harness's or a stopped one's never has: a message starts
or resumes it.  A socket nothing listens on is found only by attaching."
  (and (not (romacs-agent--per-turn-p session))
       (not (romacs-agent-stopped session))
       (let ((attached (process-live-p (romacs-agent-connection session))))
         (or (romacs-agent--records-ended-p session attached)
             (not (or attached (eq (romacs-agent-state session) 'starting)
                      (when-let* ((socket (romacs-agent-host-socket session))) (file-exists-p socket))))))))

;;; Draft identity and delivery status

(defvar romacs-agent--submit-drafts (make-hash-table :test #'equal)
  "Every draft `romacs-agent--submit-draft' took in this run of the
editor, by the id of the queue item it is (`romacs-agent--submit-item-id'):
\(STATE SESSION-ID DIGEST . WAITING).  STATE is `command' for a slash
command that ran (`romacs-agent-slash-command'), WAITING its answer;
`pending' while it is
admitted, WAITING the callbacks of its repeats; `queued' while its
message waits (`romacs-agent--draft-gone' lets it go should it leave the
queue unwritten); `written' once it is (`romacs-agent--draft-written').
A refusal is not kept: it had no effect, so a retry is a fresh attempt.
Nothing is let go otherwise: kept for the editor's run, not across a
restart.")

(defun romacs-agent--submit-digest (session-id intent)
  "What INTENT to SESSION-ID sends, as a hash: its session, text and
attachments.  Its draft id named with another is another draft
\(`conflict'); with another kind, the same, its text gone already."
  (secure-hash 'sha1 (encode-coding-string
                      (let ((print-length nil) (print-level nil))
                        (prin1-to-string (list session-id (plist-get intent :text) (plist-get intent :attachments))))
                      'utf-8)))

(defun romacs-agent--draft-written (id)
  "The message of item ID is written: so is the draft it is, if it is one."
  (when-let* ((draft (and id (gethash id romacs-agent--submit-drafts))))
    (setcar draft 'written)))

(defun romacs-agent--draft-unsure (id)
  "The message of item ID may not have gone, its line cut short: the
draft it is, if it is one, is `unconfirmed', written for a retry, which
goes no second time."
  (when-let* ((draft (and id (gethash id romacs-agent--submit-drafts))))
    (setcar draft 'unconfirmed)))

(defun romacs-agent--draft-gone (item)
  "ITEM left its queue unwritten: the draft it is, queued, goes with it.
One being admitted is the admission's to keep or let go."
  (when-let* ((id (romacs-agent-item-id item))
              (draft (gethash id romacs-agent--submit-drafts))
              ((eq (car draft) 'queued)))
    (remhash id romacs-agent--submit-drafts)))

(defun romacs-agent--draft-edited (session item)
  "ITEM, waiting for SESSION, says what it says now: the draft it is, if
it is one, is that draft now (`romacs-agent-queue-edit'), so a retry of
its new text is answered again."
  (when-let* ((draft (gethash (romacs-agent-item-id item) romacs-agent--submit-drafts)))
    (setf (nth 2 draft) (romacs-agent--submit-digest
                         (romacs-agent-id session) (list :text (romacs-agent-item-text item)
                                                         :attachments (romacs-agent-item-images item))))))

(defun romacs-agent--contact-written (session item)
  "Replace SESSION's permission with that of the user ITEM just written.
An unconfirmed write clears the old permission without granting another."
  (remhash session romacs-agent--contacts)
  (let ((text (romacs-agent-item-text item))
        (draft (gethash (romacs-agent-item-id item) romacs-agent--submit-drafts))
        (case-fold-search nil))
    (save-match-data
      (when-let* (((eq (car draft) 'written))
                  ((equal (cadr draft) (romacs-agent-id session)))
                  ((not (romacs-agent-item-messages item)))
                  ((not (plist-get (romacs-agent-options session) :parent)))
                  ((string-match "^/contact \\([^[:space:]]+\\)[[:space:]]*\\'" text))
                  (id (match-string 1 text))
                  ((romacs-agent--uuid-p id))
                  ((not (equal id (romacs-agent-id session)))))
        (puthash session (cons (romacs-agent-item-id item) id) romacs-agent--contacts)))))

(defvar romacs-agent--writing nil
  "The (SESSION . ITEMS) being written (`romacs-agent--write-queue-group').")

(defun romacs-agent--written (unsure)
  "The items being written (`romacs-agent--writing') are: `written',
never sent or restored again, and so are the drafts they are
\(`romacs-agent--draft-written'), or, UNSURE, `unconfirmed' ones: their
line cut short as it went, it may not have gone, and goes no second time."
  (let ((inhibit-quit t))
    (dolist (part (cdr romacs-agent--writing))
      (setf (romacs-agent-item-held part) 'written)
      (romacs-agent--draft-written (romacs-agent-item-id part))
      (when unsure (romacs-agent--draft-unsure (romacs-agent-item-id part)))
      (when (romacs-agent-item-user part)
        (romacs-agent--contact-written (car romacs-agent--writing) part)))))

(defun romacs-agent--sent (write)
  "Call WRITE, which sends a line (or starts a turn), and commit what is
written at the moment it returns, nothing quitting between
\(`romacs-agent--written').  A quit within WRITE commits it unsure: a
message cut by C-g as it is sent may be lost, never sent twice."
  (let ((inhibit-quit t))
    (condition-case err
        (let ((inhibit-quit nil)) (funcall write))
      (quit (romacs-agent--written t) (signal (car err) (cdr err))))
    (romacs-agent--written nil)))

(provide 'romacs-agent-delivery)
;;; romacs-agent-delivery.el ends here
