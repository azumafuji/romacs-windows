;;; romacs-agent-delivery.el --- When a harness can take a message  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Queue dispatch, account changes and harness drivers need the same
;; answer.  A hold can admit its own prompt while blocking every other
;; message.  Only the queue decides which item goes first.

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
               (and (eq (romacs-agent-state session) 'running)
                    (romacs-agent--results-p item)))
           (romacs-agent--steerable-p session)
           (not (romacs-agent--cwd-gone-p session)))
      (romacs-agent--steer-p session item)))

(defun romacs-agent--steer-p (session item)
  "Whether ITEM steers SESSION's turn under way: the turn it was sent into,
which its harness can steer."
  (and (eql (romacs-agent-item-turn item) (romacs-agent-turns session))
       (romacs-agent--steerable-p session)
       ;; Its directory gone, it waits for the turn's end, and the run
       ;; that follows (`romacs-agent--stranded-p').
       (not (romacs-agent--cwd-gone-p session))))

(defun romacs-agent--pending-renewal-input (session)
  "The pending continuation of SESSION's automatic renewal, if any."
  (when (and (romacs-agent-brief session) (romacs-agent--live-p session)
             (not (romacs-agent-settled-p session)))
    (plist-get (romacs-agent-driver-state session) :renew-continuation)))

(provide 'romacs-agent-delivery)
;;; romacs-agent-delivery.el ends here
