;;; romacs-agent-delegate.el --- Task delegation, messaging, and queries -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Task delegation, worktree isolation, inter-session messaging and reply
;; routing, task record projection and prefix resolution, task listing,
;; switching, renewal, cancellation, and interactive adoption commands.

;;; Code:
(require 'cl-lib)
(require 'seq)
(require 'romacs-mcp)
(require 'romacs-agent-session)
(require 'romacs-agent-summary)
(require 'romacs-agent-index)
(require 'romacs-agent-worktree)
(require 'romacs-agent-renew)
(require 'romacs-agent-issues)
(require 'romacs-agent-task)
(require 'romacs-agent-task-read)
(require 'romacs-agent-history-read)
(require 'romacs-agent-wake)
(require 'romacs-agent-sent)

;;; Delegation (T3 Code's delegate_task, task_status, task_cancel)
;;
;; A session delegates a task to a child session under any instance of any
;; harness: `wait' answers when the child's turn ends (deferred: the editor
;; keeps running), `async' answers at once and wakes the parent with the
;; child's result when it ends, as T3 Code wakes a parent thread.  A wake
;; is sent once per child turn: the child's directory records the journal
;; seq last delivered once the parent's harness has it (`woken'), and each
;; end a `wait' answered with (`answered'), so a server restarted meanwhile
;; delivers what it missed, and a replay never repeats one.

(defconst romacs-agent-tools--child-note
  "You are a delegated task: your parent sees only your final reply.  Do the work yourself, \
start no delegated tasks unless your task says to, and end with a self-contained result.  A later \
turn your parent need not act on (no landing, decision or blocker) may end with a one-paragraph \
reply starting [quiet]: it wakes no one, and your parent can still read it."
  "What a delegated session is told after its task: in its first message,
not its system prompt, which stays its parent's.")

(defun romacs-agent-tools--brief (role task)
  "What a child is started on: TASK, as the ROLE sub-agent when one is
named, then `romacs-agent-tools--child-note'; an empty TASK stays empty."
  (if (string-empty-p (string-trim task)) task
   (concat (if (and role (not (string-empty-p role))) (format "Act as the %s sub-agent for this task.\n\n" role) "")
          task "\n\n" romacs-agent-tools--child-note)))

(defun romacs-agent-tools--answer-request (arguments)
  "Answer the request of a task the caller delegated, as its user would:
allow (with answers to its questions) or deny with a message."
  (romacs-mcp-check-instance arguments)
  (let* ((caller (romacs-agent-tools--caller))
         (child (romacs-agent-tools--own (romacs-agent-tools--known (gethash "taskId" arguments)) caller "answer it"))
         (answers (gethash "answers" arguments))
         (allow (not (eq (gethash "allow" arguments) :false))))
    (romacs-agent-respond child (gethash "requestId" arguments)
                          (if (and allow (hash-table-p answers) (> (hash-table-count answers) 0))
                              (list :answers (let ((alist nil))
                                               (maphash (lambda (question answer) (push (cons question answer) alist))
                                                        answers)
                                               (nreverse alist)))
                            allow)
                          (gethash "message" arguments)
                          (list :kind 'user :login (user-login-name) :client (format "task %s" caller)))
    (romacs-agent-tools--ack child)))

(defun romacs-agent-tools--wait (child timeout-ms arrived)
  "A deferred answer: CHILD's task record (`romacs-agent-tools--ack') once
its turn ends, asks for an approval, or TIMEOUT-MS passes (the child goes
on; its end then wakes the parent).  An end its parent has not had yet
is this answer's to give, in place of its wake: its result goes with
the record, cut as a wake's.  The wait ends within the session relay's
reply timeout, counted from the request's ARRIVED time, which would
otherwise withdraw the call (and retire this wait) and drop its answer."
  (let ((parent (plist-get (romacs-agent-options child) :parent))
        (deadline (min (+ (float-time) (/ (or timeout-ms 600000) 1000.0))
                       (+ arrived (max 1 (- romacs-agent-reply-timeout 5))))))
    (romacs-mcp-defer
     (lambda ()
       (let* ((summary (romacs-agent-summary-held child))
              (status (romacs-agent-tools--status summary)) (seq (romacs-agent-summary-done-seq summary)))
         ;; Waiting on its watches alone, its turn is over: its result too.
         (cond ((or (member status '("completed" "failed" "limited"))
                    (and (equal status "waiting") (not (romacs-agent-tools--at-work-p summary))))
                (let ((result (when (romacs-agent-tools--claim-end child seq parent)
                                (romacs-agent-tools--wake-result (romacs-agent-id child)
                                                                 (or (romacs-agent-summary-reply summary) "")))))
                  (list (romacs-agent-tools--ack child result))))
               ((and (member status '("cancelled" "waiting"))
                     (not (romacs-agent-tools--goes-by-itself-p summary status)))
                (list (romacs-agent-tools--ack child)))
               ((> (float-time) deadline)
                (let ((ack (romacs-agent-tools--ack child))) (puthash "waitTimedOut" t ack) (list ack))))))
     deadline)))

(defun romacs-agent-tools--wake-waits (_session _event)
  "A wait answers when its child's status changes: every session event
asks the woken deferred requests again (`romacs-mcp-defer')."
  (romacs-mcp-deferred-wake))

(add-hook 'romacs-agent-event-functions #'romacs-agent-tools--wake-waits)

(defun romacs-agent-tools--delegated (child arguments arrived prompted)
  "What romacs_delegate_task ARGUMENTS, arrived at ARRIVED, answer with
CHILD: its record once started (PROMPTED as `romacs-agent-tools--started'
says), or its end for mode wait.  A cancelled task returns its record at once."
  (if (romacs-agent-summary-cancelled (romacs-agent-summary-held child))
      (let ((ack (romacs-agent-tools--ack child)))
        (puthash "note" (format "Task %s is cancelled: nothing was sent to it." (romacs-agent-id child)) ack)
        ack)
    (romacs-agent-tools--started
     child (lambda ()
             (if (equal (gethash "mode" arguments) "wait")
                 (romacs-agent-tools--wait child (gethash "timeoutMs" arguments) arrived)
               (romacs-agent-tools--ack child)))
     prompted)))

(defun romacs-agent-tools--delegate (arguments)
  "Start a child session on ARGUMENTS' task, or find the one this caller
started with the same clientRequestId.  The child runs on the instance
its target names, else on its delegating session's own (claude to
claude, codex to codex); a caller that is no agent session gets the
default instance.  With isolation \"worktree\" it runs in a new
worktree of its directory's repository (`romacs-agent-worktree-create');
with resume it goes on with that conversation of the instance's
\(`romacs-agent-tools--adopt')."
  (romacs-mcp-check-instance arguments)
  (let* ((parent (romacs-agent-tools--caller))
         (delegating (and parent (romacs-agent-summary parent)))
         (request (gethash "clientRequestId" arguments))
         (target (gethash "target" arguments (romacs-mcp--object)))
         (options (gethash "options" target (romacs-mcp--object)))
         ;; New work draws on its delegating session's harness's pool; a
         ;; conversation resumed is its own account's.
         (provider (if (gethash "provider" target) (romacs-agent-pool-name (gethash "provider" target))
                     (and delegating (romacs-agent-summary-harness delegating))))
         (pinned (or (gethash "provider" target) (and delegating (romacs-agent-summary-provider delegating))))
         ;; Refused before anything starts, or any worktree is made.
         (wake (romacs-agent-tools--wake-arg (gethash "wake" arguments)))
         (cwd (or (gethash "cwd" arguments)
                  (and delegating (romacs-agent-summary-cwd delegating))
                  default-directory))
         ;; This request's arrival: a deferred answer runs with none active.
         (arrived (or (plist-get romacs-mcp--active :arrived) (float-time)))
         (start-options (list :model (gethash "model" target)
                              :effort (or (gethash "reasoningEffort" options) (gethash "effort" options))
                              :role (gethash "role" arguments) :parent parent :request request :wake wake))
         (start (lambda (cwd &rest worktree)
                  (romacs-agent-start
                   cwd (romacs-agent-tools--brief (gethash "role" arguments) (gethash "task" arguments))
                   (gethash "title" arguments) provider (append start-options worktree))))
         (answer (lambda (child &optional prompted)
                   (romacs-agent-tools--delegated child arguments arrived prompted)))
         (known (and request (romacs-agent-requested parent request)))
         ;; A brief is sent: its answer waits for the task to have it.
         (briefed (let ((task (gethash "task" arguments))) (and (stringp task) (not (string-empty-p task))))))
    (cond (known (funcall answer known))
          ((gethash "resume" arguments)
           (funcall answer (romacs-agent-tools--adopt arguments pinned start-options)))
          ((equal (gethash "isolation" arguments) "worktree")
           ;; A child that cannot start leaves no worktree behind.
           (romacs-agent--start-instance provider)
           (romacs-agent-tools--isolated (romacs-agent-tools--isolating (cons parent request) cwd start)
                                         (lambda (child) (funcall answer child briefed))))
          (t (funcall answer (funcall start cwd) briefed)))))

(defun romacs-agent-tools--same-directory-p (a b)
  (equal (file-name-as-directory (file-truename a)) (file-name-as-directory (file-truename b))))

(defun romacs-agent-tools--adopt (arguments provider options)
  "The caller's task going on with the conversation ARGUMENTS' resume
names, of instance PROVIDER, in its own directory cwd, started with
OPTIONS: imported (`romacs-agent-import') with task as its next message,
as is, no brief around it.  A conversation a session already goes on
with is that task, sent nothing, when the caller delegated it, and
refused otherwise.  Its transcript is found as the history finds one."
  (let* ((thread (gethash "resume" arguments))
         (cwd (or (gethash "cwd" arguments)
                  (user-error "resume needs cwd: the directory conversation %s was held in" thread)))
         (instance (romacs-agent--start-instance provider))
         (harness (plist-get instance :harness))
         (config-dir (romacs-agent--config-dir instance))
         (known (romacs-agent--conversation harness config-dir thread)))
    (when (equal (gethash "isolation" arguments) "worktree")
      (user-error "resume goes on in the conversation's own directory: isolation worktree does not apply"))
    (if known
        (romacs-agent-tools--own known (plist-get options :parent) "take it over")
      (let ((item (or (romacs-agent-history-find harness config-dir thread)
                      (user-error "No %s conversation %s in %s: name the instance that ran it as target.provider"
                                  (plist-get (romacs-agent--driver-of harness) :display) thread
                                  (romacs-agent--home harness config-dir)))))
        (unless (plist-get item :cwd)
          (user-error "Conversation %s names no directory it was held in: it cannot be resumed" thread))
        (unless (romacs-agent-tools--same-directory-p (plist-get item :cwd) cwd)
          (user-error "Conversation %s was held in %s: give that directory as cwd" thread (plist-get item :cwd)))
        (let ((child (romacs-agent-import harness thread (plist-get item :path) (expand-file-name cwd)
                                          (or (gethash "title" arguments) (plist-get item :title) (romacs-agent--short thread))
                                          (plist-get instance :name) config-dir
                                          (romacs-agent--instance-options instance options))))
          (romacs-agent-tools--tell child (gethash "task" arguments))
          child)))))

(defconst romacs-agent-tools--row-result 300
  "The most of a task's result a row of romacs_task_list carries.")

(defconst romacs-agent-tools--row-dropped '("next" "workers" "activity" "turnStartedAt" "contextUsed" "contextWindow")
  "The fields of a task's record (`romacs-agent-tools--task') a row of
romacs_task_list leaves out: advice, and progress romacs_task_status has.")

(defun romacs-agent-tools--row (summary)
  "The task record of the session SUMMARY says, as romacs_task_list shows
it: its result's head and length, its workers counted (workerCount, and
activeWorkers still going on), and no advice."
  (let* ((task (romacs-agent-tools--task summary)) (result (gethash "result" task)))
    (dolist (key romacs-agent-tools--row-dropped) (remhash key task))
    (puthash "workerCount" (length (romacs-agent-summary-children-rows summary)) task)
    (puthash "activeWorkers" (romacs-agent-task-read-workers-active summary) task)
    (when (stringp result)
      (puthash "resultChars" (length result) task)
      (when (> (length result) romacs-agent-tools--row-result)
        (puthash "result" (concat (substring result 0 romacs-agent-tools--row-result) "…") task)))
    task))

(defun romacs-agent-tools--list-statuses (status)
  "romacs_task_list's STATUS argument as the words it keeps, active
spelled out (running, waiting or watching): nil (no filter) for none
given or an empty array.  A `user-error' when it is neither a string nor
an array of strings: the schema's anyOf is the handler's to check."
  (let ((words (cond ((memq status '(nil :null)) nil)
                     ((stringp status) (list status))
                     ((and (vectorp status) (cl-every #'stringp status)) (append status nil))
                     (t (user-error "status must be a string or an array of strings")))))
    (mapcan (lambda (word) (if (equal word "active") (list "running" "waiting" "watching") (list word))) words)))

(defun romacs-agent-tools--list-filter (arguments)
  "A predicate on summaries for romacs_task_list's ARGUMENTS: status, a
status or state key or a list of them (`romacs-agent-tools--list-statuses'),
and titleContains, a part of the title in any case."
  (let* ((wanted (romacs-agent-tools--list-statuses (gethash "status" arguments)))
         (part (let ((part (gethash "titleContains" arguments))) (and (stringp part) (downcase part)))))
    (lambda (summary)
      (and (or (null wanted)
               (member (romacs-agent-tools--status summary) wanted)
               (member (symbol-name (or (romacs-agent-summary-state-key summary) 'idle)) wanted))
           (or (null part) (string-search part (downcase (or (romacs-agent-summary-title summary) ""))))))))

(defun romacs-agent-tools--list-tasks (arguments)
  "The summaries romacs_task_list's ARGUMENTS ask for, filtered
\(`romacs-agent-tools--list-filter'), not yet sorted: parent's children
\(a task id, exact or a prefix), else the caller's tasks, or with all
every delegated task."
  (let* ((caller (romacs-agent-tools--caller))
         (all (eq (gethash "all" arguments) t))
         (parent (let ((parent (gethash "parent" arguments)))
                   (and (stringp parent) (romacs-agent-tools--resolve parent))))
         (keep (romacs-agent-tools--list-filter arguments)))
    (cl-remove-if-not (lambda (summary)
                        (and (or parent (romacs-agent-tools--listed-p summary caller all)) (funcall keep summary)))
                      ;; An agent's own tasks alone: others' rows are passed over on disk.
                      (romacs-agent-tools--listing (or parent (and (not all) caller))))))

(defun romacs-agent-tools--list (arguments)
  "The caller's tasks, or with all every session's, or with parent that
task's own, filtered as ARGUMENTS ask (`romacs-agent-tools--list-tasks'),
most recently active first, as rows (`romacs-agent-tools--row'), from
their summaries (`romacs-agent-summary'): a restarted server lists them
all, those left unloaded as their rows have them."
  (romacs-mcp-check-instance arguments)
  (let* ((limit (max 1 (min 200 (or (gethash "limit" arguments) romacs-agent-tools--list-page))))
         (offset (max 0 (or (gethash "offset" arguments) 0)))
         (tasks (romacs-agent-tools--list-tasks arguments))
         ;; Stable: those as recent stay in the listing's order.
         (sorted (sort tasks (lambda (a b) (> (or (romacs-agent-summary-last-time a) 0)
                                              (or (romacs-agent-summary-last-time b) 0)))))
         (total (length sorted))
         ;; Rows made for the page alone: a long history stays one answer.
         (page (seq-take (nthcdr offset sorted) limit)))
    (romacs-mcp--object
     "tasks" (vconcat (mapcar #'romacs-agent-tools--row page))
     "total" total
     "nextOffset" (if (< (+ offset limit) total) (+ offset limit) :null))))

(defconst romacs-agent-tools--list-page 50
  "The rows romacs_task_list answers by default: a page, not every task.")

(defun romacs-agent-tools--listing (&optional parent)
  "Every session's summary, or with PARENT its direct children's
\(`romacs-agent-summaries-under'), in the order the task list takes them
before it sorts by recency: the loaded ones by their directories, newest
first, as `romacs-agent-sessions' orders them, then those known by their
rows, as the store lists them."
  (let ((loaded nil) (rows nil))
    (dolist (summary (if parent (romacs-agent-summaries-under parent) (romacs-agent-summary nil)))
      (if (gethash (romacs-agent-summary-id summary) romacs-agent--sessions) (push summary loaded) (push summary rows)))
    (nconc (sort (nreverse loaded) (lambda (a b) (string> (or (romacs-agent-summary-dir a) "")
                                                          (or (romacs-agent-summary-dir b) ""))))
           (nreverse rows))))

(defun romacs-agent-tools--started (child then &optional prompted)
  "A deferred answer: THEN's, once CHILD's supervisor is attached (or a
per-turn harness, which has none between turns, is created), and, when
PROMPTED (a task started with its brief), once its supervisor has the
brief: an editor stopped right after leaves no task that never had it.
The call's failure when it never started, an end then answered, so it
wakes no one besides."
  (let ((next nil))
    (romacs-mcp-defer
     (lambda ()
       (cond (next (funcall next))
             ((eq (romacs-agent-state child) 'unstarted)
              (romacs-agent-tools--answer child (romacs-agent-done-seq child))
              (user-error "Task %s (%s) did not start: %s" (romacs-agent-id child) (romacs-agent-title child)
                          (romacs-agent-reply child)))
             ;; Its harness gone before it had its brief: it never will.
             ((and prompted (not (romacs-agent--per-turn-p child)) (not (romacs-agent-input-seq child))
                   (eq (romacs-agent-state child) 'ended)
                   (not (process-live-p (romacs-agent-connection child))))
              ;; The caller has the failure: its end wakes no one besides.
              (romacs-agent-tools--answer child (romacs-agent-done-seq child))
              (user-error "Task %s (%s) ended before it had its brief: %s" (romacs-agent-id child)
                          (romacs-agent-title child) (or (romacs-agent-reply child) "its harness exited")))
             ((and (or (process-live-p (romacs-agent-connection child)) (romacs-agent--per-turn-p child)
                       (not (eq (romacs-agent-state child) 'starting)))
                   (or (not prompted) (romacs-agent--per-turn-p child) (romacs-agent-input-seq child)))
              (let ((value (funcall then)))
                (if (eq (car-safe value) 'romacs-mcp--deferred)
                    (progn (romacs-mcp-deferred-retime (nth 2 value)) (funcall (setq next (cadr value))))
                  (list value)))))))))

(defun romacs-agent-tools--switch (arguments)
  "Go on with the task taskId (the caller's own session by default) under
instance provider (default its own: a model or effort changes in place):
of its harness, the same session and conversation, once its running turn
ends; of another, the same session in a new conversation there, briefed
on this one (`romacs-agent-switch-harness-soon')."
  (romacs-mcp-check-instance arguments)
  (let* ((caller (romacs-agent-tools--caller))
         (task (romacs-agent-tools--known
                (or (gethash "taskId" arguments) caller (user-error "taskId is required: you are no session"))))
         (id (romacs-agent-id task))
         (provider (or (gethash "provider" arguments) (romacs-agent-provider task)))
         (instance (or (romacs-agent--configured provider) (user-error "No agent provider %s" provider)))
         (model (gethash "model" arguments)) (effort (gethash "effort" arguments))
         (next (gethash "next" arguments)))
    (unless (equal id caller) (romacs-agent-tools--own task caller "move it"))
    (if (eq (plist-get instance :harness) (romacs-agent-harness task))
        (let ((wanted (romacs-agent--wanted task))
              (verb (if (equal provider (romacs-agent-provider task)) "change" "move")))
          ;; One change waits at a time: this one replaces a harness switch.
          (romacs-agent-run-on task provider (or model (plist-get wanted :model)) (or effort (plist-get wanted :effort)))
          (when (and next (not (string-empty-p (string-trim next))))
            (if (equal id caller)
                ;; Its own next step: its own words.
                (romacs-agent-tools--tell task next)
              (romacs-agent-tools--message-to (romacs-agent-get caller) task next "queue")))
          (let ((record (romacs-agent-tools--ack task)))
            (puthash "next" (if (equal id caller)
                                (format "You %s once this turn ends, the same conversation: end your turn now." verb)
                              (format "It %ss once its running turn ends, the same conversation; its next end wakes you as before."
                                      verb))
                     record)
            record))
      ;; Another harness: the same task, in a new conversation there.
      (let* ((when (romacs-agent-switch-harness-soon task (romacs-agent-pool-name provider) model effort next))
             (record (romacs-agent-tools--ack task)))
        (puthash "next" (cond ((equal id caller) "You switch once this turn ends: end your turn now. Your next turn there starts on a brief of this one.")
                              ((eq when 'now) "It switches now: the same task, a new conversation there on a brief of this one; its next end wakes you as before.")
                              (t "It switches once its running turn ends, the same task; its next end wakes you as before."))
                 record)
        record))))

(defvar romacs-agent-tools--making (make-hash-table :test #'equal)
  "A caller's (PARENT . CLIENT-REQUEST-ID) to its isolated task being made:
the same request repeated meanwhile waits for that one.")

(defun romacs-agent-tools--isolating (key cwd start)
  "The making of KEY's isolated task, a cell whose car becomes (:child
SESSION) or (:error MESSAGE): CWD's worktree made in the background, then
the child START starts in it, whether or not anyone still waits."
  (or (and (cdr key) (gethash key romacs-agent-tools--making))
      (let ((cell (list nil)))
        (when (cdr key) (puthash key cell romacs-agent-tools--making))
        (romacs-agent-worktree-create
         cwd (lambda (made)
               (remhash key romacs-agent-tools--making)
               (setcar cell
                       (cond
                        ((plist-get made :error) made)
                        ;; Its parent cancelled meanwhile: no writer starts under it.
                        ((when-let* ((parent (and (car key) (romacs-agent-loaded (car key)))))
                           (romacs-agent-cancelled parent))
                         (list :error (format "Worktree %s (branch %s) was made, but the task that asked for it was cancelled"
                                              (plist-get made :path) (plist-get made :branch))))
                        (t
                         (condition-case err
                             (list :child (funcall start (plist-get made :cwd) :worktree (plist-get made :path)
                                                   :branch (plist-get made :branch)))
                           (error (list :error (format "Worktree %s (branch %s) was made, but the child did not start: %s"
                                                       (plist-get made :path) (plist-get made :branch)
                                                       (error-message-string err))))))))))
        cell)))

(defun romacs-agent-tools--isolated (cell answer)
  "A deferred answer: ANSWER's value for the child CELL comes to hold, or
CELL's error as the call's."
  (let ((next nil))
    (romacs-mcp-defer
     (lambda ()
       (let ((made (car cell)))
         (cond (next (funcall next))
               ((null made) nil)
               ((plist-get made :error) (user-error "%s" (plist-get made :error)))
               (t (let ((value (funcall answer (plist-get made :child))))
                    (if (eq (car-safe value) 'romacs-mcp--deferred)
                        (progn (romacs-mcp-deferred-retime (nth 2 value)) (funcall (setq next (cadr value))))
                      (list value))))))))))

(defun romacs-agent-tools--renew (arguments)
  "Renew the task taskId (the caller's own session by default): now, or
once its running turn ends (`romacs-agent-renew-soon')."
  (romacs-mcp-check-instance arguments)
  (let* ((caller (romacs-agent-tools--caller))
         (task (romacs-agent-tools--known
                (or (gethash "taskId" arguments) caller (user-error "taskId is required: you are no session"))))
         (own (equal (romacs-agent-id task) caller)))
    (unless own (romacs-agent-tools--own task caller "renew it"))
    (let ((when (romacs-agent-renew-soon task (or (gethash "why" arguments) (if own "its own" "its parent's"))))
          (record (romacs-agent-tools--ack task)))
      (puthash "next" (cond (own "You renew once this turn ends: end your turn now. Your next message carries a brief.")
                            ((eq when 'now) "It renews now; your next message to it carries a brief of its conversation.")
                            (t "It renews once its running turn ends; its next end wakes you as before."))
               record)
      record)))

(defun romacs-agent-tools--subtree (session)
  "Return SESSION and its descendants that still need cancellation.
Visit even a finished coordinator, since its children may still run.
Read the recorded links once, then walk them and the live children
without waiting again.  Load an absent session only if its supervisor
still has a socket."
  (let ((recorded (romacs-agent-index-children))
        (todo (list (romacs-agent-id session))) (seen nil) (found nil))
    (while todo
      (let ((id (pop todo)))
        (unless (member id seen)
          (push id seen)
          (when-let* ((at (if (equal id (romacs-agent-id session)) session
                            (or (romacs-agent-loaded id)
                                (and (file-exists-p (romacs-agent--host-socket id)) (romacs-agent-load-session id)))))
                      ((not (romacs-agent-cancelled at))))
            (push at found))
          (setq todo (append (mapcar #'romacs-agent-id (gethash id romacs-agent--children))
                             (gethash id recorded)
                             todo)))))
    (nreverse found)))

(defun romacs-agent-tools--cancel (arguments)
  "Cancel the task ARGUMENTS name and every task under it: all marked
first, so none's end wakes a parent being cancelled, then each stopped."
  (romacs-mcp-check-instance arguments)
  (let* ((child (romacs-agent-tools--known (gethash "taskId" arguments)))
         (tree (progn (romacs-agent-tools--own child (romacs-agent-tools--caller) "cancel it")
                      (romacs-agent-tools--subtree child))))
    (dolist (task tree)
      (setf (romacs-agent-cancelled task) t)
      (romacs-agent--clear-queue task)
      ;; A restarted server knows it was cancelled.
      (with-temp-file (expand-file-name "cancelled" (romacs-agent-dir task))))
    (dolist (task tree)
      ;; An idle one has no end of a run to tell its views.
      (romacs-agent--raise task (list :type 'status :text "cancelled"))
      (romacs-agent-stop task))
    (romacs-agent-tools--ack child)))

(defun romacs-agent-tools--adopt-task (arguments)
  "Make the caller task taskId's parent (`romacs-agent-adopt-session') by
ARGUMENTS' wake and steal, once its records are folded
\(`romacs-agent-tools--told'): answer its short record, its parent before
too."
  (romacs-mcp-check-instance arguments)
  (let ((caller (or (romacs-agent-tools--caller)
                    (user-error "romacs_task_adopt makes the calling agent session a parent: you are none"))))
    (romacs-agent-tools--told
     (romacs-agent-tools--resolve (gethash "taskId" arguments))
     (lambda (id)
       (let* ((before (romacs-agent-tools--parent-id id))
              (child (romacs-agent-adopt-session id caller (gethash "wake" arguments)
                                                 (eq (gethash "steal" arguments) t)))
              (record (romacs-agent-tools--ack child)))
         (puthash "parent" caller record)
         (puthash "previousParent" (or before :null) record)
         (puthash "wake" (romacs-agent-tools--wake-rule child) record)
         record)))))

(defun romacs-agent-tools--name (id)
  "Session ID's title, or ID."
  (or (when-let* ((session (romacs-agent-get id t))) (romacs-agent-title session)) id))

(defun romacs-agent-read-session (prompt &optional exclude predicate)
  "Read a session's id with PROMPT, by title and id, excluding EXCLUDE.
When PREDICATE is given, offer only sessions whose summaries it accepts."
  (let* ((ids (make-hash-table :test #'equal))
         (names (cl-loop for summary in (romacs-agent-tools--listing)
                         for id = (romacs-agent-summary-id summary)
                         when (and (not (equal id exclude)) (or (not predicate) (funcall predicate summary)))
                         collect (let ((name (format "%s  %s" (or (romacs-agent-summary-title summary) "") id)))
                                   (puthash name id ids)
                                   name))))
    (when (and predicate (null names)) (user-error "No matching agent sessions"))
    (gethash (romacs-agent--read-ordered prompt names nil nil t) ids)))

(defun romacs-agent-read-adoption (&optional child)
  "Read the arguments of `romacs-agent-adopt': CHILD, a session's id (read
when nil), its new parent's, and, when another session owns CHILD,
whether to take it over."
  (let* ((child (or child (romacs-agent-read-session "Adopt session: ")))
         (parent (romacs-agent-read-session (format "Parent of %s: " (romacs-agent-tools--name child)) child))
         (old (romacs-agent-tools--parent-id child)))
    (list child parent
          (and old (not (equal old parent))
               (y-or-n-p (format "%s belongs to %s.  Take it over? "
                                 (romacs-agent-tools--name child) (romacs-agent-tools--name old)))))))

(defun romacs-agent-adopt (child parent &optional steal)
  "Make session PARENT the parent of session CHILD, both ids
\(`romacs-agent-adopt-session'), taking CHILD from the session that owns
it with STEAL.  Interactively, read both, asked before taking it over."
  (interactive (romacs-agent-read-adoption))
  (romacs-agent-adopt-session child parent nil steal)
  (message "%s now runs under %s" (romacs-agent-tools--name child) (romacs-agent-tools--name parent)))

(defun romacs-agent-tools--read (arguments)
  "romacs_task_read: a page of the history of the task ARGUMENTS name
\(taskId, exact or a prefix; default the caller's own session), as
`romacs-agent-task-read' pages it, under its task record without its
result (resultChars says its length)."
  (romacs-mcp-check-instance arguments)
  (let* ((named (gethash "taskId" arguments))
         (id (if (stringp named) (romacs-agent-tools--resolve named)
               (or (romacs-agent-tools--caller) (user-error "Name a taskId: this caller is no session"))))
         (session (or (romacs-agent-get id) (user-error "No task %s" id)))
         (page (romacs-agent-task-read session arguments))
         (task (romacs-agent-tools--task (romacs-agent-summary id)))
         (result (gethash "result" task)))
    (puthash "resultChars" (if (stringp result) (length result) 0) task)
    (remhash "result" task)
    (puthash "task" task page)
    page))

(provide 'romacs-agent-delegate)
;;; romacs-agent-delegate.el ends here
