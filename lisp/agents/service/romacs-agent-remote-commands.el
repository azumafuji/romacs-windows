;;; romacs-agent-remote-commands.el --- Send drafts, interrupts and answers to a remote agent  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Turn local actions into service requests and interpret their replies.
;; The connection layer owns retries for the link to the service.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'romacs-agent-remote-connection)
(require 'romacs-agent-client)
(require 'romacs-agent-log-draft)
(require 'romacs-agent-submit)
(require 'romacs-agent-ask)

(defconst romacs-agent-remote--unsure-kinds '("disconnected" "not-kept")
  "The error kinds of a command that may have taken effect: the connection
ended before its reply, or its outcome was not kept.")

(defun romacs-agent-remote--command (source method params &optional done)
  "Run METHOD with PARAMS on SOURCE's service, then call DONE, when given,
with its result and nil, or nil and its error; with no DONE, an error is
said.  `user-error' when SOURCE is not connected."
  (let ((client (romacs-agent-remote-client source)))
    (unless (and client (romacs-agent-client-live-p client))
      (user-error (substitute-command-keys "Not connected: \\[romacs-agents-remote] connects")))
    (romacs-agent-client-command client method params (or done (romacs-agent-remote--said method)))))

(defun romacs-agent-remote--said (method)
  "A reply's callback for METHOD that says its error, should it fail."
  (lambda (_result error)
    (when error
      (let ((unconfirmed (member (romacs-agent-client--error-kind error) romacs-agent-remote--unsure-kinds)))
        (message "%s%s — %s" method (if unconfirmed " delivery unconfirmed" "") (gethash "message" error))))))

(defun romacs-agent-remote--unconfirmed (intent minor)
  "The answer to INTENT, sent to a service of protocol 1.MINOR, when it is
not known whether it went: neither accepted nor refused, its draft kept
under its id.  From 1.1 a retry goes once while the service runs."
  (list :draft-id (plist-get intent :draft-id) :status 'unconfirmed
        :message (if (>= minor 1) "Unconfirmed: send again, it goes once" "The send is unconfirmed")))

(defun romacs-agent-remote--submit-answer (intent result error &optional minor)
  "The answer to INTENT, sent as `agents/send' to a service of protocol
1.MINOR (1.1 by default) and answered with RESULT, or ERROR: accepted
when RESULT says it was written or queued, with :queued N when it says
its place; unconfirmed when RESULT says another state (unknown) or
ERROR says it may have taken effect (`romacs-agent-remote--unsure-kinds');
else refused, nothing done, for the reason its kind says
\(`romacs-agent-submit-reason')."
  (let ((kind (romacs-agent-client--error-kind error))
        (state (and (not error) (hash-table-p result) (gethash "state" result))))
    (cond ((member state '("written" "queued"))
           (let ((place (gethash "queued" result)) (said (gethash "message" result)))
             (append (list :draft-id (plist-get intent :draft-id) :status 'accepted)
                     (and (integerp place) (list :queued place))
                     (and (stringp said) (list :message said)))))
          ((or (not error) (member kind romacs-agent-remote--unsure-kinds))
           (romacs-agent-remote--unconfirmed intent (or minor 1)))
          (t (romacs-agent-submit-refused intent (romacs-agent-submit-reason kind) (gethash "message" error))))))

(defun romacs-agent-remote--send-params (session intent minor)
  "`agents/send''s params for INTENT to SESSION, to a service of protocol
1.MINOR: before 1.1, which has no interrupt mode, an interrupt's text
goes as next."
  (romacs-agent-rpc-object "id" (romacs-agent-id session) "text" (plist-get intent :text)
                           "mode" (if (and (< minor 1) (eq (plist-get intent :kind) 'interrupt)) "next"
                                    (car (rassq (plist-get intent :kind) romacs-agent-submit-modes)))
                           "images" (vconcat (plist-get intent :attachments))
                           "draftId" (plist-get intent :draft-id)))

(defconst romacs-agent-remote-submit-deadline 30
  "Seconds a remote chat's send waits for its service's answer before it
is unconfirmed (`romacs-agent-remote--unconfirmed').  The serving editor
answers once it has kept the command and admitted the draft, in well
under a second, and seconds on a host under heavy load; a peer that is
silent past this is held up or gone.")

(cl-defmethod romacs-agent-log-source-submit ((source romacs-agent-remote) session intent callback)
  "Submit INTENT to SESSION through SOURCE's service, as `agents/send'
under its draft id, on the one client SOURCE has now: the serving
editor alone decides what it does, an interrupt's too, from protocol
1.1 (`romacs-agent-client-minor'); a 1.0 service is sent
`agents/interrupt' first.  Before the client's welcome, refused at once
\(`owner-unavailable'): sent again, it goes then.  Answered once: by the
service's reply, or, should it not come within
`romacs-agent-remote-submit-deadline', unconfirmed
\(`romacs-agent-remote--unconfirmed'); either way its client waits on no
reply of it any more.  To a 1.0 service an interrupt may go and its
send fail, and nothing keeps a draft from going twice."
  (let* ((client (romacs-agent-remote-client source))
         (minor (and client (romacs-agent-client-live-p client) (romacs-agent-client-minor client))))
    (if minor
        (romacs-agent-remote--send-draft client minor session intent callback)
      (romacs-agent-submit-answer
       callback (romacs-agent-submit-refused
                 intent 'owner-unavailable
                 (if (and client (romacs-agent-client-live-p client))
                     "The service is still connecting: send again"
                   (substitute-command-keys "Not connected: \\[romacs-agents-remote] connects")))))))

(defun romacs-agent-remote--send-draft (client minor session intent callback)
  "Send INTENT to SESSION on CLIENT under protocol 1.MINOR.
Settle CALLBACK once and release both requests on a reply or timeout."
  (let ((interrupted (romacs-agent-remote--said "agents/interrupt")) timer reply)
    (cl-flet ((finish (answer)
                (when timer
                  (cancel-timer timer)
                  (setq timer nil)
                  (romacs-agent-client-forget client reply)
                  (romacs-agent-client-forget client interrupted)
                  (romacs-agent-submit-answer callback answer))))
      (setq reply (lambda (result error)
                    (finish (romacs-agent-remote--submit-answer intent result error minor)))
            timer (run-at-time romacs-agent-remote-submit-deadline nil
                               (lambda () (finish (romacs-agent-remote--unconfirmed intent minor)))))
      (condition-case err
          (progn
            (when (and (< minor 1) (eq (plist-get intent :kind) 'interrupt) (romacs-agent-log--running-p session))
              (romacs-agent-client-command client "agents/interrupt"
                                           (romacs-agent-rpc-object "id" (romacs-agent-id session)) interrupted))
            (romacs-agent-client-command client "agents/send" (romacs-agent-remote--send-params session intent minor) reply))
        (error (finish (romacs-agent-submit-refused intent 'owner-unavailable (error-message-string err))))))))

(cl-defmethod romacs-agent-log-source-interrupt ((source romacs-agent-remote) session)
  (romacs-agent-remote--command source "agents/interrupt" (romacs-agent-rpc-object "id" (romacs-agent-id session))))

(defun romacs-agent-remote--answers (event chosen)
  "CHOSEN, ((QUESTION . LABELS) ...), each label as picked, as the
protocol says them for EVENT's questions: a table of question id to
{options, text}, a label not an option's its text."
  (let ((answers (make-hash-table :test #'equal)))
    (cl-loop for (text . props) in (plist-get event :questions) for q from 1
             for picked = (cdr (assoc text chosen))
             when picked
             do (let ((labels (plist-get props :options)) (options nil) (free nil))
                  (dolist (part picked)
                    (if-let* ((index (cl-position part labels :test #'equal)))
                        (push (format "o%d" (1+ index)) options)
                      (push part free)))
                  (puthash (format "q%d" q)
                           (romacs-agent-rpc-object "options" (vconcat (nreverse options))
                                                    "text" (if free (string-join (nreverse free) ", ") :null))
                           answers)))
    answers))

(cl-defmethod romacs-agent-log-source-respond ((source romacs-agent-remote) session id allow reason)
  "Answer SESSION's request ID, a handle's id, through SOURCE's service."
  (romacs-agent-remote--answer source session (gethash id (romacs-agent-approvals session)) allow reason))

(defun romacs-agent-remote--answer (source session event allow reason)
  "Answer SESSION's request EVENT asks, as it was asked, its handle whole,
through SOURCE's service."
  (unless event (user-error "That request is answered"))
  (let* ((options (and (consp allow) allow))
         (chosen (plist-get options :chosen))
         (answers (plist-get options :answers))
         (handle (romacs-agent-rpc-object "run" (or (plist-get event :run) 0)
                                          "id" (plist-get event :request-id)))
         (params (romacs-agent-rpc-object "id" (romacs-agent-id session) "handle" handle
                                          "decision" (if allow "allow" "deny")
                                          "scope" (if (plist-get options :always) "session" "once")
                                          "reason" (or reason :null))))
    (when (or chosen answers)
      (let ((picks (or chosen (mapcar (lambda (pair) (list (car pair) (cdr pair))) answers))))
        (puthash "answers" (romacs-agent-remote--answers event picks) params)))
    (romacs-agent-remote--command source "agents/answer" params)))

(cl-defmethod romacs-agent-log-source-ask ((source romacs-agent-remote) session id questions)
  "Open the layer answering SESSION's request ID, its answers sent through
SOURCE's service."
  (let ((event (gethash id (romacs-agent-approvals session))))
    ;; Its request as asked now, its run too: the layer answers that one.
    (romacs-agent-ask-open session id questions nil
                           (lambda (allow) (romacs-agent-remote--answer source session event allow nil)))))

(provide 'romacs-agent-remote-commands)
;;; romacs-agent-remote-commands.el ends here
