;;; romacs-agent-task.el --- Find and message an existing task  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Task status, replies and watches all resolve an existing session and
;; use the same ownership and delivery rules. Delegation creates tasks,
;; and romacs-agent-tools.el registers their MCP commands.

;;; Code:

(require 'cl-lib)
(require 'seq)
(require 'subr-x)
(require 'romacs-mcp)
(require 'romacs-agent-summary)
(require 'romacs-agent-index)
(require 'romacs-agent-queue)
(require 'romacs-agent-events)
(require 'romacs-agent-sent)
(require 'romacs-agent-issues)
(require 'romacs-agent-task-read)
(require 'romacs-agent-wake)

(defun romacs-agent-tools--running-next (summary)
  "What a caller is told to do about the task SUMMARY says, still running."
  (pcase (romacs-agent-summary-wake-rule summary)
    ("none" "It will not wake you: read its result with romacs_task_status when you need it.")
    ("failure" "Only its failure wakes you. Continue independent work or end your turn. Do not poll.")
    ("all" "You are woken once every task you delegated with wake all has ended. Continue independent work or end your turn. Do not poll.")
    (_ "Its end wakes you with its result. Continue independent work or end your turn. Do not poll.")))

(defun romacs-agent-tools--task (summary)
  "The session SUMMARY says (`romacs-agent-summary') as a task record, with
what it does now (`romacs-agent-task-read-progress') and had of its parent's
messages (`romacs-agent-task-read-messages'); one still running says what to
do next, and one whose plan offer waits on its user says so (planOffered)."
  (let* ((null (lambda (v) (or v :null)))
         (status (romacs-agent-tools--status summary))
         (task (romacs-mcp--object
                "taskId" (romacs-agent-summary-id summary) "status" status
                "state" (symbol-name (romacs-agent-summary-state summary)) "title" (romacs-agent-summary-title summary)
                "provider" (romacs-agent-summary-provider summary)
                "harness" (symbol-name (romacs-agent-summary-harness summary))
                "model" (funcall null (or (romacs-agent-summary-model summary)
                                          (romacs-agent-summary-requested-model summary)))
                "role" (funcall null (romacs-agent-summary-role summary))
                "parent" (funcall null (romacs-agent-summary-parent summary))
                "turns" (romacs-agent-summary-turns summary) "result" (funcall null (romacs-agent-summary-reply summary))
                "cost" (funcall null (romacs-agent-summary-cost summary))
                "cwd" (funcall null (romacs-agent-summary-cwd summary))
                "conversation" (romacs-agent-summary-conversation summary)
                "worktree" (funcall null (romacs-agent-summary-worktree summary))
                "branch" (funcall null (romacs-agent-summary-branch summary))
                "pendingApproval" (if (> (romacs-agent-summary-waiting-count summary) 0) t :false)
                "limit" (romacs-agent-tools--limit-object summary)
                "waitingOn" (romacs-agent-tools--waiting-on summary status)
                "next" (if (romacs-agent-tools--goes-by-itself-p summary status)
                           (romacs-agent-tools--running-next summary)
                         :null))))
    (when (romacs-agent-summary-plan-offer-waits summary) (puthash "planOffered" t task))
    (dolist (more (list (romacs-agent-task-read-progress summary) (romacs-agent-task-read-messages summary)))
      (maphash (lambda (key value) (puthash key value task)) more))
    task))

(defun romacs-agent-tools--status-of (arguments)
  "romacs_task_status's answer to ARGUMENTS: the whole record of task
taskId (`romacs-agent-tools--task'), with sentMessages, what became of
the caller's messages to it (`romacs-agent-sent-messages')."
  (romacs-mcp-check-instance arguments)
  (let* ((caller (romacs-agent-tools--caller))
         (mine (and-let* ((caller) (own (romacs-agent-summary caller))) (romacs-agent-summary-messages own))))
    (romacs-agent-tools--told (romacs-agent-tools--resolve (gethash "taskId" arguments))
                              (lambda (id)
                                (let* ((summary (romacs-agent-summary id)) (task (romacs-agent-tools--task summary)))
                                  (puthash "sentMessages"
                                           (romacs-agent-sent-messages id (romacs-agent-summary-messages summary) caller mine)
                                           task)
                                  task)))))

(defconst romacs-agent-tools--ack-keys
  '("taskId" "status" "state" "title" "provider" "harness" "model" "worktree" "branch" "limit" "waitingOn"
    "next" "planOffered" "lastMessageRead" "unreadMessages" "queued")
  "The fields of a task's record (`romacs-agent-tools--task') an action on
it answers with: what its caller acts on next.")

(defun romacs-agent-tools--ack (session &optional result)
  "SESSION's task record as an action on it answers (a message, a reply,
a delegation, a switch, a renewal, a cancel), from its summary as the
action left it: `romacs-agent-tools--ack-keys' and resultChars, its last
result's length, never that result again (it would repeat into the
caller's context each time).  RESULT, a result the caller has not had
yet, goes with it when given.  The whole record is romacs_task_status's."
  (let* ((summary (romacs-agent-summary (romacs-agent-id session)))
         (task (romacs-agent-tools--task summary)) (ack (romacs-mcp--object)))
    (dolist (key romacs-agent-tools--ack-keys)
      (when-let* ((value (gethash key task))) (puthash key value ack)))
    ;; A limit's text is the turn's reply: its result again.
    (when (hash-table-p (gethash "limit" ack)) (remhash "text" (gethash "limit" ack)))
    (puthash "resultChars" (length (or (romacs-agent-summary-reply summary) "")) ack)
    (when result (puthash "result" result ack))
    ack))

(defun romacs-agent-tools--listed-p (summary caller all)
  "Whether the task SUMMARY says is listed for CALLER, including other
delegated tasks with ALL."
  (let ((parent (romacs-agent-summary-parent summary)))
    (or (equal parent caller) (and all parent))))

(defun romacs-agent-tools--visible-prefix (prefix caller)
  "Return stored ids with PREFIX that CALLER can see in the full task list."
  (when (>= (length prefix) 8)
    (cl-remove-if-not
     (lambda (id)
       (when-let* ((summary (romacs-agent-summary id)))
         (romacs-agent-tools--listed-p summary caller t)))
     (romacs-agent-index-prefixed-ids prefix))))

(defun romacs-agent-tools--ask-owner (id)
  "Load session ID if known, its turns counted in full when it loaded from
its records' tail (`romacs-agent-tools--count-turns'); t when found."
  (when-let* ((session (romacs-agent-get id)))
    (romacs-agent-tools--count-turns session)
    t))

(defun romacs-agent-tools--resolve (id)
  "The id of the task named by ID, exact or a unique prefix the caller
sees, asked of its owner (`romacs-agent-tools--ask-owner').  A
`user-error' when none is, or ID names several."
  (if (romacs-agent-tools--ask-owner id) id
    (let ((matches (romacs-agent-tools--visible-prefix id (romacs-agent-tools--caller))))
      (when (cdr matches)
        (user-error "Ambiguous task id %s. Use one of these full ids: %s"
                    id (string-join matches ", ")))
      (or (and matches (romacs-agent-tools--ask-owner (car matches)) (car matches))
          (user-error "No task %s. Call romacs_task_list for task ids." id)))))

(declare-function romacs--journal-turn-count "crates/romacs-vm/src/prims/agent_log.rs" (path))

(defun romacs-agent-tools--count-turns (session)
  "Count SESSION's turns once when it loaded from its records' tail
\(`romacs-agent--turns-partial'): the turn ends in its journal, and an
old chat's in SQLite before its journal's (`romacs-agent-events-seam'),
or, its journal a copy of some of them, whichever are more."
  (when (gethash session romacs-agent--turns-partial)
    (remhash session romacs-agent--turns-partial)
    (let* ((dir (romacs-agent-dir session))
           (journal (and dir (expand-file-name "journal.jsonl" dir)))
           (in-journal (or (and journal (file-regular-p journal) (ignore-errors (romacs--journal-turn-count journal))) 0))
           (seam (romacs-agent-events-seam session))
           (count (pcase seam
                    ('nil in-journal)
                    (`(,end . 0) (+ in-journal (or (romacs-agent-events-turns session end) 0)))
                    (_ (max in-journal (or (romacs-agent-events-turns session) 0))))))
      (when (> count (romacs-agent-turns session))
        (romacs-agent--turns-counted session count)))))

(defun romacs-agent-tools--told (id answer)
  "Return ANSWER applied to ID after ensuring session ID is loaded."
  (romacs-agent-tools--ask-owner id)
  (funcall answer id))

(defun romacs-agent-tools--known (id)
  "Return the task with exact ID or a unique visible prefix matching ID
\(`romacs-agent-tools--resolve'), to act on."
  (romacs-agent-get (romacs-agent-tools--resolve id)))

;;; Message delivery and replies

(defun romacs-agent-tools--cannot-receive (id)
  "Why session ID cannot go on with a message as it is set up now, or nil
when it can: its own check (`romacs-agent--check-continuation'), asked of
it by id, as what it looks at (its supervisor's socket, its directories)
is no fact its summary keeps."
  (condition-case err
      (progn (romacs-agent--check-continuation (or (romacs-agent-get id) (user-error "No session %s" id)))
             nil)
    (user-error (error-message-string err))))

(defun romacs-agent-tools--not-receiving (summary)
  "Why the session SUMMARY says (`romacs-agent-summary') cannot take a
queued message on its current setup, or nil when it can: cancelled; one
starting can (no continuation is checked then, as
`romacs-agent--check-continuation' says); else as its owner says
\(`romacs-agent-tools--cannot-receive')."
  (cond ((romacs-agent-summary-cancelled summary) "it was cancelled")
        ((eq (romacs-agent-summary-state summary) 'starting) nil)
        (t (romacs-agent-tools--cannot-receive (romacs-agent-summary-id summary)))))

(defun romacs-agent-tools--reply-route (sender target)
  "Give SENDER, the calling session, a reply route to the session the
summary TARGET says when a message it received from it permits it."
  (when-let* ((message (and sender target
                            (cl-find (romacs-agent-summary-id target) (romacs-agent-received sender) :test #'equal
                                     :key (lambda (item) (plist-get (plist-get item :from) :session)))))
              ((not (romacs-agent-tools--not-receiving target))))
    (format "Use romacs_task_reply with messageId %s." (plist-get message :id))))

(defun romacs-agent-tools--owner-route (parent caller)
  "Tell CALLER how to ask the task owner PARENT, or the user: the owner,
asked for by id (`romacs-agent-tools--ask-owner'), and the caller as a
sender, read from their summaries.  When the owner cannot take a
message, why."
  (let* ((owner (and (romacs-agent-tools--ask-owner parent) (romacs-agent-summary parent)))
         (sender (and caller (romacs-agent-summary caller)))
         (why (and owner (eq (romacs-agent-tools--send-route owner caller sender) 'send)
                   (or (romacs-agent-tools--not-receiving owner) 'none))))
    (cond ((eq why 'none) "Please ask that session with romacs_task_send.")
          ;; Its own messages received: the caller's record.
          ((romacs-agent-tools--reply-route (and caller (romacs-agent-get caller)) owner))
          (why (format "It cannot take a message now (%s). Please ask the user to arrange it."
                       (string-trim-right why "[ \t\n.]+")))
          (t "Please ask the user to arrange it."))))

(defun romacs-agent-tools--own (session caller what)
  "SESSION, when CALLER delegated it (a caller that is no agent session
owns the sessions none delegated); else a `user-error' saying who may do WHAT."
  (let ((parent (plist-get (romacs-agent-options session) :parent)))
    (unless (equal parent caller)
      (if parent
          (user-error "Task %s belongs to session %s, and among agents only the session that delegated it may %s. %s"
                      (romacs-agent-id session) parent what (romacs-agent-tools--owner-route parent caller))
        (user-error "Session %s is a root session. Ask the user to %s."
                    (romacs-agent-id session) what)))
    session))

(defun romacs-agent-tools--check-message-target (session)
  "Refuse to send to a cancelled SESSION."
  (when (romacs-agent-cancelled session)
    (user-error "Task %s (%s) was cancelled" (romacs-agent-id session) (romacs-agent-title session))))

(defvar romacs-agent-tools--replacing nil
  "The session a `replace' admits into, its messages held meanwhile.")

(defun romacs-agent-tools--replacing-p (session)
  "Whether a `replace' holds SESSION's messages (`romacs-agent-hold-functions')."
  (eq session romacs-agent-tools--replacing))

(add-hook 'romacs-agent-hold-functions #'romacs-agent-tools--replacing-p)

(defun romacs-agent-tools--next-message (child text delivery valid messages replaced)
  "Queue TEXT for CHILD's next turn and return its item.
Hold REPLACED until admission succeeds, then retire those items before
dispatch.  DELIVERY is the expected route, VALID and MESSAGES as in
`romacs-agent-tools--tell'."
  (let (item)
    (let ((romacs-agent-tools--replacing (if replaced child romacs-agent-tools--replacing)))
      ;; Attaching a starting child again would take its supervisor.
      (unless (eq (romacs-agent-state child) 'starting) (romacs-agent--continue child))
      (when (eq delivery 'queued) (romacs-agent-issues-told child))
      (setq item (romacs-agent-send-later child text nil nil valid messages))
      (dolist (old replaced)
        (romacs-agent-sent-record child old 'superseded)
        (romacs-agent--dequeue child old)))
    (when replaced
      (condition-case err (romacs-agent--dispatch child)
        (error
         (unless (memq item (romacs-agent-queue child)) (signal (car err) (cdr err)))
         (romacs-agent--raise child (list :type 'error :text (error-message-string err))))))
    item))

(defun romacs-agent-tools--tell (child text &optional mode valid messages replaced)
  "Send TEXT to CHILD and report what happened to its queue item.
MODE `auto' starts an idle task, steers a running steerable turn, else
queues; `steer' asks to write into the running turn, `interrupt' cuts it
short, `replace' supersedes REPLACED, otherwise send as the next turn.
VALID, when given, is asked before a waiting message goes.  Nil drops
it.  MESSAGES records its senders (`romacs-agent--input').
Return `sent' or `steered' for a write, `interrupting' or `queued' if
waiting, `discarded' if dropped, and nil for empty text."
  (romacs-agent-tools--check-message-target child)
  (unless (string-empty-p (string-trim text))
    (let* ((delivery (romacs-agent-tools--delivery child mode messages))
           (item (pcase delivery
                   ('steered (romacs-agent-send child text nil valid nil messages))
                   ('interrupting (romacs-agent-send-later child text t nil valid messages))
                   (_ (romacs-agent-tools--next-message child text delivery valid messages replaced)))))
      (cond ((eq (romacs-agent-item-held item) 'written) (if (eq delivery 'steered) 'steered 'sent))
            ((not (memq item (romacs-agent-queue child))) 'discarded)
            ((eq delivery 'interrupting)
             (condition-case nil (progn (romacs-agent-interrupt child) 'interrupting)
               (user-error 'queued)))
            (t 'queued)))))

(defun romacs-agent-tools--auto-steer-p (child &optional messages)
  "Whether an automatic send with MESSAGES can steer CHILD's running turn now."
  (let ((state (romacs-agent-driver-state child)))
    (and (eq (romacs-agent-state child) 'running)
         (not (romacs-agent--per-turn-p child))
         (romacs-agent--open-p child nil)
         (romacs-agent--steerable-p child)
         (zerop (hash-table-count (romacs-agent-approvals child)))
         (not (plist-get state :compaction))
         (not (plist-get state :compact-turn))
         (not (eql (plist-get state :stopping-turn) (romacs-agent-turns child)))
         (not (romacs-agent--cwd-gone-p child))
         (not (and (consp messages)
                   (romacs-agent-tools--same-sender-waiting-p
                    child (plist-get (plist-get (car messages) :from) :session)))))))

(defun romacs-agent-tools--delivery (child mode &optional messages)
  "Choose how to try MODE for CHILD with MESSAGES.
Only dispatch decides what goes."
  (let ((busy (memq (romacs-agent-state child) '(running waiting-approval))))
    (cond ((and (eq mode 'auto) (romacs-agent-tools--auto-steer-p child messages)) 'steered)
          ((and busy (eq mode 'steer) (not (romacs-agent--per-turn-p child))) 'steered)
          ((and busy (eq mode 'interrupt)) 'interrupting)
          ((or busy (eq (romacs-agent-state child) 'starting)) 'queued)
          (t 'sent))))

(defun romacs-agent-tools--send-route (target caller sender)
  "Whether CALLER may send to the session the summary TARGET says, needs a
reply, or needs its owner.  SENDER is the calling session's summary, if
known."
  (let ((parent (romacs-agent-summary-parent target))
        (sender-parent (and sender (romacs-agent-summary-parent sender)))
        (id (romacs-agent-summary-id target)))
    (cond ((and caller (or (null parent) (equal id sender-parent))) 'reply)
          ((or (equal parent caller)
               (and parent sender (not (equal caller id)) (equal parent sender-parent)))
           'send)
          (t 'owner))))

(defun romacs-agent-tools--take-contact (sender task arguments)
  "Consume SENDER's permission for one introduction to TASK by ARGUMENTS.
Claim it before delivery can wait or let another call through."
  (when-let* ((sender)
              (grant (gethash sender romacs-agent--contacts))
              ((equal (cdr grant) (gethash "taskId" arguments)))
              ((equal (cdr grant) (romacs-agent-id task)))
              ((eq (romacs-agent-state sender) 'running))
              ((romacs-agent--live-p sender))
              ((romacs-agent--goes-on-p sender))
              ((not (plist-get (romacs-agent-options sender) :parent)))
              ((not (plist-get (romacs-agent-options task) :parent))))
    (unless (and (equal (romacs-agent-tools--send-mode arguments) "auto")
                 (not (gethash "inReplyTo" arguments)))
      (user-error "First contact requires mode auto and no inReplyTo"))
    (when (string-blank-p (or (gethash "message" arguments) "")) (user-error "message is empty"))
    (romacs-agent-tools--check-message-target task)
    (remhash sender romacs-agent--contacts)
    t))

(defun romacs-agent-tools--message-to (sender target text mode &optional in-reply-to by-user)
  "Send TEXT from SENDER (a session, or nil) to TARGET as a message by MODE
\(`romacs-agent-tools--send-modes'), answering IN-REPLY-TO when given;
BY-USER, SENDER's user wrote it.  A sibling's parent gets a copy with
its next wake.  Answer TARGET's task record (`romacs-agent-tools--ack')
and the message's id and number."
  (when (string-empty-p (string-trim (or text ""))) (user-error "message is empty"))
  (unless (member mode (cons "steer" romacs-agent-tools--send-modes))
    (user-error "mode must be one of %s" (string-join romacs-agent-tools--send-modes ", ")))
  (let* ((caller (and sender (romacs-agent-id sender)))
         (kind (romacs-agent-tools--kind sender target))
         (numbered (romacs-agent-sent-numbered target (romacs-agent-tools--message kind sender in-reply-to by-user)))
         (message (if (equal mode "queue") (plist-put (copy-sequence numbered) :explicit-queue t) numbered))
         (replaced (and (equal mode "replace") (romacs-agent-tools--waiting-from target caller)))
         (delivery (romacs-agent-tools--tell target text (intern mode) nil (list message) replaced)))
    ;; Text no harness takes is never copied: it would ride every wake after.
    (when (and (equal kind "sibling") (romacs-agent--encodable-p (romacs-agent-item text)))
      (let ((parent (plist-get (romacs-agent-options target) :parent)))
        (puthash parent (append (gethash parent romacs-agent-tools--copies) (list (list sender target mode text)))
                 romacs-agent-tools--copies)))
    (let ((record (romacs-agent-sent-acked (romacs-agent-tools--ack target) message)))
      ;; What became of it, a steer asked for included: T3 Code's delivery.
      (puthash "delivery" (symbol-name delivery) record)
      record)))

(defun romacs-agent-tools--send (arguments)
  "Send ARGUMENTS' message to the caller's task, sibling or chosen contact.
Copy a sibling message to the common parent."
  (romacs-mcp-check-instance arguments)
  (let* ((caller (romacs-agent-tools--caller))
         (task (romacs-agent-tools--known (gethash "taskId" arguments)))
         (sender (and caller (romacs-agent-get caller)))
         (target (romacs-agent-summary-held task)))
    (pcase (romacs-agent-tools--send-route target caller (and sender (romacs-agent-summary-held sender)))
      ('reply (unless (romacs-agent-tools--take-contact sender task arguments)
                (user-error "You cannot send messages to session %s. %s"
                            (romacs-agent-id task)
                            (or (romacs-agent-tools--reply-route sender target) "Please ask the user."))))
      ('owner (romacs-agent-tools--own task caller "send it messages")))
    (romacs-agent-tools--message-to sender task (gethash "message" arguments)
                                    (romacs-agent-tools--send-mode arguments) (gethash "inReplyTo" arguments))))

(defun romacs-agent-tools--reply-ids (prefix received)
  "Return up to eight ids from RECEIVED, putting PREFIX matches first.
Order matches and the remaining ids by most recent first."
  (let ((groups (seq-group-by (lambda (id) (string-prefix-p prefix id))
                              (mapcar (lambda (message) (plist-get message :id)) received))))
    (seq-take (append (alist-get t groups) (alist-get nil groups)) 8)))

(defun romacs-agent-answer (session id text &optional mode by-user)
  "Answer the message ID SESSION received with TEXT, routed to its sender
whatever it is to SESSION, by MODE (`romacs-agent-tools--send-modes',
default queue), linked to ID.  BY-USER: SESSION's user wrote it (its
chat), said so to the sender, and SESSION's journal keeps that it was
answered.  Return the sender's task record with the answer's messageId;
a `user-error' for a message SESSION did not receive, one from outside
Romacs (its own channel's reply line says how), or a sender gone."
  (let* ((message (or (romacs-agent-received-message session id)
                      (if-let* ((received (romacs-agent-received session)))
                          (user-error "No received message %s. Use a full messageId: %s" id
                                      (string-join (romacs-agent-tools--reply-ids id received) ", "))
                        (user-error "No message %s. This session has no received message ids." id))))
         (sender-id (plist-get (plist-get message :from) :session))
         (sender (cond ((null sender-id)
                        ;; Its own channel's, when it came by one: the call to copy.
                        (user-error "Message %s came from outside Romacs. %s" id
                                    (romacs-agent--message-reply-line message session)))
                       ;; One a start left a row: loaded, to be answered.
                       ((romacs-agent-get sender-id))
                       (t (user-error "Message %s's sender, session %s, is gone" id sender-id))))
         ;; Its note first able to go: never an answer sent and its note lost.
         (record (progn (when by-user (romacs-agent--check-note session))
                        (romacs-agent-tools--message-to session sender text (or mode "queue") id by-user))))
    ;; An agent's answer is its tool call, in its journal; its user's is
    ;; this note.
    (when by-user
      (romacs-agent--note session (romacs-mcp--object "type" "replied" "message" id "reply" (gethash "messageId" record)
                                                      "byUser" t)))
    record))

(defun romacs-agent-tools--reply (arguments)
  "Answer the message messageId the caller received (`romacs-agent-answer')."
  (romacs-mcp-check-instance arguments)
  (romacs-agent-answer (or (when-let* ((id (romacs-agent-tools--caller))) (romacs-agent-get id))
                           (user-error "romacs_task_reply answers a message an agent session received: you are none"))
                       (or (gethash "messageId" arguments) (user-error "messageId is required"))
                       (gethash "text" arguments) (romacs-agent-tools--send-mode arguments)))

(provide 'romacs-agent-task)
;;; romacs-agent-task.el ends here
