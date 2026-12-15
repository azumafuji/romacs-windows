;;; romacs-agent-workers.el --- Track work under a session and refresh its rows  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; A worker event changes one session. At the end of the batch refresh
;; its rows, then tell its parent and the views that follow them.
;; romacs-agent-ui.el connects these handlers to the session hooks.

;;; Code:

(require 'cl-lib)
(require 'keymap-popup)
(require 'subr-x)
(require 'seq)
(require 'romacs-agent-status)
(require 'romacs-agent-rows)
(require 'romacs-agent-index)
(require 'romacs-agent-fold)
(require 'romacs-agent-log-core)
(require 'romacs-agent-log-blocks)
(require 'romacs-agent-log-render)
(require 'romacs-agent-ui-marks)
(require 'romacs-agent-glyphs)

;;; What runs under a session
;;
;; A session's delegated tasks and its harness's own subagents, as rows for
;; the actions menu and a line for the header.  Both are made here, once per
;; batch of the events that change them: drawing only reads them.

(defvar romacs-agent-ui--children-changed (make-hash-table :test #'eq)
  "The sessions whose rows are to be made again.")
(defvar romacs-agent-ui--children-timer nil)

(defvar romacs-agent-ui-changed-hook nil
  "Run once per batch of events that may change sessions' states.
The agent board and chat headers follow.")

(defun romacs-agent-ui--batch ()
  "At the end of a batch, refresh changed rows and run
`romacs-agent-ui-changed-hook'."
  (unless romacs-agent-ui--children-timer
    (setq romacs-agent-ui--children-timer (run-at-time 0 nil #'romacs-agent-ui--children-flush))))

(defun romacs-agent-ui--children-changed (session)
  "Make SESSION's rows again at the end of this batch of events: not while
it replays (`romacs-agent--replaying-p'), drawn once it catches up
\(`romacs-agent-ui--caught-up')."
  (unless (romacs-agent--replaying-p session)
    (puthash session t romacs-agent-ui--children-changed)
    (romacs-agent-ui--batch)))

(defun romacs-agent-ui--children-flush ()
  (setq romacs-agent-ui--children-timer nil)
  (let ((sessions (hash-table-keys romacs-agent-ui--children-changed)))
    (clrhash romacs-agent-ui--children-changed)
    (romacs-agent-ui--flush-rows sessions)
    ;; While a start restores, its views are told once, by the batch its
    ;; end runs (`romacs-agent-restored-hook'): not a turn of its loading
    ;; at a time, each redrawing every row.
    (unless romacs-agent--restoring (romacs-agent--run-hook 'romacs-agent-ui-changed-hook))))

(defun romacs-agent-ui--flush-rows (sessions)
  "Make SESSIONS' rows again; their headers and an open actions menu
follow, and the parent of one whose state that changed, in the next batch."
  (dolist (session sessions)
    (let ((owner (or (romacs-agent-loaded (romacs-agent-id session)) session)))
      (romacs-agent-ui--summarize-children owner)
      (when (romacs-agent-ui--worker-state-moved-p owner)
        (romacs-agent-ui--parent-changed owner))
      (romacs-agent-ui--header-refresh owner)
      ;; Its chat's actions menu, when open, lists its workers as they are.
      (when-let* ((buffer (gethash (romacs-agent-id owner) romacs-agent-log--chats))
                  ((buffer-live-p buffer))
                  ((buffer-live-p keymap-popup--buffer))
                  ((eq buffer (plist-get (keymap-popup--session-state keymap-popup--buffer) :source))))
        (keymap-popup--refresh keymap-popup--buffer)))))

(defun romacs-agent-ui--parent-changed (session)
  "Queue SESSION's parent, including a parent known only to the store: not
while SESSION replays, as its catching up does (`romacs-agent-ui--caught-up')."
  (when-let* (((not (romacs-agent--replaying-p session)))
              (id (plist-get (romacs-agent-options session) :parent))
              (parent (romacs-agent-get id t)))
    (romacs-agent-ui--children-changed parent)))

(defun romacs-agent-ui--worker-state-moved-p (session)
  "Announce SESSION's state or update its persisted projection's liveness."
  (let ((id (romacs-agent-id session)))
    (if (eq (gethash id romacs-agent--sessions) session)
        (progn
          (romacs-agent-ui--put-unloaded-waiting id nil)
          (romacs-agent-ui--announce session))
      (let ((previous (gethash id romacs-agent-ui--unloaded-waiting))
            (live (and (romacs-agent-ui--live-rows-p (romacs-agent-children-rows session)) t)))
        (romacs-agent-ui--put-unloaded-waiting id live)
        (not (eq previous live))))))

(defun romacs-agent-ui--track-subagent (session event)
  "Keep what tool EVENT says of SESSION's harness's own subagents."
  (let* ((id (plist-get event :id)) (row (romacs-agent-ui-worker session id))
         (parent (plist-get event :parent))
         (name (plist-get event :name)) (time (plist-get event :time)))
    (pcase (plist-get event :state)
      ('started
       (cond ((plist-get (romacs-agent-ui-worker session parent) :subagent)
              (romacs-agent-ui--track-task
               session (list :id parent :state 'progress :activity name :time time
                             :name name :input (plist-get event :input))))
             ((and (stringp id) (not row) (not parent))
              (when-let* ((meta (romacs-agent-ui--subagent-meta session event)))
                (romacs-agent-ui--track-task
                 session (list :id id :state 'started :subagent t :time time :seq (plist-get event :seq)
                               :title (plist-get meta :title)))))))
      ;; A background task ends by its own notice.
      ((or 'completed 'failed)
       (when (and row (plist-get row :subagent) (not (plist-get row :task)))
         (romacs-agent-ui--track-task session event))))))

(defun romacs-agent-ui--task-state (state)
  "A harness task's end STATE in a card's words."
  (pcase state ('completed "completed") ('failed "failed") (_ "cancelled")))

(defvar romacs-agent-ui--task-tools (make-hash-table :test #'eq :weakness 'key)
  "Each session's running harness tasks: a table of task id to the tool id
whose row runs it.  A task's event finds its row by it, not by a scan.")

(defun romacs-agent-ui--task-tools (session)
  "SESSION's table of running harness tasks (`romacs-agent-ui--task-tools')."
  (or (gethash session romacs-agent-ui--task-tools)
      (let ((tasks (make-hash-table :test #'equal)))
        (when-let* ((rows (romacs-agent-subagents session)))
          (maphash (lambda (id row)
                     (when-let* ((task (plist-get row :task))) (puthash task id tasks)))
                   rows))
        (puthash session tasks romacs-agent-ui--task-tools))))

(defun romacs-agent-ui--forget-task (session row)
  "ROW no longer runs its task: SESSION's index forgets it."
  (when-let* ((task (plist-get row :task)))
    (remhash task (romacs-agent-ui--task-tools session))))

(defun romacs-agent-ui--progress-row (row event)
  "Keep EVENT's plain activity on ROW and draw any tool like a chat call."
  (let* ((name (plist-get event :name))
         (input (plist-get event :input))
         (text (and name (hash-table-p input)
                    (romacs-agent-log--call-row (romacs-agent-rows-name name) input))))
    (setq row (plist-put row :activity-row text))
    (setq row (plist-put row :activity (plist-get event :activity)))
    (plist-put row :time (or (plist-get event :time) (plist-get row :time)))))

(defun romacs-agent-ui--task-row (row event)
  "Return worker ROW with the lifecycle change described by EVENT.
A row that starts keeps the record it started at, :since.  An end only
inferred (:inferred, `romacs-agent-ui-end-workers-but') gives way to the
harness's own report of it."
  (let ((row (copy-sequence row))
        (state (plist-get event :state)))
    (pcase state
      ('started
       (when (plist-get event :subagent)
         (setq row (plist-put (plist-put row :subagent t) :hidden nil)))
       (unless (equal (plist-get row :state) "running")
         (setq row (plist-put row :activity-row nil))
         (setq row (plist-put (plist-put (plist-put (plist-put row :activity nil) :started (plist-get event :time))
                                         :since (plist-get event :seq))
                              :inferred nil)))
       (when (and (not (plist-get row :title)) (plist-get event :title))
         (setq row (plist-put row :title (plist-get event :title))))
       (setq row (plist-put row :state "running"))
       (setq row (plist-put row :unseen nil))
       (plist-put row :task (plist-get event :task)))
      ('backgrounded (plist-put row :hidden nil))
      ('progress
       (if (equal (plist-get row :state) "running")
           (romacs-agent-ui--progress-row row event)
         row))
      ;; Ended once: a second notice of its end (its status update, then
      ;; its notification) leaves it as it ended.
      ((or 'completed 'failed 'stopped)
       (if (or (equal (plist-get row :state) "running") (plist-get row :inferred))
           (plist-put (plist-put (plist-put (plist-put (plist-put row :task nil) :inferred nil)
                                            :state (romacs-agent-ui--task-state state))
                                 :unseen (eq state 'failed))
                      :time (or (plist-get event :time) (plist-get row :time)))
         row))
      (_ row))))

(defun romacs-agent-ui--track-task (session event)
  "Keep what task EVENT says of the work SESSION's harness runs under a tool
call: its subagents, and commands.  The task's row is its tool's, made
here for a tool that is not a subagent's: hidden while it runs in the
foreground, as the tool's own card shows it."
  (let* ((table (romacs-agent-subagents session))
         (task (plist-get event :task))
         (id (or (plist-get event :id) (and task (gethash task (romacs-agent-ui--task-tools session)))))
         (old (and id table (gethash id table)))
         (state (plist-get event :state)))
    (when (and id (or old (memq state '(started completed failed stopped))))
      (let ((row (romacs-agent-ui--task-row
                  (or old (list :tool id :state "running" :since (plist-get event :seq)
                                :time (plist-get event :time) :started (plist-get event :time)
                                :title (plist-get event :title) :subagent (plist-get event :subagent)
                                :hidden (not (plist-get event :background))))
                  event)))
        (unless (equal old row)
          (unless table (setq table (setf (romacs-agent-subagents session) (make-hash-table :test #'equal))))
          (when (and old (not (equal (plist-get old :task) (plist-get row :task))))
            (romacs-agent-ui--forget-task session old))
          (when (and (eq state 'started) task) (puthash task id (romacs-agent-ui--task-tools session)))
          (puthash id row table)
          (romacs-agent-ui--children-changed session))))))

(defun romacs-agent-ui--end-subagents (session next gone time)
  "End SESSION's foreground workers at TIME, and background ones when GONE.
When NEXT starts a new turn, discard the rows of finished workers."
  (when-let* ((table (romacs-agent-subagents session)))
    (maphash (lambda (id row)
               (let ((running (equal (plist-get row :state) "running")))
                 (cond (next (unless running
                               (romacs-agent-ui--forget-task session row)
                               (remhash id table)))
                       ((and running (or gone (not (plist-get row :task))))
                        (romacs-agent-ui--forget-task session row)
                        (puthash id (romacs-agent-ui--task-row row (list :state 'stopped :time time)) table)))))
             table)
    (when (zerop (hash-table-count table)) (setf (romacs-agent-subagents session) nil))
    (romacs-agent-ui--children-changed session)))

(defconst romacs-agent-ui--state-statuses
  '("detached" "attached" "stopped" "asleep" "supervisor not reachable" "cancelled")
  "The `status' events that change what a session's state reads.")

(defun romacs-agent-ui--state-event-p (event)
  "Whether EVENT may change its session's state (`romacs-agent-ui--state-key'):
a plan only when it is offered to proceed with (`romacs-agent-plan-offer')."
  (or (memq (plist-get event :type)
            '(run session input approval answered done exit unstarted settled watch-changed rolled-back title))
      (and (eq (plist-get event :type) 'plan) (plist-get event :proceed))
      (and (eq (plist-get event :type) 'status) (member (plist-get event :text) romacs-agent-ui--state-statuses))))

(defvar romacs-agent-ui--announced (make-hash-table :test #'eq :weakness 'key)
  "Each session's state key as its views were last told of it.")

(defun romacs-agent-ui--announce (session)
  "Note SESSION's state key as its views' now; return whether it moved."
  (let ((key (romacs-agent-ui--state-key session)))
    (unless (eq key (gethash session romacs-agent-ui--announced))
      (puthash session key romacs-agent-ui--announced)
      t)))

(defun romacs-agent-ui--state-moved-p (session event)
  "Whether EVENT may have changed what SESSION's views show.
For `changed', `handshake' or a settled session going to sleep, redraw
only if its state key moved.  Other state events can change row contents."
  (let ((type (plist-get event :type)))
    (if (or (memq type '(changed handshake))
            (and (eq type 'status) (equal (plist-get event :text) "asleep") (romacs-agent-settled-p session)))
        (romacs-agent-ui--announce session)
      (and (romacs-agent-ui--state-event-p event)
           (progn (romacs-agent-ui--announce session) t)))))

(defconst romacs-agent-ui--gone-statuses '("asleep" "stopped")
  "The `status' events that say this editor stopped a session's harness:
put to sleep, or ended.  Its supervisor journals no exit then.")

(defun romacs-agent-ui--harness-gone-p (event)
  "Whether EVENT says its session's harness is gone, and the work it ran
in the background with it: its exit, a stop here
\(`romacs-agent-ui--gone-statuses'), or a new run (a resume, a renewal,
a switch of harness), which the run before it may have left unjournaled."
  (pcase (plist-get event :type)
    ((or 'exit 'run) t)
    ('status (and (member (plist-get event :text) romacs-agent-ui--gone-statuses) t))))

(defun romacs-agent-ui-track-workers (session event)
  "Update SESSION's harness workers from EVENT, for local or remote views."
  (pcase (plist-get event :type)
    ('tool (romacs-agent-ui--track-subagent session event))
    ;; A harness's notice of a task's end alone (`romacs-agent--claude-task-update').
    ((or 'task 'task-end) (romacs-agent-ui--track-task session event))
    ('input (romacs-agent-ui--end-subagents session t nil nil))
    ('done (romacs-agent-ui--end-subagents session nil nil (plist-get event :time)))
    (_ (when (romacs-agent-ui--harness-gone-p event)
         (romacs-agent-ui--end-subagents session nil t (plist-get event :time))))))

(defun romacs-agent-ui-running-workers (session)
  "The tool ids of SESSION's harness's workers that run, as rows say."
  (when-let* ((table (romacs-agent-subagents session)))
    (cl-loop for id being the hash-keys of table using (hash-values row)
             when (equal (plist-get row :state) "running") collect id)))

(defun romacs-agent-ui-end-workers-but (session seq ids)
  "End SESSION's workers that run here, started by its record SEQ, but are
not among IDS: those its own editor says ran once it had applied its
records through SEQ (its service's row).  A stop, a reap or another
harness there ended them, and no record says so: their end is inferred
\(:inferred), and the harness's own report of it, should it come, says
how they ended (`romacs-agent-ui--task-row')."
  (when-let* ((table (romacs-agent-subagents session)))
    (let ((gone nil))
      (maphash (lambda (id row)
                 (when (and (equal (plist-get row :state) "running") (not (member id ids))
                            (integerp (plist-get row :since)) (<= (plist-get row :since) seq))
                   (push id gone)))
               table)
      (dolist (id gone)
        (puthash id (plist-put (plist-put (copy-sequence (gethash id table)) :state "cancelled") :inferred t)
                 table))
      (when gone (romacs-agent-ui--children-changed session)))))

(defun romacs-agent-ui-reset-workers (session)
  "Forget SESSION's worker state before replaying it from a fresh snapshot."
  (remhash session romacs-agent-ui--task-tools)
  (setf (romacs-agent-subagents session) nil)
  (romacs-agent-ui--children-changed session))

(defun romacs-agent-ui--stopped-p (session)
  "Whether SESSION's harness surely runs no more: nothing attaches it, and
it ended, never started, or was stopped here (`romacs-agent-stopped')."
  (and (not (process-live-p (romacs-agent-connection session)))
       (or (memq (romacs-agent-state session) '(ended unstarted))
           (romacs-agent-stopped session))))

(defun romacs-agent-ui--restore-workers (session _manifest)
  "Refresh the worker rows of SESSION, now that its saved state is loaded.
Its harness gone (`romacs-agent-ui--stopped-p'), what it still ran ended
with it.  One a supervisor still runs keeps its workers."
  (when (and (romacs-agent-subagents session) (romacs-agent-ui--stopped-p session))
    (romacs-agent-ui--end-subagents session nil t nil))
  (romacs-agent-ui--children-changed session)
  (romacs-agent-ui--parent-changed session))

(defun romacs-agent-ui--track-children (session event)
  "Track EVENT for SESSION's workers and parent.
Return whether the event may have changed the session's visible state."
  (let ((moved (romacs-agent-ui--state-moved-p session event)))
    (romacs-agent-ui-track-workers session event)
    (when (eq (plist-get event :type) 'watch-changed)
      (romacs-agent-ui--children-changed session))
    (when moved (romacs-agent-ui--parent-changed session))
    moved))

(defun romacs-agent-ui--summarize-children (session)
  "Make SESSION's loaded and stored worker rows and its summary."
  (let ((rows (append (mapcar #'romacs-agent-ui--child-row
                              (append (romacs-agent-children session)
                                      (when-let* ((id (romacs-agent-id session)))
                                        (romacs-agent-index-unloaded-sessions id))))
                      (and (romacs-agent-subagents session)
                           (mapcar (lambda (row) (append (list :key (romacs-agent-ui--row-key row)) row))
                                   (cl-remove-if (lambda (row) (plist-get row :hidden))
                                                 (hash-table-values (romacs-agent-subagents session))))))))
    (setf (romacs-agent-children-rows session)
          (sort rows (lambda (a b)
                       (let ((x (romacs-agent-ui--row-rank a)) (y (romacs-agent-ui--row-rank b)))
                         (if (= x y) (> (or (plist-get a :time) 0) (or (plist-get b :time) 0)) (< x y)))))
          (romacs-agent-children-summary session)
          (romacs-agent-ui--workers-summary (romacs-agent-children-rows session)))
    (romacs-agent--summary-stale (romacs-agent-id session))))

(defconst romacs-agent-ui--worker-kinds
  '((approval approval "Needs approval" romacs-agent-approval)
    (question question "Asks you" romacs-agent-approval)
    (failed failure "Failed" romacs-agent-error)
    (subagents delegate "Working" romacs-agent-running)
    (threads threads "Threads live" romacs-agent-running))
  "What a session's header counts of its workers, as (KIND GLYPH WORD
FACE), GLYPH its mark's role (`romacs-agent-glyph-alist'): what wants
the user, then its harness's own subagents running, then its delegated
threads still live.")

(defun romacs-agent-ui--worker-kind (row)
  "The kinds worker ROW counts as (`romacs-agent-ui--worker-kinds')."
  (let ((key (plist-get row :key)))
    (delq nil (list (and (memq key '(approval question failed)) key)
                    (cond ((plist-get row :session) (and (memq key romacs-agent-ui--live-keys) 'threads))
                          ;; A command the harness runs is no subagent.
                          ((and (eq key 'working) (plist-get row :subagent)) 'subagents))))))

(defun romacs-agent-ui--workers-summary (rows)
  "ROWS, a session's workers ranked, as its header's counts by kind
\(`romacs-agent-ui--worker-kinds'), or nil when none counts: hovering lists
every worker by title and state."
  (let* ((kinds (mapcan #'romacs-agent-ui--worker-kind rows))
         (parts (delq nil (mapcar (lambda (kind) (let ((count (cl-count (car kind) kinds)))
                                                   (and (> count 0) (romacs-agent-ui--count kind count))))
                                  romacs-agent-ui--worker-kinds))))
    (when parts
      (let ((text (mapconcat #'identity parts (propertize (if romacs-agent-glyphs " " " · ") 'face 'romacs-agent-dim)))
            (listing (mapconcat (lambda (row)
                                  (let* ((key (plist-get row :key))
                                         (activity (and (eq key 'watching) (plist-get row :activity))))
                                    (format "%s: %s" (or (plist-get row :title) "task")
                                            (or (and activity (or (get-text-property 0 'help-echo activity) activity))
                                                (downcase (nth 2 (romacs-agent-ui--state-of key)))))))
                                (seq-take rows 20) "\n")))
        (add-text-properties 0 (length text) (list 'help-echo listing) text)
        text))))

(defvar romacs-agent-ui--turn-starts (make-hash-table :test #'eq :weakness 'key)
  "Each session's last turn start seen live: (TIME . DONE-SEQ), the turn
end it came after.")

(defun romacs-agent-ui--see-failed-children (session event)
  "SESSION's live turn starts at EVENT, a message after a turn's end (one
steering the turn under way starts none): a failure of a task it
delegated that was there when its turn before started has been in view a
whole turn, and is seen now, as opening the task's chat sees it."
  (when (and (eq (plist-get event :type) 'input) (romacs-agent--live-p session))
    (let ((before (gethash session romacs-agent-ui--turn-starts)))
      (unless (and before (eql (cdr before) (romacs-agent-done-seq session)))
        (when before
          (dolist (child (romacs-agent-children session))
            (when (and (eq (romacs-agent-ui--state-key child) 'failed)
                       (<= (or (romacs-agent-last-time child) 0) (car before)))
              (romacs-agent-mark-seen child))))
        (puthash session (cons (or (plist-get event :time) (float-time)) (romacs-agent-done-seq session))
                 romacs-agent-ui--turn-starts)))))

(defun romacs-agent-ui--on-event (session event)
  "Follow SESSION's EVENT in what runs under it and above it, and the
views a changed state moves (the chat draws it, and its header, itself:
`romacs-agent-log--on-event').  While SESSION replays, only its workers
are kept: its views and its parent's follow once it catches up
\(`romacs-agent-ui--caught-up')."
  (romacs-agent-ui--see-failed-children session event)
  (if (romacs-agent--replaying-p session)
      (romacs-agent-ui-track-workers session event)
    (when (romacs-agent-ui--track-children session event)
      (romacs-agent-ui--batch))))

(defun romacs-agent-ui--caught-up (session)
  "SESSION's replay is over: its state is announced, its rows and its
parent's made again, and its views drawn, once, in one batch."
  (romacs-agent-ui--announce session)
  (romacs-agent-ui--children-changed session)
  (romacs-agent-ui--parent-changed session)
  (romacs-agent-ui--batch))

(defun romacs-agent-ui--reparented (session event)
  "SESSION went under another parent (EVENT, `reparented', :from the one
it left, nil for none): both parents' rows are made again now, so what
reads them next sees it moved, and their views follow in this batch."
  (when (eq (plist-get event :type) 'reparented)
    (romacs-agent-ui--flush-rows
     (delq nil (mapcar (lambda (id) (and id (romacs-agent-get id t)))
                       (list (plist-get event :from) (plist-get (romacs-agent-options session) :parent)))))
    (romacs-agent-ui--batch)))

;;; State labels and counts

(defcustom romacs-agent-glyphs t
  "Whether chats say a state by a glyph (🛠️ working, ✋ waiting for you, ❗
failed...) where the frame can draw it: the word shows on hover."
  :type 'boolean :group 'romacs-agent
  ;; Sessions' worker summaries and chats' headers are
  ;; made ahead: made again when it is set, never by loading this file
  ;; (which remakes the headers once its definitions are in, at its end).
  :initialize #'custom-initialize-default
  :set (lambda (symbol value)
         (set-default symbol value)
         (romacs-agent-ui--glyphs-changed)))

(defun romacs-agent-ui--glyph (role word face)
  "The mark of ROLE, or WORD where glyphs are off or it cannot be drawn,
in FACE, with WORD's hover text or WORD itself as help."
  (let ((glyph (romacs-agent-glyph role)))
    (propertize (if (and romacs-agent-glyphs (romacs-agent-ui--drawable-p glyph)) glyph word)
                'face face 'help-echo (or (get-text-property 0 'help-echo word) word))))

(defun romacs-agent-ui--drawable-p (glyph)
  "Whether the frame can draw GLYPH, a mark of one or more characters:
each character, but the joiners and variation selectors between them."
  (and (not (string-empty-p glyph))
       (seq-every-p (lambda (c) (or (memq c '(#x200D #xFE0E #xFE0F)) (char-displayable-p c))) glyph)))

(defun romacs-agent-ui--label (state)
  "STATE's glyph (`romacs-agent-ui--glyph'), or nil for a state without one."
  (pcase-let ((`(,_ ,glyph ,word ,face) state))
    (and glyph (romacs-agent-ui--glyph glyph word face))))

(defun romacs-agent-ui--count (state count)
  "COUNT of what is in STATE: its glyph and the count, else the count and
its word."
  (pcase-let* ((`(,_ ,glyph ,word ,face) state)
               (shown (romacs-agent-ui--glyph glyph word face))
               (word (downcase word)))
    (propertize (if (equal (substring-no-properties shown) (nth 2 state)) (format "%d %s" count word)
                  (format "%s%d" (romacs-agent-glyph glyph) count))
                'face face 'help-echo (format "%d %s" count word))))

(defun romacs-agent-ui--rollup (keys)
  "Count live and news states in KEYS in rank order (✋1 🛠️2), or return nil."
  (let ((parts (delq nil (mapcar (lambda (state)
                                   (let* ((key (car state)) (count (cl-count key keys)))
                                     (and (> count 0)
                                          (or (memq key romacs-agent-ui--live-keys) (romacs-agent-ui--news-p key))
                                          (romacs-agent-ui--count state count))))
                                 romacs-agent-ui--states))))
    (and parts (mapconcat #'identity parts (propertize (if romacs-agent-glyphs " " " · ") 'face 'romacs-agent-dim)))))

;; Restored sessions raised no events for the board.

(defun romacs-agent-ui--header-refresh (session)
  "Make the header of SESSION's chat say what SESSION says now: its
workers' states, which its own events do not tell it, among it."
  (when-let* ((buffer (gethash (romacs-agent-id session) romacs-agent-log--chats))
              ((buffer-live-p buffer))
              ;; A copy a journal is replayed into names the same buffer.
              ((eq (buffer-local-value 'romacs-agent-log--session buffer) session)))
    (with-current-buffer buffer (romacs-agent-log--header-show))))

(defun romacs-agent-ui--headers-remake ()
  "Make every chat's header again, a transcript's view's too, whose
session is no recorded one."
  (dolist (buffer (buffer-list))
    (when (buffer-local-value 'romacs-agent-log--session buffer)
      (with-current-buffer buffer
        ;; What draws a glyph may have changed: the chip too is made anew.
        (setq romacs-agent-log--header-made nil romacs-agent-ui--chip nil)
        (romacs-agent-log--header-show)))))

(defun romacs-agent-ui--glyphs-changed ()
  "What draws a glyph changed (`romacs-agent-glyphs', a mark of
`romacs-agent-glyph-alist', the frame's font):
every session's workers' line and every chat's header are made again."
  (mapc #'romacs-agent-ui--summarize-children (romacs-agent-sessions))
  (romacs-agent-ui--headers-remake))

(provide 'romacs-agent-workers)
;;; romacs-agent-workers.el ends here
