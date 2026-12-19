;;; romacs-agent-children-tests.el --- What runs under a session -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
(require 'ert)
(require 'cl-lib)
(require 'romacs-mcp)

;; Loading romacs-agent installs romacs-agent-tools: the endpoint's
;; registrations are left as they were.
(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent)
  (require 'romacs-agent-tools)
  (require 'romacs-agent-ui)
  (require 'romacs-agent-watch))

(defmacro romacs-agent-children-tests--with (&rest body)
  "BODY with `parent', a session of no children, and `child', which makes one."
  (declare (indent 0))
  `(let* ((romacs-agent-glyphs nil)
          (romacs-agent--sessions (make-hash-table :test #'equal))
          (romacs-agent--children (make-hash-table :test #'equal))
          (romacs-agent-ui--children-changed (make-hash-table :test #'eq))
          (romacs-agent-ui--children-timer nil)
          (parent (romacs-agent--make :id "parent" :harness 'claude :provider "claude" :state 'running))
          (made 0))
     (puthash "parent" parent romacs-agent--sessions)
     (cl-flet ((child (state &rest fields)
                 (let ((session (apply #'romacs-agent--make
                                       :id (format "child-%d" (cl-incf made)) :harness 'codex :provider "codex"
                                       :title (format "task %d" made) :state state :options '(:parent "parent")
                                       fields)))
                   (puthash (romacs-agent-id session) session romacs-agent--sessions)
                   (romacs-agent--index session)
                   session)))
       ;; A test of `parent' alone makes no child.
       (ignore #'child)
       ,@body)))

(defun romacs-agent-children-tests--summary (parent)
  (romacs-agent-ui--summarize-children parent)
  (substring-no-properties (or (romacs-agent-children-summary parent) "")))

(ert-deftest romacs-agent-children-counts ()
  (romacs-agent-children-tests--with
    (child 'running) (child 'starting) (child 'waiting-approval)
    (child 'idle :failed t :done-seq 3)
    (child 'idle :turns 1 :done-seq 3 :seen-seq 3)
    (should (equal (romacs-agent-children-tests--summary parent) "1 needs approval · 1 failed · 3 threads live"))
    ;; What wants the user first, then what runs, then the rest.
    (should (equal (mapcar (lambda (row) (plist-get row :key)) (romacs-agent-children-rows parent))
                   '(approval failed working working idle)))))

(ert-deftest romacs-agent-children-faces-mean-the-state ()
  (romacs-agent-children-tests--with
    (child 'running) (child 'waiting-approval) (child 'idle :failed t :done-seq 3)
    (romacs-agent-ui--summarize-children parent)
    (let ((summary (romacs-agent-children-summary parent)))
      (should (eq (get-text-property (string-search "threads" summary) 'face summary) 'romacs-agent-running))
      (should (eq (get-text-property (string-search "approval" summary) 'face summary) 'romacs-agent-approval))
      (should (eq (get-text-property (string-search "failed" summary) 'face summary) 'romacs-agent-error)))))

(ert-deftest romacs-agent-children-nothing-to-say ()
  (romacs-agent-children-tests--with
    (should (equal (romacs-agent-children-tests--summary parent) ""))
    (child 'idle :turns 1 :done-seq 2 :seen-seq 2)
    ;; All done: the header says nothing; the menu still lists it.
    (should (equal (romacs-agent-children-tests--summary parent) ""))
    (should (= (length (romacs-agent-children-rows parent)) 1))))

(ert-deftest romacs-agent-children-a-seen-failure-leaves-the-count ()
  (romacs-agent-children-tests--with
    (let ((failed (child 'idle :failed t :done-seq 3)))
      (should (equal (romacs-agent-children-tests--summary parent) "1 failed"))
      (setf (romacs-agent-seen-seq failed) 3)
      (should (equal (romacs-agent-children-tests--summary parent) ""))
      (should (= (length (romacs-agent-children-rows parent)) 1)))))

(ert-deftest romacs-agent-children-only-state-events-mark-the-parent ()
  (romacs-agent-children-tests--with
    (let ((session (child 'running)))
      (dolist (type '(delta thinking status usage message-end unknown))
        (romacs-agent-ui--track-children session (list :type type)))
      (should (zerop (hash-table-count romacs-agent-ui--children-changed)))
      (should-not romacs-agent-ui--children-timer)
      (dolist (type '(run session input approval answered done exit))
        (clrhash romacs-agent-ui--children-changed)
        (romacs-agent-ui--track-children session (list :type type))
        (should (gethash parent romacs-agent-ui--children-changed)))
      (cancel-timer romacs-agent-ui--children-timer))))

(ert-deftest romacs-agent-children-one-batch-one-summary ()
  (romacs-agent-children-tests--with
    (let ((sessions (list (child 'running) (child 'running) (child 'running))) (made-rows 0))
      (cl-letf* ((summarize (symbol-function 'romacs-agent-ui--summarize-children))
                 ((symbol-function 'romacs-agent-ui--summarize-children)
                  (lambda (session) (cl-incf made-rows) (funcall summarize session))))
        (dolist (session sessions)
          (setf (romacs-agent-state session) 'idle (romacs-agent-turns session) 1)
          (romacs-agent-ui--track-children session (list :type 'done)))
        (cancel-timer romacs-agent-ui--children-timer)
        (romacs-agent-ui--children-flush))
      (should (= made-rows 1))
      (should (equal (substring-no-properties (or (romacs-agent-children-summary parent) "")) "")))))

(ert-deftest romacs-agent-children-the-harness-own-subagents ()
  (romacs-agent-children-tests--with
    (let ((event (lambda (state &rest fields)
                   (romacs-agent-ui--track-children
                    parent (append (list :type 'tool :state state :id "t1") fields)))))
      (funcall event 'started :name "Agent" :input (romacs-mcp--object "description" "read the code"))
      ;; A subagent's own tool, and any other tool, are no subagents.
      (romacs-agent-ui--track-children parent '(:type tool :state started :id "t2" :name "Bash"))
      (romacs-agent-ui--track-children parent (list :type 'tool :state 'started :id "t3" :name "Agent" :parent "t1"
                                                    :input (romacs-mcp--object "description" "nested")))
      (should (equal (romacs-agent-children-tests--summary parent) "1 working"))
      (should (equal (plist-get (car (romacs-agent-children-rows parent)) :title) "read the code"))
      (funcall event 'completed)
      (should (equal (romacs-agent-children-tests--summary parent) ""))
      (should (equal (plist-get (car (romacs-agent-children-rows parent)) :state) "completed"))
      ;; Finished, it stays listed until the next input.
      (romacs-agent-ui--track-children parent '(:type input))
      (romacs-agent-ui--summarize-children parent)
      (should-not (romacs-agent-children-rows parent))
      (when romacs-agent-ui--children-timer (cancel-timer romacs-agent-ui--children-timer)))))

(ert-deftest romacs-agent-children-a-subagent-failure-counts-for-its-turn ()
  (romacs-agent-children-tests--with
    (romacs-agent-ui--track-children parent (list :type 'tool :state 'started :id "t1" :name "Agent"
                                                  :input (romacs-mcp--object "description" "broke")))
    (romacs-agent-ui--track-children parent '(:type tool :state failed :id "t1"))
    (should (equal (romacs-agent-children-tests--summary parent) "1 failed"))
    (romacs-agent-ui--track-children parent '(:type input))
    (should (equal (romacs-agent-children-tests--summary parent) ""))
    (should-not (romacs-agent-children-rows parent))
    (when romacs-agent-ui--children-timer (cancel-timer romacs-agent-ui--children-timer))))

(ert-deftest romacs-agent-children-a-detached-or-cancelled-child-updates-the-parent ()
  (romacs-agent-children-tests--with
    (let ((session (child 'running)))
      (dolist (text '("detached" "supervisor not reachable" "cancelled"))
        (clrhash romacs-agent-ui--children-changed)
        (romacs-agent-ui--track-children session (list :type 'status :text text))
        (should (gethash parent romacs-agent-ui--children-changed)))
      ;; Detached, it no longer reads as running.
      (setf (romacs-agent-state session) 'detached)
      (should (equal (romacs-agent-children-tests--summary parent) ""))
      (should (eq (plist-get (car (romacs-agent-children-rows parent)) :key) 'detached))
      (cancel-timer romacs-agent-ui--children-timer))))

(ert-deftest romacs-agent-children-cancelling-an-idle-child-is-heard ()
  (romacs-agent-children-tests--with
    (let ((session (child 'idle :failed t :done-seq 3)) (dir (make-temp-file "romacs-children-" t)))
      (setf (romacs-agent-dir session) dir)
      (unwind-protect
          (progn
            (should (equal (romacs-agent-children-tests--summary parent) "1 failed"))
            (cl-letf (((symbol-function 'romacs-mcp-check-instance) #'ignore)
                      ((symbol-function 'romacs-agent-tools--caller) (lambda () (romacs-agent-id parent)))
                      ((symbol-function 'romacs-agent-stop) #'ignore))
              (romacs-agent-tools--cancel (romacs-mcp--object "taskId" (romacs-agent-id session))))
            (should (gethash parent romacs-agent-ui--children-changed))
            (should (equal (romacs-agent-children-tests--summary parent) ""))
            (should (eq (plist-get (car (romacs-agent-children-rows parent)) :key) 'ended)))
        (when romacs-agent-ui--children-timer (cancel-timer romacs-agent-ui--children-timer))
        (delete-directory dir t)))))

(ert-deftest romacs-agent-children-cancelling-a-coordinator-cancels-its-tree ()
  ;; A coordinator's writers stop with it: nothing under a cancelled task
  ;; goes on editing, and each knows it after a restart.
  (romacs-agent-children-tests--with
    (let* ((coordinator (child 'idle))
           (writer (romacs-agent--make :id "wwwwwwww-0000-4000-8000-000000000000" :harness 'claude :state 'running
                                       :options (list :parent (romacs-agent-id coordinator))))
           (dirs (list (make-temp-file "romacs-children-" t) (make-temp-file "romacs-children-" t)))
           (stopped nil))
      (setf (romacs-agent-dir coordinator) (car dirs) (romacs-agent-dir writer) (cadr dirs))
      (puthash (romacs-agent-id writer) writer romacs-agent--sessions)
      (romacs-agent--index writer)
      (unwind-protect
          (cl-letf (((symbol-function 'romacs-mcp-check-instance) #'ignore)
                    ((symbol-function 'romacs-agent-tools--caller) (lambda () (romacs-agent-id parent)))
                    ((symbol-function 'romacs-agent-index-unloaded) #'ignore)
                    ((symbol-function 'romacs-agent-stop) (lambda (s &rest _) (push s stopped))))
            (romacs-agent-tools--cancel (romacs-mcp--object "taskId" (romacs-agent-id coordinator)))
            (should (romacs-agent-cancelled coordinator))
            (should (romacs-agent-cancelled writer))
            ;; Under a coordinator left unloaded with no supervisor (after a
            ;; restart), its writer still running is reached by the rows.
            (let ((late (romacs-agent--make :id "llllllll-0000-4000-8000-000000000000" :harness 'claude :state 'running
                                            :dir (car dirs) :options '(:parent "gone-coordinator"))))
              (puthash (romacs-agent-id late) late romacs-agent--sessions)
              (cl-letf (((symbol-function 'romacs-agent-index-unloaded)
                         (lambda (&optional id)
                           (when (or (null id) (equal id (romacs-agent-id coordinator)))
                             (list (list "gone-coordinator" nil nil nil nil nil nil
                                         (romacs-agent-id coordinator))))))
                        ((symbol-function 'romacs-agent-loaded)
                         (lambda (id) (and (not (equal id "gone-coordinator")) (gethash id romacs-agent--sessions)))))
                (romacs-agent--index late)
                (setf (romacs-agent-cancelled coordinator) nil)
                (should (memq late (romacs-agent-tools--subtree coordinator)))))
            (should (memq writer stopped))
            (should (file-exists-p (expand-file-name "cancelled" (cadr dirs)))))
        (when romacs-agent-ui--children-timer (cancel-timer romacs-agent-ui--children-timer))
        (mapc (lambda (dir) (delete-directory dir t)) dirs)))))

(ert-deftest romacs-agent-children-subtree-reaches-a-task-loaded-while-its-rows-wait ()
  ;; The rows' scan waits, and the task, read there as a row, is loaded
  ;; meanwhile: the rows leave it out, and the loaded children, read after
  ;; them, have it.
  (let* ((romacs-agent--sessions (make-hash-table :test #'equal))
         (romacs-agent--children (make-hash-table :test #'equal))
         (romacs-agent--requests (make-hash-table :test #'equal))
         (root (romacs-agent--make :id "rrrrrrrr-0000-4000-8000-000000000000" :harness 'claude :state 'idle))
         (task (romacs-agent--make :id "tttttttt-0000-4000-8000-000000000000" :harness 'claude :state 'running
                                   :options (list :parent (romacs-agent-id root)))))
    (puthash (romacs-agent-id root) root romacs-agent--sessions)
    (let ((scans 0))
      (cl-letf (((symbol-function 'romacs-agent-index-unloaded)
                 (lambda (&optional _id)
                   (when (= (cl-incf scans) 1)
                     (puthash (romacs-agent-id task) task romacs-agent--sessions)
                     (romacs-agent--index task))
                   nil)))
        (should (equal (mapcar #'romacs-agent-id (romacs-agent-tools--subtree root))
                       (list (romacs-agent-id root) (romacs-agent-id task))))
        ;; No second wait can admit another child under an already walked parent.
        (should (= scans 1))))))

(ert-deftest romacs-agent-children-a-cut-turn-ends-its-subagents ()
  (dolist (type '(done exit))
    (romacs-agent-children-tests--with
      (romacs-agent-ui--track-children parent (list :type 'tool :state 'started :id "t1" :name "Task"
                                                    :input (romacs-mcp--object "description" "cut")))
      (romacs-agent-ui--track-children parent (list :type type))
      (should (equal (romacs-agent-children-tests--summary parent) ""))
      (should (equal (plist-get (car (romacs-agent-children-rows parent)) :state) "cancelled"))
      (when romacs-agent-ui--children-timer (cancel-timer romacs-agent-ui--children-timer)))))

(ert-deftest romacs-agent-children-the-header-only-reads ()
  (romacs-agent-children-tests--with
    (child 'running)
    (romacs-agent-ui--summarize-children parent)
    (cl-letf (((symbol-function 'romacs-agent-ui--summarize-children) (lambda (&rest _) (error "Made for the header")))
              ((symbol-function 'romacs-agent-children) (lambda (&rest _) (error "Scanned for the header"))))
      (should (string-search "Working" (romacs-agent-ui--header-text (romacs-agent-ui--header-inputs parent)))))))

;; Work the harness runs on past its tool call: a background subagent, or
;; a command left running.

(ert-deftest romacs-agent-children-claude-task-notices ()
  (let ((line (lambda (json) (romacs-agent--decode-driver-record (romacs-agent--make :harness 'claude) 'out (json-parse-string json)))))
    (should (equal (funcall line "{\"type\":\"system\",\"subtype\":\"task_started\",\"task_id\":\"a1\",\"tool_use_id\":\"t1\",\"description\":\"Read package.json\",\"task_type\":\"local_agent\"}")
                   '((:type task :id "t1" :state started :task "a1" :title "Read package.json" :subagent t :background t))))
    ;; A subagent's own command is its.
    (should-not (funcall line "{\"type\":\"system\",\"subtype\":\"task_started\",\"task_id\":\"b2\",\"tool_use_id\":\"t5\",\"parent_task_id\":\"a1\",\"owned_by_subagent\":true}"))
    (should (equal (funcall line "{\"type\":\"system\",\"subtype\":\"task_updated\",\"task_id\":\"b3\",\"patch\":{\"is_backgrounded\":true}}")
                   '((:type task :task "b3" :state backgrounded))))
    ;; Its status update ending it ends its row (`task-end'), before its
    ;; notification; one that says it runs is no end.
    (dolist (status '(("completed" . completed) ("failed" . failed) ("killed" . stopped) ("stopped" . stopped)))
      (should (equal (funcall line (format "{\"type\":\"system\",\"subtype\":\"task_updated\",\"task_id\":\"b3\",\"patch\":{\"status\":\"%s\",\"end_time\":1}}" (car status)))
                     `((:type task-end :task "b3" :state ,(cdr status))))))
    (should-not (funcall line "{\"type\":\"system\",\"subtype\":\"task_updated\",\"task_id\":\"b3\",\"patch\":{\"status\":\"running\"}}"))
    (should (equal (funcall line "{\"type\":\"system\",\"subtype\":\"task_progress\",\"task_id\":\"a1\",\"tool_use_id\":\"t1\",\"description\":\"Reading\",\"last_tool_name\":\"Read\"}")
                   '((:type task :id "t1" :state progress :activity "Read"))))
    (should (equal (funcall line "{\"type\":\"system\",\"subtype\":\"task_notification\",\"task_id\":\"a1\",\"tool_use_id\":\"t1\",\"status\":\"completed\",\"summary\":\"Read it\"}")
                   '((:type task :id "t1" :state completed :summary "Read it"))))
    (should (eq (plist-get (car (funcall line "{\"type\":\"system\",\"subtype\":\"task_notification\",\"tool_use_id\":\"t1\",\"status\":\"killed\"}")) :state)
                'stopped))
    ;; Its tool not said: known by its task.
    (should (equal (funcall line "{\"type\":\"system\",\"subtype\":\"task_notification\",\"task_id\":\"a1\",\"tool_use_id\":null,\"status\":\"stopped\",\"summary\":\"Stopped\"}")
                   '((:type task :task "a1" :state stopped :summary "Stopped"))))
    (should (equal (funcall line "{\"type\":\"system\",\"subtype\":\"task_progress\",\"task_id\":\"a1\",\"description\":\"Reading\"}")
                   '((:type task :task "a1" :state progress :activity "Reading"))))
    (should (equal (funcall line "{\"type\":\"system\",\"subtype\":\"task_progress\",\"task_id\":\"a1\",\"subagent_type\":\"fork\",\"description\":\"Running\",\"last_tool_name\":\"Bash\"}")
                   '((:type task :task "a1" :state progress :activity "Bash" :subagent t))))
    ;; No tool to hang it on: nothing.
    (should-not (funcall line "{\"type\":\"system\",\"subtype\":\"task_started\",\"task_id\":\"a1\"}"))))

(defun romacs-agent-children-tests--claude (session &rest lines)
  "Follow Claude Code's LINES, JSON, in SESSION's workers."
  (dolist (json lines)
    (dolist (event (romacs-agent--decode-driver-record session 'out (json-parse-string json)))
      (romacs-agent-ui-track-workers session event))))

(ert-deftest romacs-agent-children-a-claude-task-ends-once ()
  ;; Its status update, then its notification, by its tool or by its task
  ;; alone: the row ends at the first and stays as it ended.
  (dolist (notification '("{\"type\":\"system\",\"subtype\":\"task_notification\",\"task_id\":\"b1\",\"tool_use_id\":\"t9\",\"status\":\"failed\",\"summary\":\"late\"}"
                          "{\"type\":\"system\",\"subtype\":\"task_notification\",\"task_id\":\"b1\",\"status\":\"failed\",\"summary\":\"late\"}"))
    (romacs-agent-children-tests--with
      (romacs-agent-children-tests--claude
       parent "{\"type\":\"system\",\"subtype\":\"task_started\",\"task_id\":\"b1\",\"tool_use_id\":\"t9\",\"description\":\"make\",\"task_type\":\"local_bash\"}"
       "{\"type\":\"system\",\"subtype\":\"task_updated\",\"task_id\":\"b1\",\"patch\":{\"is_backgrounded\":true}}"
       "{\"type\":\"system\",\"subtype\":\"task_updated\",\"task_id\":\"b1\",\"patch\":{\"status\":\"completed\",\"end_time\":1}}")
      (let ((ended (romacs-agent-ui-worker parent "t9")))
        (should (equal (plist-get ended :state) "completed"))
        (should-not (plist-get ended :task))
        (romacs-agent-children-tests--claude parent notification)
        (should (equal (romacs-agent-ui-worker parent "t9") ended)))
      (when romacs-agent-ui--children-timer (cancel-timer romacs-agent-ui--children-timer)))))

(ert-deftest romacs-agent-children-a-notification-by-its-task-ends-it ()
  ;; Its notification first, its tool not said: its row ends by its task,
  ;; and the update after it is none.
  (romacs-agent-children-tests--with
    (romacs-agent-children-tests--claude
     parent "{\"type\":\"system\",\"subtype\":\"task_started\",\"task_id\":\"b1\",\"tool_use_id\":\"t9\",\"description\":\"watch\",\"is_backgrounded\":true}"
     "{\"type\":\"system\",\"subtype\":\"task_progress\",\"task_id\":\"b1\",\"description\":\"polling\"}")
    (should (equal (plist-get (romacs-agent-ui-worker parent "t9") :activity) "polling"))
    (romacs-agent-children-tests--claude
     parent "{\"type\":\"system\",\"subtype\":\"task_notification\",\"task_id\":\"b1\",\"status\":\"completed\",\"summary\":\"seen\"}")
    (let ((ended (romacs-agent-ui-worker parent "t9")))
      (should (equal (plist-get ended :state) "completed"))
      (romacs-agent-children-tests--claude
       parent "{\"type\":\"system\",\"subtype\":\"task_updated\",\"task_id\":\"b1\",\"patch\":{\"status\":\"killed\"}}")
      (should (equal (romacs-agent-ui-worker parent "t9") ended)))
    (when romacs-agent-ui--children-timer (cancel-timer romacs-agent-ui--children-timer))))

(ert-deftest romacs-agent-children-a-task-ends-with-its-harness ()
  (romacs-agent-children-tests--with
    ;; A command in the foreground is its card's; sent to the background,
    ;; it has a row of its own.
    (romacs-agent-ui--track-children parent '(:type task :id "t9" :state started :task "b1" :title "make test"))
    (romacs-agent-ui--summarize-children parent)
    (should-not (romacs-agent-children-rows parent))
    (romacs-agent-ui--track-children parent '(:type task :task "b1" :state backgrounded))
    (romacs-agent-ui--summarize-children parent)
    (should (equal (plist-get (car (romacs-agent-children-rows parent)) :title) "make test"))
    ;; A worker, not a subagent: the header counts none.
    (should (equal (romacs-agent-children-tests--summary parent) ""))
    (romacs-agent-ui--track-children parent '(:type exit))
    (romacs-agent-ui--summarize-children parent)
    (should (equal (plist-get (car (romacs-agent-children-rows parent)) :state) "cancelled"))
    (when romacs-agent-ui--children-timer (cancel-timer romacs-agent-ui--children-timer))))

(ert-deftest romacs-agent-children-parser-ids-follow-their-worker ()
  (romacs-agent-children-tests--with
    (unwind-protect
        (let ((fold (lambda (&rest events)
                      (dolist (event (romacs-agent--apply-record-events parent events))
                        (romacs-agent-ui-track-workers parent event)))))
          (funcall fold '(:type tool :state started :id "bg" :name "Agent"))
          (funcall fold '(:type task :state started :id "bg" :task "worker" :subagent t))
          (funcall fold '(:type tool :state completed :id "bg"))
          (funcall fold '(:type tool :state started :id "child-tool" :parent "bg"))
          (funcall fold '(:type tool :state started :id "foreground"))
          (funcall fold '(:type record-state :state (:streamed "child-text"))
                   '(:type delta :parent "bg" :message "child-text"))
          (funcall fold '(:type record-state :state (:streamed "foreground-text")))
          (funcall fold '(:type done))
          (funcall fold '(:type input))
          (should (equal (plist-get (romacs-agent-ui-worker parent "bg") :state) "running"))
          (should (equal (gethash "child-tool" (romacs-agent-tools parent)) "bg"))
          (should (gethash "bg" (romacs-agent-tools parent)))
          (should (gethash "child-text" (romacs-agent-streamed parent)))
          (should-not (gethash "foreground" (romacs-agent-tools parent)))
          (should-not (gethash "foreground-text" (romacs-agent-streamed parent)))
          (funcall fold '(:type task :state completed :id "bg"))
          (funcall fold '(:type done))
          (funcall fold '(:type input))
          (should (zerop (hash-table-count (romacs-agent-tools parent))))
          (should (zerop (hash-table-count (romacs-agent-streamed parent))))
          (should-not (romacs-agent-ui-worker parent "bg")))
      (when romacs-agent-ui--children-timer (cancel-timer romacs-agent-ui--children-timer)))))

;; A worker whose end is only inferred, from what its service's row says.

(ert-deftest romacs-agent-children-an-inferred-end-gives-way ()
  ;; Ended by its service's row, the harness's own end of it, by its tool
  ;; or by its task alone, says how it ended; once.  One started after
  ;; the record the row was read at, or with no record known, is left.
  (dolist (by-task '(nil t))
    (romacs-agent-children-tests--with
      (romacs-agent-ui-track-workers parent '(:type task :id "t9" :state started :task "b1" :background t :seq 5))
      (romacs-agent-ui-track-workers parent '(:type task :id "t7" :state started :task "b3" :background t :seq 9))
      (romacs-agent-ui-track-workers parent '(:type task :id "t6" :state started :task "b4" :background t))
      (romacs-agent-ui-end-workers-but parent 6 nil)
      (should (equal (mapcar (lambda (id) (plist-get (romacs-agent-ui-worker parent id) :state)) '("t9" "t7" "t6"))
                     '("cancelled" "running" "running")))
      (should (plist-get (romacs-agent-ui-worker parent "t9") :inferred))
      (romacs-agent-ui-track-workers parent (if by-task '(:type task :task "b1" :state failed)
                                              '(:type task :id "t9" :state failed)))
      (let ((row (romacs-agent-ui-worker parent "t9")))
        (should (equal (plist-get row :state) "failed"))
        (should (plist-get row :unseen))
        (should-not (plist-get row :inferred))
        (romacs-agent-ui-track-workers parent '(:type task :id "t9" :state completed))
        (should (equal (romacs-agent-ui-worker parent "t9") row)))
      ;; Its next turn drops it, and its task with it.
      (romacs-agent-ui-end-workers-but parent 10 '("t6"))
      (romacs-agent-ui-track-workers parent '(:type input))
      (should-not (romacs-agent-ui-worker parent "t7"))
      (should-not (gethash "b3" (romacs-agent-ui--task-tools parent)))
      (when romacs-agent-ui--children-timer (cancel-timer romacs-agent-ui--children-timer)))))

;; A harness this editor stopped, put to sleep or replaced journals no
;; exit: what it ran in the background ended with it all the same.

(defun romacs-agent-children-tests--background (session)
  "Start a command in SESSION's background; its rows made, return its key."
  (romacs-agent-ui-track-workers session '(:type task :id "t9" :state started :task "b1" :title "make" :background t))
  (romacs-agent-ui--flush-rows (list session))
  (romacs-agent-ui--state-key session))

(ert-deftest romacs-agent-children-a-stopped-harness-ends-its-work ()
  (dolist (event '((:type status :text "asleep") (:type status :text "stopped")
                   (:type run) (:type run :harness agy)))
    (romacs-agent-children-tests--with
      (let ((session (child 'idle)))
        (setf (romacs-agent-state parent) 'idle)
        (should (eq (romacs-agent-children-tests--background session) 'waiting))
        (should (gethash parent romacs-agent-ui--children-changed))
        (romacs-agent-ui--flush-rows (list parent))
        (should (eq (romacs-agent-ui--state-key parent) 'waiting))
        (clrhash romacs-agent-ui--children-changed)
        (should (romacs-agent-ui--track-children session event))
        (should (equal (plist-get (romacs-agent-ui-worker session "t9") :state) "cancelled"))
        (clrhash romacs-agent-ui--children-changed)
        ;; Its rows made again: no longer waiting, and its parent told,
        ;; whose own rows, made again, wait no more.
        (romacs-agent-ui--flush-rows (list session))
        (should (eq (romacs-agent-ui--state-key session) 'idle))
        (should (gethash parent romacs-agent-ui--children-changed))
        (romacs-agent-ui--flush-rows (list parent))
        (should (eq (romacs-agent-ui--state-key parent) 'idle)))
      (when romacs-agent-ui--children-timer (cancel-timer romacs-agent-ui--children-timer)))))

(ert-deftest romacs-agent-children-a-lost-attachment-keeps-the-work ()
  ;; Detached, its supervisor may run on: its work goes on with it.
  (dolist (text '("detached" "supervisor not reachable"))
    (romacs-agent-children-tests--with
      (romacs-agent-children-tests--background parent)
      (romacs-agent-ui--track-children parent (list :type 'status :text text))
      (should (equal (plist-get (romacs-agent-ui-worker parent "t9") :state) "running"))
      (when romacs-agent-ui--children-timer (cancel-timer romacs-agent-ui--children-timer)))))

(ert-deftest romacs-agent-children-a-stop-unattached-ends-its-work ()
  ;; Stopped with nothing attached, no sentinel says so: the stop does,
  ;; and the work ends.
  (romacs-agent-children-tests--with
    (let ((root (make-temp-file "romacs-children-stop-" t))
          (romacs-agent-event-functions (list #'romacs-agent-ui--on-event)))
      (unwind-protect
          (cl-letf (((symbol-function 'call-process) (lambda (&rest _) 0))
                    ((symbol-function 'romacs-agent-watch-stop) #'ignore))
            (setf (romacs-agent-state parent) 'detached (romacs-agent-dir parent) root)
            (romacs-agent-children-tests--background parent)
            (romacs-agent-stop parent)
            (should (eq (romacs-agent-state parent) 'ended))
            (should (equal (plist-get (romacs-agent-ui-worker parent "t9") :state) "cancelled")))
        (when romacs-agent-ui--children-timer (cancel-timer romacs-agent-ui--children-timer))
        (delete-directory root t)))))

(ert-deftest romacs-agent-children-a-restore-ends-a-stopped-harness-work ()
  ;; Loaded with its harness gone, its work is over; one attached, or
  ;; detached with its supervisor perhaps running, keeps it.
  (let ((process (make-process :name "romacs-children-attached" :command '("cat") :noquery t)))
    (unwind-protect
        (dolist (case `((ended nil nil "cancelled") (unstarted nil nil "cancelled")
                        (idle reaped nil "cancelled") (idle t nil "cancelled")
                        (detached nil nil "running") (running nil ,process "running")
                        (detached t ,process "running")))
          (romacs-agent-children-tests--with
            (let ((root (make-temp-file "romacs-children-restore-" t)))
              (unwind-protect
                  (pcase-let ((`(,state ,stopped ,connection ,shown) case))
                    (setf (romacs-agent-state parent) state (romacs-agent-dir parent) root
                          (romacs-agent-connection parent) connection)
                    (when stopped (romacs-agent--set-stopped parent stopped))
                    (romacs-agent-children-tests--background parent)
                    (romacs-agent-ui--restore-workers parent nil)
                    (should (equal (plist-get (romacs-agent-ui-worker parent "t9") :state) shown))
                    (romacs-agent-ui--flush-rows (list parent))
                    (unless (equal shown "running") (should-not (eq (romacs-agent-ui--state-key parent) 'waiting))))
                (when romacs-agent-ui--children-timer (cancel-timer romacs-agent-ui--children-timer))
                (delete-directory root t)))))
      (delete-process process))))

;; Past nine workers, and glyphs for states.

(ert-deftest romacs-agent-children-glyphs ()
  (romacs-agent-children-tests--with
    (child 'running) (child 'waiting-approval)
    (let ((romacs-agent-glyphs t))
      (cl-letf (((symbol-function 'char-displayable-p) (lambda (_) t)))
        (should (equal (romacs-agent-children-tests--summary parent) "✋1 🧵2"))
        ;; Hovering lists them, what wants the user first.
        (should (equal (get-text-property 0 'help-echo (romacs-agent-children-summary parent))
                       "task 2: needs approval\ntask 1: working"))
        (should (equal (substring-no-properties (romacs-agent-ui--label (romacs-agent-ui--state-of (romacs-agent-ui--state-key parent)))) "🛠️")))
      ;; Turned off, a summary made before says words at once.
      (cl-letf (((symbol-function 'char-displayable-p) (lambda (_) t))
                ((symbol-function 'romacs-agent-sessions) (lambda () (list parent))))
        (romacs-agent-ui--summarize-children parent)
        (customize-set-variable 'romacs-agent-glyphs nil)
        (should (equal (substring-no-properties (romacs-agent-children-summary parent)) "1 needs approval · 2 threads live"))
        (customize-set-variable 'romacs-agent-glyphs t))
      ;; A frame that cannot draw them gets the words.
      (cl-letf (((symbol-function 'char-displayable-p) #'ignore))
        (should (equal (romacs-agent-children-tests--summary parent) "1 needs approval 2 threads live"))
        (should (equal (substring-no-properties (romacs-agent-ui--label (romacs-agent-ui--state-of (romacs-agent-ui--state-key parent)))) "Working"))))))

(ert-deftest romacs-agent-children-a-command-is-no-subagent ()
  ;; A command the harness runs in the background is a worker, not a subagent.
  (romacs-agent-children-tests--with
    (romacs-agent-ui--track-task parent '(:type task :id "c1" :state started :task "b1" :title "make test" :background t))
    (should (equal (romacs-agent-children-tests--summary parent) ""))
    (should (= (length (romacs-agent-children-rows parent)) 1))
    (romacs-agent-ui--track-subagent parent '(:type tool :id "s1" :state started :name "Agent" :input nil))
    (should (equal (romacs-agent-children-tests--summary parent) "1 working"))))

(ert-deftest romacs-agent-children-an-old-failure-is-seen-after-a-turn ()
  ;; Tasks that failed long ago: news while the parent's turn that knew of
  ;; them runs, seen once its next turn starts.
  (romacs-agent-children-tests--with
    (let ((romacs-agent-ui--turn-starts (make-hash-table :test #'eq :weakness 'key))
          (old (child 'idle :failed t :done-seq 3 :last-time 100.0))
          (seen nil))
      (child 'idle :failed t :done-seq 4 :last-time 100.0)
      (setf (romacs-agent-caught-up parent) t)
      (cl-letf (((symbol-function 'romacs-agent--manifest-put) #'ignore))
        (should (equal (romacs-agent-children-tests--summary parent) "2 failed"))
        (romacs-agent-ui--see-failed-children parent '(:type input :time 200.0))
        ;; The turn that knew of them runs, steered: still news.
        (romacs-agent-ui--see-failed-children parent '(:type input :time 210.0))
        (should (equal (romacs-agent-children-tests--summary parent) "2 failed"))
        (setf (romacs-agent-done-seq parent) 9)
        ;; A failure during that turn stays news through the next.
        (setq seen (child 'idle :failed t :done-seq 5 :last-time 250.0))
        (romacs-agent-ui--see-failed-children parent '(:type input :time 300.0))
        (should (equal (romacs-agent-children-tests--summary parent) "1 failed"))
        (should-not (romacs-agent-unseen-p old))
        (should (romacs-agent-unseen-p seen))
        (setf (romacs-agent-done-seq parent) 11)
        ;; A copy replaying a parent's journal sees nothing.
        (setf (romacs-agent-caught-up parent) nil)
        (romacs-agent-ui--see-failed-children parent '(:type input :time 400.0))
        (should (romacs-agent-unseen-p seen))))))

(provide 'romacs-agent-children-tests)
;;; romacs-agent-children-tests.el ends here

(ert-deftest romacs-agent-children-views-are-told-once-a-restore-ends ()
  ;; While a start restores, the rows of what it loads are made as they
  ;; come, but the views (the board) are told by the batch its end runs:
  ;; not a turn of loading at a time, each redrawing every row.
  (let ((romacs-agent-ui--children-changed (make-hash-table :test #'eq))
        (romacs-agent-ui--children-timer nil) (told 0) (rows 0))
    (cl-letf (((symbol-function 'romacs-agent-ui--flush-rows) (lambda (sessions) (cl-incf rows (length sessions))))
              ((symbol-function 'run-at-time) (lambda (_time _repeat f &rest args) (apply f args))))
      (let ((romacs-agent-ui-changed-hook (list (lambda () (cl-incf told)))))
        (let ((romacs-agent--restoring t))
          (dotimes (i 3) (romacs-agent-ui--children-changed (romacs-agent--make :id (format "s%d" i)))))
        (should (= rows 3))
        (should (= told 0))
        ;; Its end: the restored hook's batch.
        (romacs-agent-ui--batch)
        (should (= told 1))))))

(ert-deftest romacs-agent-children-watch-keeps-a-root-session-live ()
  (romacs-agent-children-tests--with
    (let ((root (make-temp-file "romacs-root-watch-" t))
          (romacs-agent-watch--watches (make-hash-table :test #'equal))
          (romacs-agent-watch--timer nil))
      (setf (romacs-agent-state parent) 'idle (romacs-agent-dir parent) root)
      (cl-letf (((symbol-function 'romacs-agent--state-root) (lambda () root))
                ((symbol-function 'romacs-agent-tools--caller) (lambda () "parent"))
                ((symbol-function 'romacs-agent-watch--output)
                 (lambda (_program _args then)
                   (funcall then "Id=build-check.service\nActiveState=active\nInvocationID=invocation\n" 0))))
        (unwind-protect
            (let* ((deferred (romacs-agent-watch--watch (romacs-mcp--object "unit" "build-check.service")))
                   (reply (car (funcall (nth 1 deferred)))))
              (should (equal (gethash "watching" reply) ["build-check.service"]))
              (should-not (plist-get (romacs-agent-options parent) :parent))
              (should-not (romacs-agent-children parent))
              (should (memq (romacs-agent-ui--state-key parent) romacs-agent-ui--live-keys)))
          (when romacs-agent-ui--children-timer (cancel-timer romacs-agent-ui--children-timer))
          (when romacs-agent-watch--timer (cancel-timer romacs-agent-watch--timer))
          (delete-directory root t))))))
