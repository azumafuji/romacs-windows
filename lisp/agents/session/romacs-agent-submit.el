;;; romacs-agent-submit.el --- Submit a draft once -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Route slash commands and admit user drafts from local and remote
;; chats.  The queue owns waiting items.  Delivery records the result
;; of a write so a repeated submission gets the same answer.

;;; Code:

(require 'cl-lib)
(require 'romacs-agent-queue)

;;; Submitting a draft

;; A draft goes to its session by one admission, `romacs-agent--submit-draft',
;; from this editor's chat (`romacs-agent-submit') or another's through
;; the service: answered once, never before the call returns, and by its
;; draft id, so a draft submitted again under its id is sent once while
;; this editor runs.

(defconst romacs-agent-submit-modes
  '(("now" . send) ("steer" . steer) ("next" . queue) ("interrupt" . interrupt))
  "Each mode of the protocol's `agents/send' and the kind of draft it is:
the kinds `romacs-agent-submit' takes.")

(defconst romacs-agent-submit-refusals
  '((invalid -32602 "bad-params") (no-session -32010 "unknown-session") (closed -32012 "not-live")
    (conflict -32019 "draft-conflict") (owner-unavailable -32603 "internal"))
  "Each reason `romacs-agent-submit' refuses for, with the protocol's error
code and kind that say it (doc/agent-protocol.org, Errors): the service
answers a refusal so, and a remote chat reads the reason back.")

(defun romacs-agent-submit-reason (kind)
  "The refusal reason the protocol's error KIND says: `owner-unavailable'
for a kind no reason has, as for a send that may not have been taken."
  (or (car (cl-find kind romacs-agent-submit-refusals :key #'caddr :test #'equal)) 'owner-unavailable))

(defun romacs-agent-submit-answer (callback answer)
  "Call CALLBACK with ANSWER from a timer: after its caller returns."
  (run-at-time 0 nil callback answer))

(defun romacs-agent-submit-refused (intent reason message)
  "The answer refusing INTENT for REASON, MESSAGE saying why to its user."
  (list :draft-id (plist-get intent :draft-id) :status 'refused :reason reason :message message))

(defun romacs-agent--intent-invalid (intent)
  "Why INTENT is not one `romacs-agent-submit' takes, or nil: its draft id
a UUID, its kind known (`romacs-agent-submit-modes'), its text a string
and its attachments paths, and something to send."
  (let ((kind (plist-get intent :kind)) (text (plist-get intent :text))
        (attachments (plist-get intent :attachments)))
    (cond ((not (romacs-agent--uuid-p (plist-get intent :draft-id))) "A draft id is a UUID")
          ((not (and kind (rassq kind romacs-agent-submit-modes))) (format "No such kind of send: %s" kind))
          ((not (and (stringp text) (proper-list-p attachments) (cl-every #'stringp attachments)))
           "A draft is text and the paths it attaches")
          ((and (string-empty-p text) (null attachments)) "Nothing to send: write a message first"))))

(defun romacs-agent--submit-conflict (intent)
  "The answer refusing INTENT, whose draft id went before with other text."
  (romacs-agent-submit-refused
   intent 'conflict "This draft went before, as it was then; this send did not: send again to send it as it is now"))

(defun romacs-agent--submit-item-id (scope draft-id)
  "The id of the queue item DRAFT-ID becomes for SCOPE: the draft id for
this editor's chats; for a service peer's, a name-based UUID of SCOPE and
DRAFT-ID, as a queue is kept by session and item id: two peers naming
one draft id are two messages."
  (if (null scope) draft-id
    (let ((hash (secure-hash 'sha1 (encode-coding-string (concat scope "\0" draft-id) 'utf-8))))
      (format "%s-%s-5%s-%x%s-%s" (substring hash 0 8) (substring hash 8 12) (substring hash 13 16)
              (logior 8 (logand (string-to-number (substring hash 16 17) 16) 3))
              (substring hash 17 20) (substring hash 20 32)))))

(defun romacs-agent--submit-placed (session item-id draft-id)
  "The answer accepting DRAFT-ID as it is now: with :queued N while its
message, ITEM-ID, waits in SESSION's queue (nil: none loaded), N its place."
  (let ((place (and session (cl-position item-id (romacs-agent-queue session) :key #'romacs-agent-item-id :test #'equal))))
    (append (list :draft-id draft-id :status 'accepted) (and place (list :queued (1+ place))))))

(defun romacs-agent-submit-unconfirmed (intent)
  "The answer to INTENT whose message may not have gone: neither accepted
nor refused, its draft kept, and sent again under its id, not sent."
  (list :draft-id (plist-get intent :draft-id) :status 'unconfirmed
        :message "Unconfirmed: cut short as it was sent, it may not have gone; it goes no second time, so edit it to send it again"))

(defun romacs-agent--submit-run (session intent id)
  "Do what INTENT asks of SESSION, its message the queue item ID: `send'
and `steer' send now, into the turn under way; `queue' once it ends;
`interrupt' puts its message first of what waits, then interrupts the
turn under way, last, and only once its message is admitted, as nothing
can fail after it.  Nil when that was done; else why not, its message
back out of the queue unless it was written."
  (let ((item nil))
    (condition-case err
        (let ((interrupt (and (eq (plist-get intent :kind) 'interrupt)
                              (memq (romacs-agent-state session) '(starting running waiting-approval))
                              t)))
          (setq item (romacs-agent-item (plist-get intent :text) :images (plist-get intent :attachments)
                                        :kind (if (or interrupt (eq (plist-get intent :kind) 'queue)) 'next 'now)
                                        :user t :id id))
          (romacs-agent--admit session item interrupt)
          (when (and interrupt (memq item (romacs-agent-queue session)))
            (romacs-agent-interrupt session))
          nil)
      ((error quit)
       (unless (memq (car (gethash id romacs-agent--submit-drafts)) '(written unconfirmed))
         (when item (condition-case nil (romacs-agent--dequeue session item) ((error quit) nil))))
       (error-message-string err)))))

(defun romacs-agent--submit-settled (session intent id draft failed)
  "The answer to INTENT, admitted to SESSION as DRAFT, the queue item ID,
from what is so now, the one way an admission ends: accepted when its
message is written, or waits in the queue (with its place); unconfirmed
when its line was cut short (`romacs-agent--sent'); else refused, nothing
done, DRAFT let go, FAILED saying why."
  (let ((draft-id (plist-get intent :draft-id)))
    (cond ((eq (car draft) 'written) (romacs-agent--submit-placed session id draft-id))
          ((eq (car draft) 'unconfirmed) (romacs-agent-submit-unconfirmed intent))
          ((cl-find id (romacs-agent-queue session) :key #'romacs-agent-item-id :test #'equal)
           (setcar draft 'queued)
           (romacs-agent--submit-placed session id draft-id))
          (t (when (eq (gethash id romacs-agent--submit-drafts) draft) (remhash id romacs-agent--submit-drafts))
             (romacs-agent-submit-refused intent 'owner-unavailable
                                          (or failed "Taken out of its queue as it was admitted: not sent"))))))

(defun romacs-agent--submit-admit (scope session intent digest answer)
  "Admit INTENT, from SCOPE, to SESSION: one critical section with one
exit.  Its draft is `pending' from its first step; whatever ends it, a
signal or a quit included, its answer comes from what is so then
\(`romacs-agent--submit-settled'), given to ANSWER and to each repeat
waiting on it, once.  Observers are held while it runs, and after, until
the outermost admission's answers have gone out (`romacs-agent--held')."
  (let* ((id (romacs-agent--submit-item-id scope (plist-get intent :draft-id)))
         (draft (list 'pending (romacs-agent-id session) digest))
         (failed "The admission was cut short: not sent"))
    (unless romacs-agent--held (setq romacs-agent--held (list nil nil nil nil)))
    (unwind-protect
        (let ((romacs-agent--admitting (1+ romacs-agent--admitting)))
          (puthash id draft romacs-agent--submit-drafts)
          (setq failed (romacs-agent--submit-run session intent id)))
      (let ((inhibit-quit t))
        (let ((settled (romacs-agent--submit-settled session intent id draft failed))
              (waiting (reverse (cdddr draft))))
          (setcdr (cddr draft) nil)
          (funcall answer settled)
          (dolist (each waiting) (push (cons each (copy-sequence settled)) (nth 2 romacs-agent--held)))
          (cl-pushnew session (car romacs-agent--held))
          (when (zerop romacs-agent--admitting) (romacs-agent--release-later)))))))

(defun romacs-agent--submit-known (draft intent session-id id digest)
  "What to do with INTENT for SESSION-ID, its item ID and DIGEST, whose
draft this editor has, DRAFT (`romacs-agent--submit-drafts'): a step of
`romacs-agent--submit-step'.  Another session's or other text is a
`conflict'; one being admitted, waited on; one cut short as it was sent,
unconfirmed again; else accepted again, nothing sent."
  (cond ((not (and (equal (nth 1 draft) session-id) (equal (nth 2 draft) digest)))
         (cons 'answer (romacs-agent--submit-conflict intent)))
        ((eq (car draft) 'pending) (cons 'wait draft))
        ((eq (car draft) 'unconfirmed) (cons 'answer (romacs-agent-submit-unconfirmed intent)))
        ;; A slash command ran: its answer again, nothing run twice.
        ((eq (car draft) 'command) (cons 'answer (nth 3 draft)))
        (t (cons 'answer (romacs-agent--submit-placed (romacs-agent-loaded session-id) id
                                                      (plist-get intent :draft-id))))))

(defun romacs-agent--submit-session (session-id intent)
  "The session SESSION-ID names, loaded if it must be, as (session .
SESSION); or (answer . REFUSAL) when there is none or it cannot be
found.  A quit goes on."
  (condition-case err
      (if-let* ((session (and (stringp session-id) (romacs-agent-get session-id))))
          (cons 'session session)
        (cons 'answer (romacs-agent-submit-refused intent 'no-session (format "No session %s" session-id))))
    (error (cons 'answer (romacs-agent-submit-refused intent 'owner-unavailable (error-message-string err))))))

(defvar romacs-agent-slash-commands nil
  "The slash commands a user's draft can be, whatever the session's
harness: an alist of NAME (a string, without its slash) to (HANDLER
DOC).  HANDLER is called with the session and the text after the name,
trimmed, and returns what to tell the user, or signals a `user-error'
the draft is refused with.  Defined by `romacs-agent-define-slash-command'.")

(defun romacs-agent-define-slash-command (name doc handler)
  "Make /NAME a slash command of every session (`romacs-agent-slash-commands'):
DOC says what it does, HANDLER runs it."
  (setf (alist-get name romacs-agent-slash-commands nil nil #'equal) (list handler doc)))

(defun romacs-agent-slash-command (text)
  "The slash command TEXT, a draft, is, as (NAME HANDLER . ARGS), or nil:
a defined name after its slash, then nothing or a space.  Any other text
starting with a slash (a path, a harness's own command) is a message."
  (when (string-match "\\`/\\([[:alnum:]-]+\\)\\(?:[[:space:]]+\\(\\(?:.\\|\n\\)*\\)\\)?\\'" text)
    (when-let* ((name (match-string 1 text))
                (entry (alist-get name romacs-agent-slash-commands nil nil #'equal)))
      (cons name (cons (car entry) (string-trim (or (match-string 2 text) "")))))))

(defun romacs-agent--submit-slash (session intent command)
  "Run COMMAND (`romacs-agent-slash-command') of INTENT's draft for
SESSION, in place of sending it: the answer accepts the draft, saying
what was done, or refuses it with the command's error."
  (pcase-let ((`(,name ,handler . ,args) command))
    (condition-case err
        (let ((said (funcall handler session args)))
          (append (list :draft-id (plist-get intent :draft-id) :status 'accepted :command name)
                  (and (stringp said) (list :message said))))
      (user-error (romacs-agent-submit-refused intent 'invalid (error-message-string err))))))

(defun romacs-agent--submit-step (scope session-id intent)
  "What to do with INTENT, from SCOPE, to the session SESSION-ID names:
\(answer . ANSWER), answer it; (wait . DRAFT), wait for the answer of
DRAFT, being admitted; `again', look again, as loading its session took
its id meanwhile; or (admit SESSION DIGEST), admit it
\(`romacs-agent--submit-admit').  An ended harness is `closed'."
  (let* ((invalid (romacs-agent--intent-invalid intent))
         (id (and (not invalid) (romacs-agent--submit-item-id scope (plist-get intent :draft-id))))
         (digest (and id (romacs-agent--submit-digest session-id intent)))
         (draft (and id (gethash id romacs-agent--submit-drafts))))
    (cond (invalid (cons 'answer (romacs-agent-submit-refused intent 'invalid invalid)))
          (draft (romacs-agent--submit-known draft intent session-id id digest))
          (t (pcase (romacs-agent--submit-session session-id intent)
               (`(answer . ,refused) (cons 'answer refused))
               (`(session . ,session)
                (cond ((gethash id romacs-agent--submit-drafts) 'again)
                      ;; A slash command runs, whatever the harness's state;
                      ;; accepted, its draft is known as any other's is.
                      ((when-let* ((command (romacs-agent-slash-command (string-trim (plist-get intent :text)))))
                         (let ((answer (if (plist-get intent :attachments)
                                           (romacs-agent-submit-refused intent 'invalid
                                                                        (format "/%s takes no attachments" (car command)))
                                         (romacs-agent--submit-slash session intent command))))
                           (when (eq (plist-get answer :status) 'accepted)
                             (puthash id (list 'command (romacs-agent-id session) digest answer) romacs-agent--submit-drafts))
                           (cons 'answer answer))))
                      ((romacs-agent--ended-p session)
                       (cons 'answer (romacs-agent-submit-refused intent 'closed (romacs-agent--ended-text session))))
                      (t (list 'admit session digest)))))))))

(defun romacs-agent--submit-draft (scope session-id intent callback)
  "Submit INTENT, a user's draft, to the session SESSION-ID names, for
SCOPE: the service peer that sent it, nil for this editor's chats.
Return at once; CALLBACK is called once, after, with the answer, as
`romacs-agent-submit' says, whatever ends this, a quit included.  Every
draft comes this way, and is known by its item id for the editor's run
\(`romacs-agent--submit-drafts'): one being admitted makes a repeat wait
for its answer; one queued or written gets its answer again, nothing
sent (unconfirmed, one cut short as it was sent); one named for another
session or with other text, `conflict'.  Its session is found, loaded
if it must be, before it is admitted (`romacs-agent--submit-admit'); one
whose harness ended (`romacs-agent--ended-p') is `closed', nothing done
\(`romacs-agent--submit-step')."
  (let ((answered nil))
    (cl-flet ((answer (result)
                (let ((inhibit-quit t))
                  (unless answered
                    (setq answered t)
                    ;; Held, it goes out with the answers held, before their observers.
                    (if romacs-agent--held
                        (push (cons callback result) (nth 2 romacs-agent--held))
                      (romacs-agent-submit-answer callback result))))))
      (unwind-protect
          (pcase (romacs-agent--submit-step scope session-id intent)
            (`(answer . ,result) (answer result))
            (`(wait . ,draft)
             (let ((inhibit-quit t))
               (setcdr (cddr draft) (cons callback (cdddr draft)))
               (setq answered t)))
            ('again
             (setq answered t)
             (romacs-agent--submit-draft scope session-id intent callback))
            (`(admit ,session ,digest) (romacs-agent--submit-admit scope session intent digest #'answer)))
        (unless answered
          (answer (romacs-agent-submit-refused intent 'owner-unavailable "The submit was cut short: not sent"))))))
  nil)

(defun romacs-agent-submit (session-id intent callback)
  "Submit INTENT, a user's draft, to the session SESSION-ID names, and
return at once.  INTENT is (:draft-id ID :kind KIND :text TEXT
:attachments FILES): ID a UUID, which the message is named by in its
session's queue and records; KIND one of `send', `steer', `queue' or
`interrupt' (`romacs-agent--submit-run'); FILES, images sent with TEXT;
TEXT or FILES something to send.  CALLBACK is called once, after this
returns, with the answer, (:draft-id ID :status STATUS ...): STATUS
`accepted', with :queued N while it waits, N its place in the queue; or
`refused', with :reason and :message, and nothing done.  A reason is
`invalid', `no-session', `closed' (its harness ended: resume it),
`conflict' (ID was sent before with other text: this text needs an id
of its own) or `owner-unavailable'; `busy' is kept for an owner that
refuses for now.  An id accepted before gets its answer again, nothing
sent; one still being admitted, its answer once it has one.  This holds
while this editor runs: its answers are not kept across a restart.
STATUS is `unconfirmed', neither, its draft kept, when its line was cut
short by a quit as it was written (`romacs-agent--sent'): it goes no
second time.  A remote chat's source answers it as well when its
service's answer is not known (`romacs-agent-remote--unconfirmed')."
  (romacs-agent--submit-draft nil session-id intent callback))

(provide 'romacs-agent-submit)
;;; romacs-agent-submit.el ends here
