;;; romacs-agent-reap-tests.el --- A finished task's harness is stopped -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
(require 'ert)
(require 'cl-lib)
(require 'romacs-mcp)
(require 'romacs-test-socket)

;; Loading romacs-agent installs romacs-agent-tools: the endpoint's
;; registrations are left as they were.
(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent)
  (require 'romacs-agent-tools))

(defmacro romacs-agent-reap-tests--with (&rest body)
  "BODY with `review', an idle reviewer task under a unit, and `lane', an
idle task of another role; `scheduled' collects each reaper started (its
period), `stopped' each session stopped and `asleep' each reaped to sleep;
`working' says a shell runs among a task's processes."
  (declare (indent 0))
  `(let* ((romacs-agent--sessions (make-hash-table :test #'equal))
          (romacs-agent-tools--reaper nil)
          (romacs-agent-reap-after 300)
          (romacs-agent-sleep-after nil)
          (review (romacs-agent--make :id "r" :harness 'codex :state 'idle :unit "romacs-agent-r"
                                      :dir (make-temp-file "romacs-reap-" t)
                                      :last-time (- (float-time) 1000)
                                      :options '(:parent "lead" :role "review")))
          (lane (romacs-agent--make :id "l" :harness 'claude :state 'idle :unit "romacs-agent-l"
                                    :last-time (- (float-time) 1000)
                                    :options '(:parent "lead" :role "implementation")))
          (scheduled nil) (stopped nil) (asleep nil) (working nil) (supervisors nil))
     ;; Each attached to its supervisor, as a running harness is.
     (dolist (s (list review lane))
       (push (make-process :name "romacs-reap-supervisor" :command '("cat") :noquery t) supervisors)
       (setf (romacs-agent-connection s) (car supervisors) (romacs-agent-caught-up s) t)
       (puthash (romacs-agent-id s) s romacs-agent--sessions))
     (cl-letf (((symbol-function 'run-at-time)
                (lambda (_delay repeat function &rest _)
                  (when (eq function #'romacs-agent-tools--reap-sweep) (push repeat scheduled))
                  (timer-create)))
               ((symbol-function 'romacs-agent-stop) (lambda (s &optional reaped) (push s stopped) (when reaped (push s asleep))))
               ((symbol-function 'romacs-agent-tools--working-p) (lambda (_s) working)))
       (unwind-protect (progn ,@body)
         (mapc #'delete-process supervisors)
         (delete-directory (romacs-agent-dir review) t)))))

;; One reaper looks at every task, never a timer a task: thousands of
;; tasks recorded cost nothing while none of their harnesses runs.
(ert-deftest romacs-agent-reap-a-delegated-task-after-its-turn ()
  (romacs-agent-reap-tests--with
    ;; A user's own session's end runs no reaper.
    (romacs-agent-tools--reap-on-event (romacs-agent--make :id "u" :state 'idle :options nil) (list :type 'done))
    (should-not scheduled)
    ;; Its tasks' ends, replayed or live, whatever their role: one reaper.
    (dotimes (_ 3) (romacs-agent-tools--reap-on-event review (list :type 'done)))
    (romacs-agent-tools--reap-on-event lane (list :type 'done))
    (should (equal scheduled (list romacs-agent-tools--reap-every)))
    ;; Stopped to sleep, not ended; with no harness left running, the
    ;; reaper stops.
    (romacs-agent-tools--reap-sweep)
    (should (equal (sort (mapcar #'romacs-agent-id asleep) #'string<) '("l" "r")))
    (should-not romacs-agent-tools--reaper)))

(ert-deftest romacs-agent-reap-keeps-a-task-at-work ()
  (romacs-agent-reap-tests--with
    (remhash "l" romacs-agent--sessions)
    (cl-flet ((reaped-p (setup)
                (setq stopped nil)
                (romacs-agent-tools--reap-watch)
                (let ((saved (copy-romacs-agent review)))
                  (funcall setup)
                  (romacs-agent-tools--reap-sweep)
                  (puthash "r" saved romacs-agent--sessions)
                  (setq review saved)
                  ;; A copy shares its approvals table: none is left asked.
                  (clrhash (romacs-agent-approvals review))
                  (and stopped t))))
      (should-not (reaped-p (lambda () (setf (romacs-agent-state review) 'running))))
      (should-not (reaped-p (lambda () (romacs-agent--enqueue review (romacs-agent-item "more")))))
      (should-not (reaped-p (lambda () (puthash "q" t (romacs-agent-approvals review)))))
      (should-not (reaped-p (lambda () (setf (romacs-agent-cancelled review) t))))
      (should-not (reaped-p (lambda () (setf (romacs-agent-state review) 'ended))))
      ;; A shell it started still runs (a build in the background): kept,
      ;; the reaper still looking.
      (should-not (reaped-p (lambda () (setq working t))))
      (setq working nil)
      (should romacs-agent-tools--reaper)
      ;; Spoken to lately: kept until its time is up.
      (should-not (reaped-p (lambda () (setf (romacs-agent-last-time review) (- (float-time) 100)))))
      (should romacs-agent-tools--reaper)
      (should (reaped-p #'ignore)))))

(ert-deftest romacs-agent-reap-a-quiet-task-idle-its-time ()
  ;; A restart left a finished task unloaded, its supervisor running: the
  ;; reaper stops it from its own files when its row says it sat idle its
  ;; time, never loading it, and keeps looking at one whose time is not
  ;; yet up; a user's own, never.
  (romacs-agent-reap-tests--with
    (clrhash romacs-agent--sessions)
    (let ((romacs-agent--quiet (make-hash-table :test #'equal))
          (romacs-agent--settled-live (make-hash-table :test #'equal))
          (loaded nil) (reaped nil)
          (rows (list (cons "old" (romacs-agent--make :id "old" :options '(:parent "lead") :last-time (- (float-time) 1000)))
                      (cons "new" (romacs-agent--make :id "new" :options '(:parent "lead") :last-time (float-time)))
                      (cons "mine" (romacs-agent--make :id "mine" :last-time 0)))))
      (dolist (row rows) (puthash (car row) 1 romacs-agent--quiet))
      (cl-letf (((symbol-function 'romacs-agent-index-session) (lambda (id) (cdr (assoc id rows))))
                ((symbol-function 'romacs-agent-load-session) (lambda (id) (push id loaded) t))
                ((symbol-function 'romacs-agent-tools--reap-host) (lambda (id) (push id reaped) 'reaped)))
        (romacs-agent-tools--reap-watch)
        (romacs-agent-tools--reap-sweep)
        (should (equal reaped '("old")))
        (should-not loaded)
        ;; "new" still to look at: the reaper runs on.
        (should romacs-agent-tools--reaper)))))

(ert-deftest romacs-agent-reap-waits-for-what-it-was-told-and-its-replay ()
  (romacs-agent-reap-tests--with
    (remhash "l" romacs-agent--sessions)
    ;; A message written and not yet journaled back: still at work.
    (setf (romacs-agent-requests review) 7 (romacs-agent-inputs review) 6)
    (romacs-agent-tools--reap-sweep)
    (should-not stopped)
    (setf (romacs-agent-inputs review) 7)
    ;; Its replay not over: not yet.
    (setf (romacs-agent-caught-up review) nil)
    (romacs-agent-tools--reap-sweep)
    (should-not stopped)
    (setf (romacs-agent-caught-up review) t)
    (romacs-agent-tools--reap-sweep)
    (should (equal stopped (list review)))
    ;; Detached, its unit's name kept: no harness to stop, none watched.
    (setq stopped nil)
    (delete-process (romacs-agent-connection review))
    (romacs-agent-tools--reap-watch)
    (romacs-agent-tools--reap-sweep)
    (should-not stopped)
    (should-not romacs-agent-tools--reaper)))

(ert-deftest romacs-agent-reap-a-stopped-task-takes-its-messages-when-resumed ()
  (romacs-agent-reap-tests--with
    (let ((written nil) (resumed nil) (continued nil)
          (process (make-process :name "romacs-reap-fixture" :command '("cat") :noquery t)))
      (unwind-protect
          (cl-letf (((symbol-function 'romacs-agent--input) (lambda (_s text &rest _) (push text written)))
                    ((symbol-function 'romacs-agent-resume) (lambda (s) (push s resumed)))
                    ((symbol-function 'romacs-agent--continue) (lambda (s) (push s continued) s)))
            ;; Stopping, its harness still attached: kept for after.
            (romacs-agent--set-stopped review t)
            (setf (romacs-agent-connection review) process
                  (romacs-agent-driver-state review) '(:ready t))
            (romacs-agent-send review "one more")
            (should-not written)
            (should (= (romacs-agent-queue-length review) 1))
            (should-not resumed)
            ;; Gone: what waits resumes it.
            (process-put process 'romacs-agent review)
            (delete-process process)
            (romacs-agent--sentinel process "killed")
            (should (eq (romacs-agent-state review) 'ended))
            (should (equal resumed (list review)))
            ;; Sent after it had gone: resumed at once.
            (setq resumed nil)
            (romacs-agent-send review "and another")
            (should (equal resumed (list review)))
            ;; A wake for a stopped parent goes on with it first.
            (romacs-agent-tools--deliver review "Delegated task x" #'ignore)
            (should (equal continued (list review))))
        (when (process-live-p process) (delete-process process))))))

(ert-deftest romacs-agent-reap-a-selection-restart-resumes-on-the-selection ()
  ;; A selection restarts a harness run without a unit: stopped here, a
  ;; message held.  Its end resumes it on the selection, once.
  (let* ((dir (make-temp-file "romacs-restart-" t))
         (session (romacs-agent--make :id "x" :harness 'claude :state 'idle :dir dir :options '(:model "old")
                                      :host-socket (expand-file-name "none.sock" dir)))
         (process (make-process :name "romacs-restart-fixture" :command '("cat") :noquery t))
         (resumed nil))
    (unwind-protect
        (cl-letf (((symbol-function 'romacs-agent-resume)
                   (lambda (s) (push (plist-get (romacs-agent-options s) :model) resumed)))
                  ((symbol-function 'romacs-agent-stop) (lambda (s) (romacs-agent--set-stopped s t)))
                  ((symbol-function 'romacs-agent--manifest) #'ignore)
                  ((symbol-function 'romacs-agent--note) #'ignore)
                  ((symbol-function 'run-at-time) #'ignore))
          (setf (romacs-agent-connection session) process
                (romacs-agent-pending-selection session) (list :state 'applying :waiting '("x") :model "new"))
          (romacs-agent--enqueue session (romacs-agent-item "held"))
          (process-put process 'romacs-agent session)
          (romacs-agent--restart session)
          (delete-process process)
          (romacs-agent--sentinel process "killed")
          (should (equal resumed '("new")))
          ;; Under a unit, the harness gone before its unit is: a message
          ;; delivered then (a task's, a child's result) leaves the resume
          ;; to the restart.
          (setq resumed nil)
          (romacs-agent--set-stopped session nil)
          (setf (romacs-agent-connection session) nil
                (romacs-agent-options session) '(:model "old")
                (romacs-agent-pending-selection session) (list :state 'restarting :model "new"))
          (romacs-agent--continue session)
          (should-not resumed)
          (setf (romacs-agent-pending-selection session)
                (plist-put (romacs-agent-pending-selection session) :stopped t))
          (romacs-agent--restarted session)
          (should (equal resumed '("new"))))
      (when (process-live-p process) (delete-process process))
      (delete-directory dir t))))

(ert-deftest romacs-agent-reap-stopped-reads-no-field-after-a-reload ()
  ;; Loaded over a definition whose record had the field: its accessor's
  ;; inliner goes, and callers compiled now read the mark.
  (function-put 'romacs-agent-stopped 'compiler-macro (lambda (_form &rest _) '(error "inlined field")))
  (let ((romacs-mcp-call-function romacs-mcp-call-function)
        (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
    (load "romacs-agent" nil t))
  (should-not (function-get 'romacs-agent-stopped 'compiler-macro))
  (let ((dir (make-temp-file "romacs-stopped-" t)))
    (unwind-protect
        (let ((session (romacs-agent--make :id "x" :harness 'claude :dir dir)))
          (romacs-agent--set-stopped session t)
          (should (funcall (byte-compile (lambda (s) (romacs-agent-stopped s))) session)))
      (delete-directory dir t))))

(ert-deftest romacs-agent-reap-a-stopped-socket-left-is-ended ()
  (let* ((root (make-temp-file "romacs-stopped-" t))
         ;; Its socket's directory is short: TMPDIR may not be.
         (run (romacs-test-socket-directory "reap-"))
         (session (romacs-agent--make :id "ssssssss-1111-4000-8000-000000000000" :harness 'claude :state 'detached :dir root :journal-start 0
                                      :host-socket (expand-file-name "gone.sock" run))))
    (unwind-protect
        (progn (write-region "" nil (expand-file-name "journal.jsonl" root))
               (romacs-agent--set-stopped session t)
               (romacs-agent--attach session 0)
               (should (eq (romacs-agent-state session) 'ended))
               ;; An earlier run's journaled exit replays first: still ended.
               (write-region (concat (json-serialize (romacs-mcp--object "seq" 1 "note" (romacs-mcp--object "type" "run"))) "\n"
                                     (json-serialize (romacs-mcp--object "seq" 2 "exit" 0)) "\n")
                             nil (expand-file-name "journal.jsonl" root))
               (setf (romacs-agent-state session) 'detached (romacs-agent-seq session) 0)
               (romacs-agent--attach session 0)
               (should (= (romacs-agent-seq session) 2))
               (should (eq (romacs-agent-state session) 'ended)))
      (delete-directory root t)
      (delete-directory run t))))

(ert-deftest romacs-agent-reap-a-user-s-idle-session-after-its-own-time ()
  ;; A user's own session sleeps too, after `romacs-agent-sleep-after':
  ;; no harness holds a sign-in for days.
  (romacs-agent-reap-tests--with
    (let* ((romacs-agent-sleep-after 3600)
           (own (romacs-agent--make :id "u" :harness 'claude :state 'idle :unit "romacs-agent-u"
                                    :last-time (- (float-time) 4000) :options nil))
           (recent (romacs-agent--make :id "v" :harness 'claude :state 'idle :unit "romacs-agent-v"
                                       :last-time (- (float-time) 600) :options nil)))
      (dolist (s (list own recent))
        (push (make-process :name "romacs-reap-supervisor" :command '("cat") :noquery t) supervisors)
        (setf (romacs-agent-connection s) (car supervisors) (romacs-agent-caught-up s) t)
        (puthash (romacs-agent-id s) s romacs-agent--sessions))
      (should (= (romacs-agent-tools--reap-delay own) 3600))
      (should (= (romacs-agent-tools--reap-delay review) 300))
      ;; Its turn's end runs the reaper, as a task's does.
      (romacs-agent-tools--reap-on-event own (list :type 'done))
      (should (equal scheduled (list romacs-agent-tools--reap-every)))
      ;; Idle past its hour: asleep; idle ten minutes: kept.
      (romacs-agent-tools--reap-sweep)
      (should (memq own asleep))
      (should-not (memq recent stopped)))))

(ert-deftest romacs-agent-reap-any-delegated-task-and-on-restore ()
  (romacs-agent-reap-tests--with
    ;; A task some session delegated, whatever its role, or none.
    (should (= (romacs-agent-tools--reap-delay lane) 300))
    (should (= (romacs-agent-tools--reap-delay (romacs-agent--make :id "n" :options '(:parent "lead"))) 300))
    ;; A user's own session: its own time, here never.
    (should-not (romacs-agent-tools--reap-delay (romacs-agent--make :id "u" :options nil)))
    (let ((romacs-agent-reap-after nil)) (should-not (romacs-agent-tools--reap-delay lane)))
    ;; A restart runs the reaper, once however often it says so: its
    ;; first look finds the tasks already idle.
    (should (memq #'romacs-agent-tools--reap-watch romacs-agent-restored-hook))
    (romacs-agent-tools--reap-watch)
    (romacs-agent-tools--reap-watch)
    (should (equal scheduled (list romacs-agent-tools--reap-every)))
    (romacs-agent-tools--reap-sweep)
    (should (equal (sort (mapcar #'romacs-agent-id asleep) #'string<) '("l" "r")))))

;;; Defaults, live options, parents let go, late attachments

(ert-deftest romacs-agent-reap-defaults-sleep-idle-harnesses ()
  ;; Sleep is lossless, no cap: by default a task sleeps after ten idle
  ;; minutes, a user's own session after an hour; nil stays "never".
  (should (eql (eval (car (get 'romacs-agent-reap-after 'standard-value)) t) 600))
  (should (eql (eval (car (get 'romacs-agent-sleep-after 'standard-value)) t) 3600))
  (dolist (option '(romacs-agent-reap-after romacs-agent-sleep-after))
    (should (equal (get option 'custom-type) '(choice (const :tag "Never" nil) number)))
    (should (eq (get option 'custom-set) #'romacs-agent-tools--reap-option-set))))

(ert-deftest romacs-agent-reap-an-option-set-sweeps-the-idle-at-once ()
  ;; Set while tasks sit idle and no turn ends: the reaper runs anew, at
  ;; the period the new time asks, and its first look puts them to sleep.
  (romacs-agent-reap-tests--with
    (let ((plist (copy-sequence (symbol-plist 'romacs-agent-reap-after)))
          (romacs-agent-reap-after nil))
      (unwind-protect
          (progn
            (romacs-agent-tools--reap-sweep)
            (should-not asleep)
            (customize-set-variable 'romacs-agent-reap-after 30)
            (should (eql romacs-agent-reap-after 30))
            (should (equal scheduled '(30)))
            ;; Set again while it runs: the old timer goes, a new one at
            ;; the new period, never two.
            (let ((old romacs-agent-tools--reaper))
              (customize-set-variable 'romacs-agent-reap-after 900)
              (should-not (eq romacs-agent-tools--reaper old)))
            (should (equal scheduled (list romacs-agent-tools--reap-every 30)))
            (customize-set-variable 'romacs-agent-reap-after 30)
            (romacs-agent-tools--reap-sweep)
            (should (equal (sort (mapcar #'romacs-agent-id asleep) #'string<) '("l" "r"))))
        (setplist 'romacs-agent-reap-after plist)))))

(ert-deftest romacs-agent-reap-a-sweep-keeps-a-reaper-asked-for-meanwhile ()
  ;; While its stops run Lisp, the reaper is asked to run: an option set
  ;; puts a new timer in place, a task attached late asks for the one
  ;; running.  The sweep, which found nothing left to watch before, leaves
  ;; it running.
  (dolist (meanwhile
           (list (lambda (_late) (customize-set-variable 'romacs-agent-reap-after 30))
                 (lambda (late)
                   (setf (romacs-agent-connection late)
                         (make-process :name "romacs-reap-late" :command '("cat") :noquery t))
                   (romacs-agent-tools--reap-caught-up late))))
    (romacs-agent-reap-tests--with
      (let ((plist (copy-sequence (symbol-plist 'romacs-agent-reap-after)))
            (late (romacs-agent--make :id "late" :harness 'claude :state 'idle :caught-up t
                                      :last-time (float-time) :options '(:parent "lead")))
            (once nil))
        (puthash "late" late romacs-agent--sessions)
        (unwind-protect
            (cl-letf (((symbol-function 'romacs-agent-stop)
                       (lambda (s &optional _)
                         (push s stopped)
                         (unless once (setq once t) (funcall meanwhile late)))))
              (romacs-agent-tools--reap-watch)
              (romacs-agent-tools--reap-sweep)
              (should stopped)
              (should (timerp romacs-agent-tools--reaper))
              ;; Its next look, asked for by none, finds none left and stops.
              (setf (romacs-agent-last-time late) 0)
              (romacs-agent-tools--reap-sweep)
              (should-not romacs-agent-tools--reaper))
          (when (processp (romacs-agent-connection late)) (delete-process (romacs-agent-connection late)))
          (setplist 'romacs-agent-reap-after plist))))))

(ert-deftest romacs-agent-reap-a-let-go-parent-s-idle-tasks-sleep ()
  ;; Its parent settled, cancelled or stopped by its user: its idle tasks
  ;; sleep at the reaper's next look, even with no idle time set; a
  ;; parent asleep, or not recorded, lets none go.
  (romacs-agent-reap-tests--with
    (let* ((romacs-agent-reap-after nil)
           (dir (make-temp-file "romacs-reap-lead-" t))
           (lead (romacs-agent--make :id "lead" :harness 'claude :state 'idle :dir dir :options nil)))
      (unwind-protect
          (progn
            (should-not (romacs-agent-tools--reap-delay review))
            (puthash "lead" lead romacs-agent--sessions)
            (should-not (romacs-agent-tools--reap-delay review))
            (romacs-agent--set-stopped lead 'reaped)
            (should-not (romacs-agent-tools--let-go-p "lead"))
            ;; Stopped by its user: the status its views are told arms it.
            (romacs-agent--set-stopped lead t)
            (should (eql (romacs-agent-tools--reap-delay review) 0))
            (romacs-agent-tools--reap-on-event lead '(:type status :text "stopped"))
            (should (equal scheduled (list romacs-agent-tools--reap-every)))
            (romacs-agent-tools--reap-sweep)
            (should (equal (sort (mapcar #'romacs-agent-id asleep) #'string<) '("l" "r")))
            (romacs-agent--set-stopped lead nil)
            (setf (romacs-agent-cancelled lead) t)
            (should (romacs-agent-tools--let-go-p "lead"))
            ;; Cancelled: its status arms the reaper as a stop's does.
            (setq scheduled nil romacs-agent-tools--reaper nil)
            (romacs-agent-tools--reap-on-event lead '(:type status :text "cancelled"))
            (should (equal scheduled (list romacs-agent-tools--reap-every)))
            ;; Settled, and not loaded: its row says so, never loaded.
            (remhash "lead" romacs-agent--sessions)
            (cl-letf (((symbol-function 'romacs-agent-index-session)
                       (lambda (id) (and (equal id "lead")
                                         (romacs-agent--make :id "lead" :settled-seq romacs-agent--inactive-settlement))))
                      ((symbol-function 'romacs-agent-load-session) (lambda (id) (error "Loaded %s" id))))
              (should (romacs-agent-tools--let-go-p "lead"))
              (should (eql (romacs-agent-tools--reap-delay lane) 0))
              ;; Unloaded, its supervisor running: its files say it is due.
              (should (eq (romacs-agent-tools--time-up
                           (romacs-mcp--object "options" (romacs-mcp--object "parent" "lead"))
                           (romacs-mcp--object "updated" (float-time)))
                          t))))
        (delete-directory dir t)))))

(ert-deftest romacs-agent-reap-a-parent-settled-runs-the-reaper ()
  (romacs-agent-reap-tests--with
    (let ((romacs-agent-reap-after nil)
          (lead (romacs-agent--make :id "lead" :harness 'claude :state 'idle :options nil
                                    :settled-seq romacs-agent--inactive-settlement)))
      (puthash "lead" lead romacs-agent--sessions)
      (romacs-agent-tools--reap-on-event lead '(:type settled))
      (should (equal scheduled (list romacs-agent-tools--reap-every)))
      (romacs-agent-tools--reap-sweep)
      (should (equal (sort (mapcar #'romacs-agent-id asleep) #'string<) '("l" "r"))))))

(ert-deftest romacs-agent-reap-a-task-attached-late-is-looked-at ()
  ;; Loaded when asked for or reattached, its replay raising no turn end:
  ;; its catching up runs the reaper; one no reaper watches runs none.
  (romacs-agent-reap-tests--with
    (should (memq #'romacs-agent-tools--reap-caught-up romacs-agent-caught-up-functions))
    (romacs-agent-tools--reap-caught-up (romacs-agent--make :id "u" :state 'idle :options nil))
    (should-not scheduled)
    (romacs-agent-tools--reap-caught-up review)
    (should (equal scheduled (list romacs-agent-tools--reap-every)))))

(ert-deftest romacs-agent-reap-a-reaped-task-sleeps-idle-and-resumes-its-conversation ()
  ;; Reaped, its harness gone: idle, not ended, here and after a restart,
  ;; its task still completed; its next message (task_send, or what a
  ;; watch tells it) runs its harness again on its own conversation.
  (let* ((root (make-temp-file "romacs-reaped-" t))
         (romacs-agent--sessions (make-hash-table :test #'equal))
         (session (romacs-agent--make :id "ssssssss-0000-4000-8000-000000000000" :harness 'claude :state 'idle
                                      :dir root :cwd root :host-socket (expand-file-name "host.sock" root)
                                      :turns 1 :options '(:parent "lead")))
         (process (make-process :name "romacs-reaped-fixture" :command '("cat") :noquery t))
         (launched nil))
    (unwind-protect
        (cl-letf (((symbol-function 'call-process) (lambda (&rest _) 0))
                  ((symbol-function 'signal-process) #'ignore)
                  ((symbol-function 'run-at-time) #'ignore))
          (puthash (romacs-agent-id session) session romacs-agent--sessions)
          (process-put process 'romacs-agent session)
          (setf (romacs-agent-connection session) process (romacs-agent-unit session) "romacs-agent-s")
          (write-region "" nil (romacs-agent-host-socket session))
          (romacs-agent-stop session t)
          (delete-process process)
          (romacs-agent--sentinel process "killed")
          (should (romacs-agent-reaped-p session))
          (should (eq (romacs-agent-state session) 'idle))
          (should (equal (romacs-agent-tools--status (romacs-agent-summary (romacs-agent-id session))) "completed"))
          ;; Its supervisor's socket left behind is no harness running unseen.
          (should-not (romacs-agent--harness-unseen-p session))
          ;; A restart reads it asleep too.
          (romacs-agent--write-json (expand-file-name "manifest.json" root)
                                    (romacs-mcp--object "id" "tttttttt-0000-4000-8000-000000000000" "harness" "claude"
                                                        "hostSocket" (expand-file-name "none.sock" root)))
          (write-region "" nil (expand-file-name "journal.jsonl" root))
          (should (eq (romacs-agent-state (romacs-agent--load root)) 'idle))
          ;; Its next message resumes it on its conversation, then goes.
          (cl-letf (((symbol-function 'romacs-agent--launch) (lambda (_s argv &rest _) (push argv launched)))
                    ((symbol-function 'romacs-agent--check-config-dir) #'ignore)
                    ((symbol-function 'romacs-agent--check-companions) #'ignore)
                    ((symbol-function 'romacs-agent--attach) #'ignore))
            (romacs-agent-send session "and a second round"))
          (should (equal (length launched) 1))
          (should (equal (car launched) (romacs-agent--argv session t)))
          (should (member "--resume" (car launched)))
          (should (eq (romacs-agent-state session) 'starting))
          (should (= (romacs-agent-queue-length session) 1)))
      (when (process-live-p process) (delete-process process))
      (delete-directory root t))))

(ert-deftest romacs-agent-reap-a-stopped-session-reads-ended ()
  (let* ((root (make-temp-file "romacs-stopped-" t))
         (romacs-agent--sessions (make-hash-table :test #'equal))
         (session (romacs-agent--make :id "ssssssss-0000-4000-8000-000000000000" :harness 'claude :state 'idle
                                      :dir root :cwd root :host-socket (expand-file-name "host.sock" root)))
         (process (make-process :name "romacs-stopped-fixture" :command '("cat") :noquery t)))
    (unwind-protect
        (cl-letf (((symbol-function 'call-process) (lambda (&rest _) 0))
                  ((symbol-function 'signal-process) #'ignore)
                  ((symbol-function 'run-at-time) #'ignore))
          (puthash (romacs-agent-id session) session romacs-agent--sessions)
          (process-put process 'romacs-agent session)
          (setf (romacs-agent-connection session) process (romacs-agent-unit session) "romacs-agent-s")
          (write-region "" nil (romacs-agent-host-socket session))
          (romacs-agent-stop session)
          (delete-process process)
          (romacs-agent--sentinel process "killed")
          ;; Its supervisor journaled no end, yet it ended: not detached,
          ;; nothing looked for again.
          (should (eq (romacs-agent-state session) 'ended))
          (should (= (gethash session romacs-agent--reattaching 0) 0))
          ;; A restart knows.
          (romacs-agent--write-json (expand-file-name "manifest.json" root)
                                    (romacs-mcp--object "id" "tttttttt-0000-4000-8000-000000000000" "harness" "claude"
                                                        "hostSocket" (expand-file-name "none.sock" root)))
          (write-region "" nil (expand-file-name "journal.jsonl" root))
          (should (eq (romacs-agent-state (romacs-agent--load root)) 'ended))
          ;; Launched again: no longer stopped.
          (cl-letf (((symbol-function 'romacs-agent--route-here) #'ignore)
                    ((symbol-function 'romacs-agent--manifest) #'ignore))
            (romacs-agent--launch session '("harness")))
          (should-not (romacs-agent-stopped session))
          (should-not (file-exists-p (expand-file-name "stopped" root))))
      (when (process-live-p process) (delete-process process))
      (delete-directory root t))))

(ert-deftest romacs-agent-reap-works-out-a-tasks-own-processes ()
  ;; A supervisor run detached shares the cgroup it was started in (a
  ;; test's editor inside a lane's unit): its own processes are its
  ;; descendants, never what else runs in that cgroup.  A shell among them
  ;; is work going on; a harness's other processes are not.
  (let* ((idle (make-process :name "romacs-reap-idle" :command '("sleep" "30") :noquery t))
         (busy (make-process :name "romacs-reap-busy" :noquery t
                             :command '("python3" "-c" "import subprocess, time; subprocess.Popen(['sh', '-c', 'sleep 30; :']); time.sleep(30)")))
         (host nil)
         (session (romacs-agent--make :id "w" :state 'idle :unit nil :options '(:parent "lead"))))
    (unwind-protect
        (cl-letf (((symbol-function 'romacs-agent--host-pid) (lambda (_s) host)))
          (setq host (process-id idle))
          (should-not (romacs-agent-tools--working-p session))
          (setq host (process-id busy))
          ;; Its shell, once started.
          (let ((end (+ (float-time) 10)))
            (while (and (not (romacs-agent-tools--working-p session)) (< (float-time) end)) (sleep-for 0.1)))
          (should (romacs-agent-tools--working-p session))
          ;; A unit that is not the cgroup it runs in: its descendants still.
          (setf (romacs-agent-unit session) "romacs-agent-not-this-one")
          (setq host (process-id idle))
          (should-not (romacs-agent-tools--working-p session)))
      (delete-process idle)
      (delete-process busy))))

(provide 'romacs-agent-reap-tests)
;;; romacs-agent-reap-tests.el ends here
