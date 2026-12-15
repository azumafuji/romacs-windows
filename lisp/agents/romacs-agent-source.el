;;; romacs-agent-source.el --- Operations on local and remote chat sessions  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Every source answers the same questions about a session.  Local
;; implementations live in romacs-agent-log-source.el and, for queued
;; messages, romacs-agent-log-queue.el. See romacs-agent-remote.el for
;; sessions on another machine.

;;; Code:

(require 'cl-lib)

(cl-defstruct (romacs-agent-log-local-source (:constructor romacs-agent-log--local-source) (:copier nil))
  "The sessions this editor runs: their records replayed, their events
drawn as they are raised, acted on here.")

(defvar romacs-agent-log-local (romacs-agent-log--local-source)
  "This editor's own sessions, as a chat's source.  One object for the
editor's life: a `defvar', so a reload of this file keeps the one every
view already holds.")

(cl-defgeneric romacs-agent-log-source-fill (source session)
  "Draw SESSION's last turns in the current chat, from SOURCE: at once, or
as they come.")

(cl-defgeneric romacs-agent-log-source-earlier (source session)
  "Draw SESSION's turns before those the current chat shows, from SOURCE,
above them.")

(cl-defgeneric romacs-agent-log-source-approvals (source session)
  "What SESSION waits on now, as SOURCE says: a table of request id to
request, as `romacs-agent-approvals' is.")

(cl-defgeneric romacs-agent-log-source-submit (source session intent callback)
  "Submit INTENT, the user's draft, to SESSION through SOURCE, and call
CALLBACK with the answer, as `romacs-agent-submit' does: once, after
this returns, refusals included.")

(cl-defgeneric romacs-agent-log-source-queue (_source _session)
  "The messages waiting for SESSION, in order, as SOURCE knows them; none
by default: a followed chat's queue is where it runs."
  nil)

(cl-defgeneric romacs-agent-log-source-queue-change (_source _session _op _item &rest _args)
  "Change ITEM, waiting for SESSION, by OP (`hold', `edit', `drop',
`move') with ARGS, through SOURCE; non-nil when it was still waiting."
  (user-error "A followed chat's queue is changed where it runs"))

(cl-defgeneric romacs-agent-log-source-interrupt (source session)
  "Interrupt SESSION's turn under way, through SOURCE.")

(cl-defgeneric romacs-agent-log-source-respond (source session id allow reason)
  "Answer SESSION's request ID as the user, through SOURCE: ALLOW as
`romacs-agent-respond' takes it, REASON telling the agent why it is denied.")

(cl-defgeneric romacs-agent-log-source-ask (source session id questions)
  "Open the layer that answers SESSION's request ID, its QUESTIONS, through SOURCE.")

(cl-defgeneric romacs-agent-log-source-seen (source session)
  "SESSION's chat has been shown to its end, through SOURCE.")

(cl-defgeneric romacs-agent-log-source-request-event (source session id request)
  "The approval event that asks REQUEST, ID, of what SOURCE's session
waits on (`romacs-agent-log-source-approvals').")

(cl-defgeneric romacs-agent-log-source-chats (source)
  "SOURCE's chat buffers, a table by session id.")

(cl-defgeneric romacs-agent-log-source-close (_source _id)
  "Release SOURCE's resources for the chat of session ID."
  nil)

(cl-defgeneric romacs-agent-log-source-answers-p (_source _session _event)
  "Whether this editor answers SESSION's approval EVENT itself, by its
policy, as SOURCE has it: no other source's requests."
  nil)

(cl-defgeneric romacs-agent-log-source-directory (_source _session)
  "The directory SESSION runs in, as this editor reaches it through
SOURCE, or nil when it reaches none: the chat's `default-directory'."
  nil)

(cl-defgeneric romacs-agent-log-source-commands-p (_source)
  "Whether this editor's session commands (its model, rename, fork, stop
and the others of the chat's menu) act on SOURCE's sessions."
  nil)

(cl-defgeneric romacs-agent-log-source-restorable-p (_source)
  "Whether a chat of SOURCE's is saved with the desktop and restored
\(`romacs-agent-log-desktop-restore'): it is not, as of no source here."
  nil)

(provide 'romacs-agent-source)
;;; romacs-agent-source.el ends here
