;;; romacs-agent-summary.el --- A session's state as plain data  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; What a session's views read of it, as plain data: its store row's
;; fields and what goes on in it now, from the session's own facts, never
;; a chat's.  A session's owner publishes it, and the board, menus,
;; switcher, MCP tools and agents service read it rather than the live
;; `romacs-agent' record, which holds processes, buffers and timers.  A
;; tool that names a session by id asks its owner for it first, loaded
;; (`romacs-agent-tools--resolve'): a row alone has no turns or reply.  A
;; tagged list of strings without text properties, so `prin1' and `read',
;; or any message between VMs, carry it whole.  Each slot is read
;; through the live computation that already makes it: no rule is
;; restated here.
;;
;; A view of another machine's sessions reads them from its source
;; (`romacs-agent-log--source'), whose methods here say what it knows.
;;
;; A summary is made once and kept (`romacs-agent--summaries') while what
;; it is made from holds, as an owner publishes it on change: a loaded
;; session's until a fact of it changes (`romacs-agent--summary-stale'),
;; one not loaded while its store row is the same, a remote one while its
;; service's row is.  Views read the kept one.

;;; Code:

(require 'cl-lib)
(require 'romacs-mcp)
(require 'romacs-agent)
(require 'romacs-agent-store)
(require 'romacs-agent-pools)
(require 'romacs-agent-index)
(require 'romacs-agent-sent)
(require 'romacs-agent-ends)

(declare-function romacs-agent-ui--shown-key "romacs-agent-ui" (key parent done failed))
(declare-function romacs-agent-ui--state-key "romacs-agent-ui" (session))
(declare-function romacs-agent-watch-unit "romacs-agent-watch" (session))
(declare-function romacs-agent-watch-waits "romacs-agent-watch" (session))

(cl-defstruct (romacs-agent-summary (:type list) :named
                                    (:constructor romacs-agent-summary--make)
                                    (:copier nil))
  "What a session's views read of it, as plain data (`romacs-agent-summary')."
  ;; Its store row's (`romacs-agent-store--row-of').
  id dir harness provider model title cwd parent effort plan resume-at state
  last-time cost input-seq done-seq seen-seq settled-seq failed
  permission-mode context-used context-window
  ;; What goes on now: what it does (`romacs-agent-doing'); when its
  ;; running turn began; its workers as the header's line and as rows, a
  ;; delegated session's by its :id; the model or effort switch under
  ;; way; its live requests, as MCP's pendingApproval counts them; the
  ;; messages queued; whether its supervisor acknowledged the attachment.
  activity turn-start children-summary children-rows pending-selection
  waiting-count queue-length attached
  ;; The plan it offers to proceed with, by its event's seq, in plan
  ;; mode only (`romacs-agent-plan-offered'); what waits on its user,
  ;; `approval', `question', `plan' or `queue-edit', and how many; its state's key
  ;; (`romacs-agent-ui--states'); the unit it watches; the tool its
  ;; running turn called last; the model it is to run (else the one it
  ;; runs), and the effort its harness reported for the model it runs.
  ;; The model's catalogue default effort is read when asked, never kept
  ;; (`romacs-agent-summary-default-effort').
  plan-offer user-wait-kind user-wait-count state-key watch-unit active-tool
  selected-model reported-effort
  ;; As a task record says it (`romacs-agent-tools--task'): whether the
  ;; plan it offers waits on its user (`romacs-agent-plan-offer-waits');
  ;; its turns, its last reply (the record's own string, not copied:
  ;; `romacs-agent-summary--shared'), whether it was cancelled; the role,
  ;; worktree and branch it was delegated with, its harness's name for its
  ;; conversation (`romacs-agent--native-id'), the model asked for, when
  ;; its end wakes its parent (`romacs-agent-tools--wake-rule'); its last
  ;; end at its instance's usage limit, the move to another account aside.
  ;; Where it could go on from there is read when asked, never kept
  ;; (`romacs-agent-summary-alternatives').  Whether its last end still
  ;; waits to be delivered to its parent (`romacs-agent-tools--wanted-p').
  ;; The messages other sessions sent it, with what became of each
  ;; (`romacs-agent-sent-of').  The units and files it watches
  ;; (`romacs-agent-watch-waits').  What waits in its queue
  ;; (`romacs-agent-sent-queued'), last: a peer's older layout lacks it.
  plan-offer-waits turns reply cancelled role worktree branch conversation
  requested-model wake-rule limited undelivered messages watches queued)

(defun romacs-agent-summary--plain (value)
  "VALUE with every string in it, at any depth, without text properties:
no live object rides in a property (a closure, a buffer)."
  (cond ((stringp value) (substring-no-properties value))
        ((consp value)
         (let* ((copy (list nil)) (end copy))
           (while (consp value)
             (setq end (setcdr end (list (romacs-agent-summary--plain (pop value))))))
           (setcdr end (romacs-agent-summary--plain value))
           (cdr copy)))
        ((vectorp value) (vconcat (mapcar #'romacs-agent-summary--plain value)))
        (t value)))

(defun romacs-agent-summary--shared (text)
  "TEXT as a summary carries it: TEXT itself when no text property rides
on it, as a long reply is not copied each time its summary is made; else
a copy without them (`romacs-agent-summary--plain')."
  (if (or (not (stringp text)) (string-empty-p text)
          (and (null (text-properties-at 0 text)) (null (next-property-change 0 text))))
      text
    (substring-no-properties text)))

(defun romacs-agent-summary-alternatives (summary)
  "The enabled instances the session SUMMARY says could go on under, with
room (`romacs-agent-alternatives'): read when asked, as room comes back
when a limit resets, with no write to say so."
  (romacs-agent--alternatives (romacs-agent-summary-harness summary)
                              (romacs-agent-summary-provider summary)))

(defun romacs-agent-summary-default-effort (summary)
  "The default effort of the model SUMMARY runs, while it names no effort
of its own: read when asked, never kept, as the model catalogue and
inherited program options can change with no session event
\(`romacs-agent-summary-alternatives')."
  (unless (romacs-agent-summary-effort summary)
    (or (romacs-agent-summary-reported-effort summary)
        (romacs-agent--instance-default-effort
         (romacs-agent-summary-harness summary)
         (romacs-agent-summary-provider summary)
         (or (romacs-agent-summary-model summary)
             (romacs-agent-summary-selected-model summary))))))

(defun romacs-agent-summary--worker (row)
  "Worker ROW (`romacs-agent-ui--summarize-children') as data: a
delegated session's by its id."
  (if-let* ((child (plist-get row :session)))
      (plist-put (romacs-agent--without row '(:session)) :id (romacs-agent-id child))
    row))

(cl-defgeneric romacs-agent-summary--entries (source id)
  "SOURCE's session ID, nil when none is known by ID, else with ID nil
every session SOURCE shows, as a list of (ID STAMP KNOWN . MAKE): STAMP
what its summary is made from, the same while it holds; KNOWN whether
its parent is known, which its key reads (`romacs-agent-summary--key')
and no fact of its own says; MAKE a function giving its record, nil when
STAMP is that record.")

(defun romacs-agent-summary--loaded-entry (session known)
  "Loaded SESSION as an entry (`romacs-agent-summary--entries'), stamped by
its record, which its events change (`romacs-agent--summary-stale'), and
made from it: no MAKE."
  (list (romacs-agent-id session) session known))

(defun romacs-agent-summary--row-entry (row known)
  "Session ROW as an entry (`romacs-agent-summary--entries'), stamped by
itself, its record made from it alone (`romacs-agent-store--row-of')."
  (cl-list* (car row) row known (lambda () (romacs-agent-store--row-of row))))

(defun romacs-agent-summary--parent-known (parent)
  "Whether session PARENT is known, loaded or by its row, as
`romacs-agent-get' finds it; nil for no PARENT."
  (and parent (or (romacs-agent-loaded parent) (romacs-agent-index-one parent)) t))

(defun romacs-agent-summary--entries-of (sessions rows)
  "Build summary entries for loaded SESSIONS and unloaded ROWS."
  (let ((ids (make-hash-table :test #'equal :size (+ (length sessions) (length rows)))))
    (dolist (session sessions) (puthash (romacs-agent-id session) t ids))
    (dolist (row rows) (puthash (car row) t ids))
    (cl-flet ((known (parent) (and parent (gethash parent ids) t)))
      (append (mapcar (lambda (session)
                        (romacs-agent-summary--loaded-entry
                         session (known (plist-get (romacs-agent-options session) :parent))))
                      sessions)
              (mapcar (lambda (row)
                        (romacs-agent-summary--row-entry row (known (romacs-agent-store-row-parent row))))
                      rows)))))

(defvar romacs-agent-summary--window-more 0
  "Unread older sessions remaining from the last windowed `romacs-agent-summary'.")

(defvar romacs-agent-summary--unloaded-rows :unbound
  "When bound to nil around a full `romacs-agent-summary', holds unloaded rows.")

(defun romacs-agent-summary--own (id &optional window)
  "This editor's own entries (`romacs-agent-summary--entries'), the loaded
ones first, as the registry holds them, then those not loaded, from disk.
When ID is nil and WINDOW is a positive integer, scan only the newest WINDOW
unloaded root sessions via `romacs-agent-index-window'."
  (if id
      (if-let* ((session (romacs-agent-loaded id)))
          (list (romacs-agent-summary--loaded-entry
                 session (romacs-agent-summary--parent-known (plist-get (romacs-agent-options session) :parent))))
        (and-let* ((row (romacs-agent-index-one id)))
          (list (romacs-agent-summary--row-entry
                 row (romacs-agent-summary--parent-known (romacs-agent-store-row-parent row))))))
    (let* ((sessions (hash-table-values romacs-agent--sessions))
           (rows (if (and (integerp window) (> window 0))
                     (let ((res (romacs-agent-index-window window nil nil)))
                       (setq romacs-agent-summary--window-more (or (plist-get res :more) 0))
                       (plist-get res :rows))
                   (setq romacs-agent-summary--window-more 0)
                   (let ((all (romacs-agent-index-unloaded)))
                     (unless (eq romacs-agent-summary--unloaded-rows :unbound)
                       (setq romacs-agent-summary--unloaded-rows all))
                     all))))
      (romacs-agent-summary--entries-of sessions rows))))

(cl-defmethod romacs-agent-summary--entries (_source id)
  "This editor's own (`romacs-agent-summary--own')."
  (romacs-agent-summary--own id))

(cl-defgeneric romacs-agent-summary--key (source session known)
  "SESSION's state key (`romacs-agent-ui--states') as SOURCE says it, as
every view of it shows it, KNOWN whether its parent is known.")

(cl-defmethod romacs-agent-summary--key (_source session known)
  "As this editor says it, from SESSION's data (`romacs-agent-ui--shown-key')."
  (romacs-agent-ui--shown-key (romacs-agent-ui--state-key session) known
                              (romacs-agent-done-seq session) (romacs-agent-failed session)))

(defun romacs-agent-summary--user-waits (session doing key offer)
  "What waits on SESSION's user, as (KIND . COUNT): its requests the user
answers (`romacs-agent--user-answers-p'), a `question' when its state
KEY says so, else `approval', while it is DOING `waiting'; and the plan
it OFFERs to proceed with while that waits on the user
\(`romacs-agent-plan-offer-waits'), else `queue-edit' when an edit
holds the head of an idle session's queue."
  (let ((asks (cl-loop for id being the hash-keys of (romacs-agent-approvals session)
                       count (romacs-agent--user-answers-p session id)))
        (editing (and (eq (romacs-agent-state session) 'idle)
                      (eq (romacs-agent-item-held (car (romacs-agent-queue session))) t))))
    (cons (cond ((eq doing 'waiting) (if (eq key 'question) 'question 'approval))
                (offer 'plan)
                (editing 'queue-edit))
          (+ asks (if offer 1 0) (if editing 1 0)))))

(defun romacs-agent-summary--reported-effort (session)
  "The effort SESSION's harness reported for its running model, or nil."
  (when-let* ((reported (plist-get (romacs-agent-driver-state session) :reported-effort))
              ((equal (romacs-agent-model session) (car reported))))
    (cdr reported)))

(defun romacs-agent-summary--of (source session known)
  "SOURCE's SESSION as a summary (`romacs-agent-summary'), KNOWN whether
its parent is known."
  (let* ((id (romacs-agent-id session))
         (options (romacs-agent-options session))
         (doing (romacs-agent-doing session))
         (key (romacs-agent-summary--key source session known))
         (offer (romacs-agent-plan-offer-waits session))
         (waits (romacs-agent-summary--user-waits session doing key offer))
         (selection (romacs-agent--selection session))
         (summary
          (romacs-agent-summary--plain
           (romacs-agent-summary--make
            :id id :dir (romacs-agent-dir session)
            :harness (romacs-agent-harness session) :provider (romacs-agent-provider session)
            :model (romacs-agent-model session) :title (romacs-agent-title session)
            :cwd (romacs-agent-cwd session) :parent (plist-get options :parent)
            :effort (plist-get options :effort) :plan (plist-get options :plan)
            :resume-at (romacs-agent-resume-time session) :state (romacs-agent-state session)
            :last-time (romacs-agent-last-time session) :cost (romacs-agent-cost session)
            :input-seq (romacs-agent-input-seq session) :done-seq (romacs-agent-done-seq session)
            :seen-seq (romacs-agent-seen-seq session) :settled-seq (romacs-agent-settled-seq session)
            :failed (romacs-agent-failed session) :permission-mode (romacs-agent-permission-mode session)
            :context-used (romacs-agent-context-used session)
            :context-window (romacs-agent-context-window session)
            :activity doing :turn-start (romacs-agent-turn-start session)
            :children-summary (romacs-agent-children-summary session)
            :children-rows (mapcar #'romacs-agent-summary--worker (romacs-agent-children-rows session))
            :pending-selection (romacs-agent--without (romacs-agent-pending-selection session) '(:timer))
            :waiting-count (hash-table-count (romacs-agent-approvals session))
            :queue-length (romacs-agent-queue-length session)
            :messages (romacs-agent-sent-of session) :queued (romacs-agent-sent-queued session)
            :attached (romacs-agent--attached-p id)
            :plan-offer (romacs-agent-plan-offered session)
            :user-wait-kind (car waits) :user-wait-count (cdr waits)
            :state-key key :watch-unit (romacs-agent-watch-unit session)
            :active-tool (romacs-agent-activity session)
            :selected-model (or (plist-get selection :model) (romacs-agent-model session))
            :reported-effort (romacs-agent-summary--reported-effort session)))))
    (romacs-agent-summary--task summary session (and offer t))))

(defun romacs-agent-tools--wanted-p (session seq &optional summary)
  "Whether SESSION's turn end SEQ is still to be given to its parent: it
is not cancelled, as its SUMMARY says (read when not given), and the end
is not delivered or answered yet."
  (and (not (romacs-agent-summary-cancelled (or summary (romacs-agent-summary-held session))))
       (> seq (romacs-agent-tools--woken session))
       (not (gethash seq (romacs-agent-tools--answered-table session)))))

(defun romacs-agent-summary--task (summary session offer)
  "SUMMARY of SESSION with what a task record says of it
\(`romacs-agent-tools--task'), OFFER whether the plan it offers waits on
its user: as data, its reply shared, not copied
\(`romacs-agent-summary--shared')."
  (let ((options (romacs-agent-options session)))
    (setf (romacs-agent-summary-plan-offer-waits summary) offer
          (romacs-agent-summary-turns summary) (romacs-agent-turns session)
          (romacs-agent-summary-cancelled summary) (romacs-agent-cancelled session)
          (romacs-agent-summary-role summary) (romacs-agent-summary--plain (plist-get options :role))
          (romacs-agent-summary-worktree summary) (romacs-agent-summary--plain (plist-get options :worktree))
          (romacs-agent-summary-branch summary) (romacs-agent-summary--plain (plist-get options :branch))
          (romacs-agent-summary-conversation summary) (romacs-agent-summary--plain (romacs-agent--native-id session))
          (romacs-agent-summary-requested-model summary) (romacs-agent-summary--plain (plist-get options :model))
          (romacs-agent-summary-wake-rule summary) (romacs-agent-summary--plain (romacs-agent-tools--wake-rule session))
          (romacs-agent-summary-limited summary)
          (romacs-agent-summary--plain (romacs-agent--without (romacs-agent-limited session) '(:moving :moving-since)))
          (romacs-agent-summary-reply summary) (romacs-agent-summary--shared (romacs-agent-reply session))
          (romacs-agent-summary-watches summary) (romacs-agent-summary--plain (romacs-agent-watch-waits session)))
    ;; Its cancellation read first, above.
    ;; Of the ends it keeps for its parent alone: a seq a note advanced is
    ;; none, and one with no ends kept reads no file.
    (setf (romacs-agent-summary-undelivered summary)
          (and (plist-get options :parent)
               (cl-some (lambda (end) (romacs-agent-tools--wanted-p session (car end) summary))
                        (romacs-agent-ends session))
               t))
    summary))

(defvar romacs-agent-summary--made-under nil
  "What every summary kept (`romacs-agent--summaries') was made under: the
approval policy.")

(defun romacs-agent-summary--still ()
  "Drop every summary kept when what all of them were made under changed."
  (unless (and romacs-agent-summary--made-under
               (eq (car romacs-agent-summary--made-under) romacs-agent-approval-policy))
    (clrhash romacs-agent--summaries)
    (setq romacs-agent-summary--made-under (list romacs-agent-approval-policy))))

(defun romacs-agent-summary--kept (source entry)
  "ENTRY's summary (`romacs-agent-summary--entries'), SOURCE's: the one
kept while its stamp, and whether its parent is known, hold; else made
and kept, as (STAMP KNOWN . SUMMARY)."
  (pcase-let* ((`(,id ,stamp ,known . ,make) entry)
               (kept (gethash id romacs-agent--summaries)))
    (if (and kept (or (eq (car kept) stamp) (and (consp stamp) (equal (car kept) stamp)))
             (eq (cadr kept) known))
        (cddr kept)
      (cddr (puthash id (cl-list* stamp known (romacs-agent-summary--of source (if make (funcall make) stamp) known))
                     romacs-agent--summaries)))))

(defun romacs-agent-summary--retime (session)
  "Make SESSION's kept summary, if any, say its last time, all else as it
was: a stream's increment changes nothing more of what it says
\(`romacs-agent--increments').  A copy of it is kept in its place, so the
one a view may hold stays as it was, and none is made again
\(`romacs-agent-summary--of').  One made from another record of its id (a
replay's copy, a store row) is dropped instead, as any other event does."
  (let* ((id (romacs-agent-id session)) (time (romacs-agent-last-time session))
         (kept (gethash id romacs-agent--summaries)))
    (cond ((null kept))
          ((not (eq (car kept) session)) (romacs-agent--summary-stale id))
          ((not (eql (romacs-agent-summary-last-time (cddr kept)) time))
           (let ((summary (copy-sequence (cddr kept))))
             (setf (romacs-agent-summary-last-time summary) time)
             (puthash id (cl-list* session (cadr kept) summary) romacs-agent--summaries))))))

(defun romacs-agent-summary-kept (id)
  "Session ID's summary as kept, not checked against what it was made
from, or nil when none is: for a view asked again between its draws (the
board's tick).  A loaded session's is dropped as it changes; one known by
a row alone changes only by that row, which a view draws again for."
  (cddr (gethash id romacs-agent--summaries)))

(defun romacs-agent-summary-held (session)
  "SESSION's summary (`romacs-agent-summary'), by its id; for a record
held of a session neither loaded nor in the store any more (one gone),
made from that record as it was."
  (or (romacs-agent-summary (romacs-agent-id session))
      (romacs-agent-summary--of nil session (and (plist-get (romacs-agent-options session) :parent) t))))

(defun romacs-agent-summary (id &optional source window)
  "Session ID's summary (the `romacs-agent-summary' type), or nil when no
session is known by ID; with ID nil, a list of every session's.  The
sessions are SOURCE's (`romacs-agent-log--source'), by default this
editor's own: one not loaded is read from disk alone, as
`romacs-agent-index-session' makes it, and stays unloaded.  When ID is nil
and WINDOW is a positive integer for the local source, read only the newest
WINDOW unloaded root sessions.  Each is made once, and kept while what it
was made from holds."
  (romacs-agent-summary--still)
  ;; This editor's own read without a generic's dispatch: views and tools
  ;; read a summary often.
  (let* ((local (or (null source) (romacs-agent-log-local-source-p source)))
         (entries (if (and source (not local))
                      (progn (setq romacs-agent-summary--window-more 0)
                             (romacs-agent-summary--entries source id))
                    (romacs-agent-summary--own id window))))
    (if id
        (and entries (romacs-agent-summary--kept source (car entries)))
      (mapcar (lambda (entry) (romacs-agent-summary--kept source entry)) entries))))

(defun romacs-agent-summaries-under (parent)
  "This editor's summaries of session PARENT's direct children, in the
order `romacs-agent-summary' lists them: the loaded ones, then those
known by their rows, newest first.  The rows of other sessions' children
are passed over on disk (`romacs-agent-index-unloaded'), never read."
  (romacs-agent-summary--still)
  (let ((known (romacs-agent-summary--parent-known parent)))
    (mapcar (lambda (entry) (romacs-agent-summary--kept nil entry))
            ;; The loaded in the order `romacs-agent-summary--own' takes them.
            (nconc (cl-loop for session in (hash-table-values romacs-agent--sessions)
                            when (equal (plist-get (romacs-agent-options session) :parent) parent)
                            collect (romacs-agent-summary--loaded-entry session known))
                   (mapcar (lambda (row) (romacs-agent-summary--row-entry row known))
                           (romacs-agent-index-unloaded parent))))))

;;; A task's status, as its tools say it
;;
;; Running, waiting with what it waits on (its user, the units and files
;; it watches, its queued messages), limited at its account's usage limit
;; with the reset, failed, cancelled, and completed only when nothing
;; remains: romacs_task_status, romacs_task_list and a wait read it here.

(defun romacs-agent-summary-parent-messages (summary)
  "Return the messages SUMMARY's current parent sent to this session."
  (when-let* ((parent (romacs-agent-summary-parent summary)))
    (seq-filter (lambda (entry) (equal (plist-get entry :from) parent))
                (romacs-agent-summary-messages summary))))

(defun romacs-agent-tools--status (summary)
  "The task status of the session SUMMARY says (`romacs-agent-summary'), in
T3 Code's words: a plan it offers waits on its user as an approval does.
Stopped at its account's usage limit it is limited; idle with what it
waits on (`romacs-agent-tools--waits') it is waiting, not completed."
  (let ((state (romacs-agent-summary-state summary)))
    (cond ((romacs-agent-summary-cancelled summary) "cancelled")
          ((romacs-agent-tools--asks-user-p summary) "waiting")
          ;; Never started: failed, whatever waits for it, its state saying
          ;; so (not detached).
          ((eq state 'unstarted) "failed")
          ((memq state '(starting running)) "running")
          ;; A limit's stop ends its turn failed: the limit says more, till
          ;; its user settles it.
          ((and (romacs-agent-summary-limited summary) (not (romacs-agent-tools--settled-p summary))) "limited")
          ((romacs-agent-summary-failed summary) "failed")
          ;; Its turn over, the tasks it delegated still at work: its own
          ;; task is not done (T3 Code's waiting_for_children), whatever
          ;; else it waits on.
          ((romacs-agent-tools--delegates-working-p summary) "running")
          ((romacs-agent-tools--waits summary) "waiting")
          ((> (romacs-agent-summary-turns summary) 0) "completed")
          ((eq state 'ended) "failed")
          (t (symbol-name state)))))

(defun romacs-agent-tools--delegates-working-p (summary)
  "Whether a task the session SUMMARY says delegated will yet wake that
session with its end: it is at work, or its end waits to be delivered.
A turn of the session's ending then is not its own task's end.  Only a
task whose every end wakes it (rule end or all) counts: one that wakes
it only on failure, or never, may end and leave it asleep."
  (cl-some (lambda (row)
             (when-let* ((id (plist-get row :id)) (child (romacs-agent-summary id)))
               (and (member (or (romacs-agent-summary-wake-rule child) "end") '("end" "all"))
                    (or (romacs-agent-tools--at-work-p child)
                        ;; Ended, its end not yet in this session's harness.
                        (romacs-agent-summary-undelivered child)))))
           (romacs-agent-summary-children-rows summary)))

(defun romacs-agent-tools--waits (summary)
  "What the task SUMMARY says waits on besides its user, as (:units UNITS
:files FILES :queued COUNT), each key only with some: the units and files
it watches (`romacs-agent-watch-waits') and its queued messages.  Nil
when nothing does."
  (let ((queued (or (romacs-agent-summary-queue-length summary) 0)))
    (append (romacs-agent-summary-watches summary) (and (> queued 0) (list :queued queued)))))

(defun romacs-agent-tools--settled-p (summary)
  "Whether the session SUMMARY says is settled (`romacs-agent-settled-p')."
  (when-let* ((settled (romacs-agent-summary-settled-seq summary)))
    (or (eql settled romacs-agent--inactive-settlement)
        (>= settled (max (or (romacs-agent-summary-input-seq summary) 0)
                         (or (romacs-agent-summary-done-seq summary) 0))))))

(defun romacs-agent-tools--asks-user-p (summary)
  "Whether SUMMARY waits on approval, a plan decision or a queue edit."
  (or (eq (romacs-agent-summary-state summary) 'waiting-approval)
      (eq (romacs-agent-summary-user-wait-kind summary) 'queue-edit)
      (and (romacs-agent-summary-plan-offer-waits summary) t)))

(defun romacs-agent-tools--goes-by-itself-p (summary status)
  "Whether the task SUMMARY says, its status STATUS, goes on with no one
acting: running, or waiting not on its user with messages queued, which
run before any watch of its fires."
  (or (equal status "running")
      (and (equal status "waiting") (not (romacs-agent-tools--asks-user-p summary))
           (plist-get (romacs-agent-tools--waits summary) :queued) t)))

(defun romacs-agent-tools--at-work-p (summary)
  "Whether the task SUMMARY says is still at its turn's work: it goes by
itself (`romacs-agent-tools--goes-by-itself-p') or waits on its user.  An
\"all\" task that is holds its parent's wake.  Waiting on its watches
alone, its turn is over: its end went to its parent, and a watch that
fires wakes it anew."
  (let ((status (romacs-agent-tools--status summary)))
    (or (romacs-agent-tools--goes-by-itself-p summary status)
        (and (equal status "waiting") (romacs-agent-tools--asks-user-p summary)))))

(defun romacs-agent-tools--waiting-on (summary status)
  "What the task SUMMARY says, its status STATUS, waits on, as a task
record says it: user (approval, question, plan or queue-edit), units, files and
queuedMessages, each only when it waits on some; null unless waiting."
  (if (not (equal status "waiting")) :null
    (let ((waits (romacs-agent-tools--waits summary)) (object (romacs-mcp--object)))
      (when (romacs-agent-tools--asks-user-p summary)
        (puthash "user" (symbol-name (or (romacs-agent-summary-user-wait-kind summary) 'approval)) object))
      (pcase-dolist (`(,key . ,name) '((:units . "units") (:files . "files")))
        (when-let* ((values (plist-get waits key))) (puthash name (vconcat values) object)))
      (when-let* ((queued (plist-get waits :queued))) (puthash "queuedMessages" queued object))
      object)))

(defun romacs-agent-tools--limit-object (summary)
  "The last end at its instance's usage limit of the session SUMMARY says,
with when it resets, when it resumes by itself (resumesAt, null when it
does not) and the instances that have room, as a task record says it; or
null."
  (if-let* ((limited (romacs-agent-summary-limited summary)))
      (romacs-mcp--object
       "provider" (plist-get limited :provider) "model" (or (plist-get limited :model) :null)
       "text" (or (plist-get limited :text) :null)
       "window" (or (plist-get limited :window) :null) "resets" (or (plist-get limited :resets) :null)
       "resumesAt" (or (romacs-agent-summary-resume-at summary) :null)
       "alternatives" (vconcat (mapcar (lambda (a) (romacs-mcp--object "provider" (plist-get a :provider)
                                                                       "lossless" (if (plist-get a :lossless) t :false)))
                                       (romacs-agent-summary-alternatives summary))))
    :null))

(provide 'romacs-agent-summary)
;;; romacs-agent-summary.el ends here
