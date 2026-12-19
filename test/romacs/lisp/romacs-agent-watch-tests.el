;;; romacs-agent-watch-tests.el --- A task told when the units it waits on end -*- lexical-binding: t; -*-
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
  (require 'romacs-agent-watch))

(ert-deftest romacs-agent-watch-reads-systemd ()
  (let ((states (romacs-agent-watch--states
                 "Id=check-a.service\nActiveState=active\n\nId=check-b.service\nActiveState=inactive\n\nId=c.service\nActiveState=failed\n")))
    (should (equal (plist-get (gethash "check-a.service" states) :state) "active"))
    (should-not (plist-get (gethash "check-a.service" states) :invocation))
    (should (equal (mapcar #'car (romacs-agent-watch--ended
                                  (list (cons "t1" '(:unit "check-a")) (cons "t2" '(:unit "check-b.service"))
                                        (cons "t3" '(:unit "c.service")) (cons "t4" '(:unit "unanswered")))
                                  states))
                   ;; Running and unnamed units are still waited on.
                   '("t2" "t3")))))

(ert-deftest romacs-agent-watch-parses-exit-records ()
  (let ((id "76c58ced7ce741669e018765c54ff31a"))
    (pcase-dolist (`(,fields ,text)
                  '((("success" "exited" "0") "exited, status=0 (success)")
                    (("exit-code" "exited" "7") "exited, status=7 (exit-code)")
                    (("success" "killed" "TERM") "killed, signal=TERM")
                    (("core-dump" "dumped" "SEGV") "dumped, signal=SEGV")
                    (("signal" "killed" "RTMIN+1") "killed, signal=RTMIN+1")))
      (let* ((expected (append fields (list id)))
             (record (romacs-agent-watch--parse-exit-record
                      (concat (string-join expected " ") "\n"))))
        (should (equal record expected))
        (should (equal (romacs-agent-watch--exit-text record) text))))
    ;; No exit status past 255, nor a signal not named.
    (dolist (fields '(("success" "exited" "999") ("success" "exited" "0007") ("signal" "killed" "+1")))
      (should-not (romacs-agent-watch--parse-exit-record (concat (string-join (append fields (list id)) " ") "\n"))))))

(defmacro romacs-agent-watch-tests--with (&rest body)
  "BODY with the lead `lead' calling and its idle task `child', in a
private directory `root'.  `told' collects (TASK . TEXT) a task is told,
systemd reports `state', `invocation', `loaded', `result', `main-code',
`main-status' and `collect' for each unit; by default no result."
  (declare (indent 0))
  `(let* ((root (make-temp-file "romacs-watch-" t))
          (process-environment (copy-sequence process-environment))
          (romacs-agent--sessions (make-hash-table :test #'equal))
          (romacs-agent--children (make-hash-table :test #'equal))
          (romacs-agent-watch--schedules (make-hash-table :test #'equal))
          (romacs-agent-watch--watches (make-hash-table :test #'equal))
          (romacs-agent-watch--timer nil) (romacs-agent-watch--asking nil)
          (lead (romacs-agent--make :id "lead" :harness 'claude :state 'idle :dir root))
          (child (romacs-agent--make :id "child" :harness 'claude :state 'idle :title "lane" :cwd root
                                     :dir (expand-file-name "child" root) :options '(:parent "lead")))
          (caller "lead") (state "active")
          (invocation "76c58ced7ce741669e018765c54ff31a")
          (loaded "loaded") (result "") (main-code "0") (main-status "0")
          (collect "inactive-or-failed")
          (real-call-process (symbol-function 'call-process))
          (issues nil)
          (told nil))
     (setenv "XDG_RUNTIME_DIR" root)
     (make-directory (expand-file-name "unit-exit" root))
     (make-directory (romacs-agent-dir child))
     (dolist (s (list lead child)) (puthash (romacs-agent-id s) s romacs-agent--sessions))
     (romacs-agent--index child)
     (cl-letf (((symbol-function 'romacs-agent-tools--caller) (lambda () caller))
               ((symbol-function 'call-process)
                (lambda (program &rest args)
                  (if (equal program "systemctl")
                      (ert-fail "Watch ran systemctl synchronously")
                    (apply real-call-process program args))))
               ((symbol-function 'romacs-agent-watch--output)
                (lambda (program args then)
                  (should (equal program "systemctl"))
                  (should (member romacs-agent-watch--show-properties args))
                  (funcall then (mapconcat (lambda (unit)
                                             (format (concat "Id=%s\nLoadState=%s\nActiveState=%s\nInvocationID=%s\n"
                                                             "Result=%s\nExecMainCode=%s\nExecMainStatus=%s\n"
                                                             "CollectMode=%s\n")
                                                     unit loaded state (or invocation "") result main-code
                                                     main-status collect))
                                           (cdr (member "--" args)) "\n")
                           0)
                  nil))
               ((symbol-function 'romacs-agent-issues-record) (lambda (kind &rest _) (push kind issues)))
               ((symbol-function 'romacs-agent-tools--tell) (lambda (task text &rest _) (push (cons task text) told) 'queued))
               ((symbol-function 'run-at-time) (lambda (&rest _) (timer-create))))
       (unwind-protect (progn ,@body) (delete-directory root t)))))

(defun romacs-agent-watch-tests--watch (&rest pairs)
  (let ((reply (romacs-agent-watch--watch (apply #'romacs-mcp--object pairs))))
    (if (eq (car-safe reply) 'romacs-mcp--deferred)
        (car (funcall (nth 1 reply)))
      reply)))

(ert-deftest romacs-agent-watch-registration-rechecks-the-task-after-systemd ()
  (romacs-agent-watch-tests--with
    (let (complete)
      (cl-letf (((symbol-function 'romacs-agent-watch--output)
                 (lambda (_program _args then) (setq complete then))))
        (let ((reply (romacs-agent-watch--watch (romacs-mcp--object "taskId" "child" "unit" "check"))))
          (should (eq (car-safe reply) 'romacs-mcp--deferred))
          (should-not (funcall (nth 1 reply)))
          (should-not (file-exists-p (romacs-agent-watch--file child)))
          (setf (romacs-agent-cancelled child) t)
          (funcall complete "Id=check.service\nActiveState=active\n" 0)
          (should-error (funcall (nth 1 reply)) :type 'user-error)
          (should-not (file-exists-p (romacs-agent-watch--file child))))))))

(ert-deftest romacs-agent-watch-a-stop-while-checking-installs-nothing ()
  ;; A stop asked while the watch's unit is still being checked: the
  ;; check's answer installs no watch the caller just removed.
  (romacs-agent-watch-tests--with
    (let (complete)
      (cl-letf (((symbol-function 'romacs-agent-watch--output)
                 (lambda (_program _args then) (setq complete then))))
        (let ((reply (romacs-agent-watch--watch (romacs-mcp--object "taskId" "child" "unit" "check"))))
          (romacs-agent-watch--watch (romacs-mcp--object "taskId" "child" "unit" "check" "stop" t))
          (funcall complete "Id=check.service\nActiveState=active\n" 0)
          (should-error (funcall (nth 1 reply)) :type 'user-error)
          (should-not (gethash "child" romacs-agent-watch--watches)))))))

(ert-deftest romacs-agent-watch-teardown-releases-an-exclusive-unit-check ()
  (romacs-agent-watch-tests--with
    (let* ((romacs-agent-watch--checking (make-hash-table :test #'equal))
           (romacs-mcp--deferred nil) (romacs-mcp--deferred-index (make-hash-table :test #'equal))
           (romacs-mcp--deferred-alarm nil) (romacs-mcp--deferred-timer nil)
           (romacs-mcp--listener nil) (romacs-mcp--peers nil) (romacs-mcp--socket nil)
           (romacs-mcp--queue nil) (romacs-mcp--queued (make-hash-table :test #'equal))
           (romacs-mcp--active nil) (romacs-mcp--timer nil) (romacs-mcp--generation 1)
           ;; Each drain admits, however long the one before took.
           (romacs-mcp--credit nil) (romacs-mcp--refilled nil) (romacs-mcp-drain-budget 60)
           (args (romacs-mcp--object "taskId" "child" "unit" "check"))
           (romacs-mcp-tools nil)
           (romacs-mcp-call-function #'romacs-agent-tools--call)
           (peer (make-pipe-process :name "watch-test-peer" :noquery t)))
      (process-put peer 'romacs-agent-session "lead")
      (romacs-mcp-register-tool
       "test_watch" "Check a unit for a task."
       (romacs-mcp--schema '(("taskId" . "string") ("unit" . "string")) nil)
       #'romacs-agent-watch--watch)
      (unwind-protect
          (cl-letf (((symbol-function 'romacs-agent-watch--output) #'ignore)
                    ((symbol-function 'romacs-agent-tools--note) #'ignore)
                    ((symbol-function 'romacs-mcp--send) #'ignore)
                    ((symbol-function 'romacs-mcp--live-p) (lambda (&rest _) t))
                    ((symbol-function 'romacs-mcp--dispatch)
                     (lambda (&rest _)
                       (romacs-mcp--call (romacs-mcp--object "name" "test_watch" "arguments" args) nil))))
            (dolist (teardown (list (lambda () (romacs-mcp--withdraw peer 2 1)) #'romacs-mcp-stop))
              (romacs-mcp--enqueue peer (romacs-mcp--object "id" 1))
              (romacs-mcp--drain)
              (should (gethash (cons peer 1) romacs-mcp--deferred-index))
              (should-error (romacs-agent-watch--watch args) :type 'user-error)
              (funcall teardown)
              (should (zerop (hash-table-count romacs-agent-watch--checking)))))
        (delete-process peer)))))

(ert-deftest romacs-agent-watch-answers-no-result ()
  ;; What it watches, never the task's last result.
  (romacs-agent-watch-tests--with
    (setf (romacs-agent-reply child) (make-string 50000 ?r))
    (let ((answer (romacs-agent-watch-tests--watch "taskId" "child" "unit" "check")))
      (should-not (gethash "result" answer))
      (should (< (length (json-serialize answer)) 2000)))))

(ert-deftest romacs-agent-watch-tells-the-task-not-the-lead ()
  (romacs-agent-watch-tests--with
    (with-temp-file (expand-file-name "check.log" root)
      (dotimes (i 30) (insert (format "line %d\n" i))))
    (let ((answer (romacs-agent-watch-tests--watch "taskId" "child" "unit" "check" "output" "check.log")))
      (should (equal (gethash "unit" answer) "check.service"))
      (should (string-match-p "End your turn" (gethash "next" answer))))
    ;; The same unit again is one watch.
    (romacs-agent-watch-tests--watch "taskId" "child" "unit" "check.service")
    (should (= (length (gethash "child" romacs-agent-watch--watches)) 1))
    (should romacs-agent-watch--timer)
    ;; Still running: nothing is said.
    (romacs-agent-watch--tick)
    (should-not told)
    (with-temp-file (expand-file-name "unit-exit/check.service" root)
      (insert (format "success exited 0 %s\n" invocation)))
    (setq state "inactive")
    (romacs-agent-watch--tick)
    (should (= (length told) 1))
    (should (eq (car (car told)) child))
    (let ((text (cdr (car told))))
      (should (string-match-p "Unit check.service ended: exited, status=0 (success)" text))
      (should (string-match-p "line 29\\'" text))
      (should (string-match-p "line 10\n" text))
      (should-not (string-match-p "line 9\n" text)))
    ;; Told once; nothing watched, no timer, no saved watch.
    (romacs-agent-watch--tick)
    (should (= (length told) 1))
    (should-not (gethash "child" romacs-agent-watch--watches))
    (should-not romacs-agent-watch--timer)
    (should-not (file-exists-p (romacs-agent-watch--file child)))))

(ert-deftest romacs-agent-watch-reports-without-an-exit-record ()
  (romacs-agent-watch-tests--with
    (with-temp-file (expand-file-name "check.log" root)
      (insert "check output\n"))
    (romacs-agent-watch-tests--watch "taskId" "child" "unit" "check" "output" "check.log")
    (setq state "inactive")
    (romacs-agent-watch--tick)
    (should (= (length told) 1))
    (should (string-match-p "Unit check.service ended: no exit record" (cdar told)))
    (should (string-suffix-p "check output" (cdar told)))
    (should-not issues)))

(ert-deftest romacs-agent-watch-reads-systemd-without-an-exit-record ()
  ;; romacs#354: a unit started without the exit hook (a user's
  ;; systemd-run) ends with systemd's own record of its invocation while
  ;; it stays loaded, as a failed one does.  Unloaded, systemd's fields
  ;; are its defaults, so only its CollectMode says it did not fail.
  ;; Each case is what `systemctl show' printed for such a unit.
  (pcase-dolist (`(,mode ,end ,text)
                 '(("inactive" ("loaded" "failed" t "exit-code" "1" "3") "exited, status=3 (exit-code)")
                   ("inactive" ("loaded" "failed" t "signal" "2" "9") "killed, signal=9")
                   ;; An ExecStartPre that failed: no main process ran.
                   ("inactive" ("loaded" "failed" t "exit-code" "0" "0")
                    "exit-code (systemd's result; no main process exited)")
                   ;; Exited 0, or stopped: systemd shows both alike.
                   ("inactive" ("not-found" "inactive" nil "success" "0" "0")
                    "succeeded or was stopped (no exit record: systemd unloaded the unit")
                   ;; --collect unloads a failed unit too.
                   ("inactive-or-failed" ("not-found" "inactive" nil "success" "0" "0") "no exit record")
                   ;; Another run of the unit, not the one watched.
                   ("inactive" ("loaded" "failed" other "exit-code" "1" "3") "no exit record")))
    (romacs-agent-watch-tests--with
      (setq collect mode)
      (romacs-agent-watch-tests--watch "taskId" "child" "unit" "check")
      (should (equal (plist-get (car (gethash "child" romacs-agent-watch--watches)) :collect) mode))
      (pcase-setq `(,loaded ,state ,ours ,result ,main-code ,main-status) end)
      (setq invocation (pcase ours ('t invocation) ('other (make-string 32 ?b)) (_ nil)))
      (romacs-agent-watch--tick)
      (should (= (length told) 1))
      (should (string-prefix-p (concat "Unit check.service ended: " text) (cdar told))))))

(ert-deftest romacs-agent-watch-retries-a-failed-tell ()
  (romacs-agent-watch-tests--with
    (romacs-agent-watch-tests--watch "taskId" "child" "unit" "check")
    (setq state "inactive")
    (let ((attempts 0))
      (cl-letf (((symbol-function 'romacs-agent-tools--tell)
                 (lambda (&rest _) (cl-incf attempts) (error "harness gone"))))
        (romacs-agent-watch--tick))
      (should (= attempts 1)))
    (should (gethash "child" romacs-agent-watch--watches))
    (should (file-exists-p (romacs-agent-watch--file child)))
    (should-not told)
    (let ((tell (symbol-function 'romacs-agent-tools--tell))
          (reentered nil))
      (cl-letf (((symbol-function 'romacs-agent-tools--tell)
                 (lambda (task text)
                   (unless reentered
                     (setq reentered t)
                     (romacs-agent-watch--tick))
                   (funcall tell task text))))
        (romacs-agent-watch--tick)))
    (romacs-agent-watch--tick)
    (should (= (length told) 1))
    (should-not (gethash "child" romacs-agent-watch--watches))))

(ert-deftest romacs-agent-watch-refusals ()
  (romacs-agent-watch-tests--with
    ;; Only the task itself or its parent.
    (setq caller "someone")
    (should-error (romacs-agent-watch-tests--watch "taskId" "child" "unit" "check") :type 'user-error)
    ;; The task itself, by default.
    (setq caller "child")
    (should (equal (gethash "taskId" (romacs-agent-watch-tests--watch "unit" "check")) "child"))
    ;; A unit not running cannot be watched.
    (setq state "inactive")
    (should-error (romacs-agent-watch-tests--watch "unit" "other") :type 'user-error)
    ;; A cancelled task's watches go with it.
    (setf (romacs-agent-cancelled child) t)
    (romacs-agent-watch--tick)
    (should-not told)
    (should-not (gethash "child" romacs-agent-watch--watches))))

(ert-deftest romacs-agent-watch-survives-a-restart ()
  (romacs-agent-watch-tests--with
    (romacs-agent-watch-tests--watch "taskId" "child" "unit" "check" "output" "check.log")
    (clrhash romacs-agent-watch--watches)
    (setq romacs-agent-watch--timer nil)
    (romacs-agent-watch--restore)
    (should (equal (plist-get (car (gethash "child" romacs-agent-watch--watches)) :unit) "check.service"))
    (should (equal (plist-get (car (gethash "child" romacs-agent-watch--watches)) :output)
                   (expand-file-name "check.log" root)))
    (should (equal (plist-get (car (gethash "child" romacs-agent-watch--watches)) :invocation)
                   invocation))
    (should (equal (plist-get (car (gethash "child" romacs-agent-watch--watches)) :collect) collect))
    (should romacs-agent-watch--timer)))

(ert-deftest romacs-agent-watch-restores-a-watch-without-an-invocation ()
  (romacs-agent-watch-tests--with
    (romacs-agent--write-json (romacs-agent-watch--file child)
                              (vector (romacs-mcp--object "unit" "check.service" "since" 100)))
    (romacs-agent-watch--restore)
    (with-temp-file (expand-file-name "unit-exit/check.service" root)
      (insert (format "success exited 0 %s\n" invocation)))
    (setq state "inactive")
    (romacs-agent-watch--tick)
    (should (string-match-p "Unit check.service ended: no exit record" (cdar told)))))

(ert-deftest romacs-agent-watch-distinguishes-reused-unit-names ()
  (romacs-agent-watch-tests--with
    (romacs-agent-watch-tests--watch "taskId" "child" "unit" "check")
    (setq invocation (make-string 32 ?a))
    (romacs-agent-watch-tests--watch "taskId" "child" "unit" "check")
    (should (= (length (gethash "child" romacs-agent-watch--watches)) 2))
    (with-temp-file (expand-file-name "unit-exit/check.service" root)
      (insert (format "exit-code exited 7 %s\n" invocation)))
    (romacs-agent-watch--tick)
    (should (= (length told) 1))
    (should (string-match-p "Unit check.service ended: no exit record" (cdar told)))
    (should (equal (plist-get (car (gethash "child" romacs-agent-watch--watches)) :invocation)
                   invocation))
    (setq state "inactive")
    (romacs-agent-watch--tick)
    (should (= (length told) 2))
    (should (string-match-p "exited, status=7 (exit-code)" (cdar told)))))

(ert-deftest romacs-agent-watch-a-file-section ()
  (romacs-agent-watch-tests--with
    (let ((index (expand-file-name "INDEX.md" root)))
      (cl-flet ((index (&rest decide)
                  (with-temp-file index
                    (insert "# Requests\n\n## For the train\n- 111 a  fix  1.0 h\n\n## For the lead to decide\n")
                    (dolist (line decide) (insert line "\n"))
                    (insert "\n## Merged\n- 999 z\n"))))
        (index "- 222 b  conflict  2.0 h")
        (setq caller "lead")
        (let ((answer (romacs-agent-watch-tests--watch "taskId" "lead" "file" index "section" "For the lead to decide")))
          (should (string-match-p "§ For the lead to decide" (aref (gethash "watching" answer) 0))))
        ;; What is there when it starts is known; ages rewritten are not new.
        (index "- 222 b  conflict  2.3 h")
        (romacs-agent-watch--tick)
        (should-not told)
        ;; A request held: the lead is told, that line alone.
        (index "- 222 b  conflict  2.4 h" "- 333 c  decide: waive  0.1 h")
        (romacs-agent-watch--tick)
        (should (= (length told) 1))
        (should (eq (car (car told)) lead))
        (should (string-match-p "New under \"For the lead to decide\" in .*INDEX.md" (cdr (car told))))
        (should (string-match-p "333 c" (cdr (car told))))
        (should-not (string-match-p "222 b\\|111 a\\|999 z" (cdr (car told))))
        (romacs-agent-watch--tick)
        (should (= (length told) 1))
        ;; Kept across a restart, what it has seen with it.
        (clrhash romacs-agent-watch--watches)
        (romacs-agent-watch--restore)
        (romacs-agent-watch--tick)
        (should (= (length told) 1))
        ;; Gone and back is new.
        (index "- 222 b  conflict  2.5 h")
        (romacs-agent-watch--tick)
        (index "- 222 b  conflict  2.6 h" "- 333 c  decide again")
        (romacs-agent-watch--tick)
        (should (= (length told) 2))
        ;; A tell that fails is tried again: what was not told is not seen.
        (index "- 222 b  conflict  2.7 h" "- 333 c  decide again" "- 555 e  held")
        (cl-letf (((symbol-function 'romacs-agent-tools--tell) (lambda (&rest _) (error "harness gone"))))
          (romacs-agent-watch--tick))
        (should (= (length told) 2))
        (romacs-agent-watch--tick)
        (should (= (length told) 3))
        (should (string-match-p "555 e" (cdr (car told))))
        ;; Stopped, its file gone: nothing more.
        (delete-file index)
        (romacs-agent-watch-tests--watch "taskId" "lead" "file" index "section" "For the lead to decide" "stop" t)
        (should-not (gethash "lead" romacs-agent-watch--watches))
        (index "- 444 d  new")
        (romacs-agent-watch--tick)
        (should (= (length told) 3))))))

(ert-deftest romacs-agent-watch-reads-a-changed-file-once-for-all-watches ()
  (romacs-agent-watch-tests--with
    (let ((index (expand-file-name "INDEX.md" root))
          (read-file (symbol-function 'insert-file-contents))
          (reads 0))
      (with-temp-file index (insert "# Ready\n- a known\n# Held\n- b known\n"))
      (romacs-agent-watch-tests--watch "taskId" "lead" "file" index "section" "Ready")
      (romacs-agent-watch-tests--watch "taskId" "child" "file" index "section" "Held")
      (cl-letf (((symbol-function 'insert-file-contents)
                 (lambda (file &rest args)
                   (when (equal file index) (cl-incf reads))
                   (apply read-file file args))))
        (romacs-agent-watch--tick)
        (should (= reads 0))
        (with-temp-file index
          (insert "# Ready\n- a rewritten\n- c ready\n# Held\n- b rewritten\n- d held\n"))
        (romacs-agent-watch--tick)
        (should (= reads 1))
        (should (equal (length told) 2))
        (should (string-suffix-p "- c ready" (alist-get lead told)))
        (should (string-suffix-p "- d held" (alist-get child told)))
        (romacs-agent-watch--tick)
        (should (= reads 1))
        (should (equal (length told) 2))))))

(ert-deftest romacs-agent-watch-a-dev-check-for-the-task-calling ()
  (romacs-agent-watch-tests--with
    (should (eq romacs-mcp-dev-watch-function #'romacs-agent-watch--dev-check))
    (let ((launched invocation))
      (setq caller "child" state "inactive" invocation nil)
      (with-temp-file (expand-file-name "unit-exit/romacs-dev-check-x.service" root)
        (insert (format "success exited 0 %s\n" launched)))
      (cl-letf (((symbol-function 'romacs-agent-watch--output)
                 (lambda (&rest _) (ert-fail "Dev check looked up the unit after launch"))))
        (should (funcall romacs-mcp-dev-watch-function "romacs-dev-check-x" nil launched)))
      (should (equal (gethash "child" romacs-agent-watch--watches)
                     `((:unit "romacs-dev-check-x.service" :output nil :invocation ,launched))))
      (should (file-exists-p (romacs-agent-watch--file child)))
      (romacs-agent-watch--tick)
      (should (string-match-p "exited, status=0 (success)" (cdar told))))
    (setq caller nil)
    (should-not (funcall romacs-mcp-dev-watch-function "romacs-dev-check-y" "/r/y.txt" nil))))

(ert-deftest romacs-agent-watch-matches-exit-records-by-invocation ()
  (romacs-agent-watch-tests--with
    (let* ((record (expand-file-name "unit-exit/check.service" root))
           (id "76c58ced7ce741669e018765c54ff31a")
           (line (format "exit-code exited 7 %s\n" id)))
      (should-not (romacs-agent-watch--exit-record "check.service" id))
      (with-temp-file record (insert line))
      (set-file-times record 1)
      (should (equal (romacs-agent-watch--exit-record "check.service" id)
                     (list "exit-code" "exited" "7" id)))
      (should-not (romacs-agent-watch--exit-record "check.service" (make-string 32 ?a)))
      (should-not (romacs-agent-watch--exit-record "check.service" nil))
      (set-file-modes record 0)
      (should-not (romacs-agent-watch--exit-record "check.service" id))
      (set-file-modes record #o600)
      (dolist (bad (list "success exited 0\n"
                         (format "bad unknown bogus %s\n" id)
                         (format "SUCCESS exited 0 %s\n" id)
                         (format "bad1 exited 7 %s\n" id)
                         (format "bogus exited TERM %s\n" id)
                         (format "exit-code exited -7 %s\n" id)
                         (format "success killed term %s\n" id)
                         (format "core-dump dumped SIG-SEGV %s\n" id)
                         "success exited 0 invalid-id\n"
                         (concat line line)))
        (with-temp-file record (insert bad))
        (should-not (romacs-agent-watch--exit-record "check.service" id))))))

;;; Interval watches

(defun romacs-agent-watch-tests--intervals (id)
  (cl-remove-if-not (lambda (w) (plist-get w :interval)) (gethash id romacs-agent-watch--watches)))

(defun romacs-agent-watch-tests--due (id)
  "Tick task ID's interval watches as if its first were due now."
  (let ((now (+ (plist-get (car (romacs-agent-watch-tests--intervals id)) :next-at) 1)))
    (romacs-agent-watch--check-intervals (romacs-agent-watch--all) now)
    now))

(ert-deftest romacs-agent-watch-interval-registers-persists-replaces-stops ()
  (romacs-agent-watch-tests--with
    (let ((answer (romacs-agent-watch-tests--watch "taskId" "child" "interval" "oversight"
                                                   "everySeconds" 600 "prompt" "Check the lane.")))
      (should (equal (gethash "watching" answer) ["interval:oversight"]))
      (should (equal (gethash "interval" answer) "oversight")))
    (should romacs-agent-watch--timer)
    (let ((w (car (romacs-agent-watch-tests--intervals "child"))))
      (should (equal (plist-get w :every) 600))
      (should (equal (plist-get w :ticks) 0))
      (should (> (plist-get w :next-at) (+ (float-time) 590))))
    (let ((kept (aref (romacs-agent--read-json (romacs-agent-watch--file child)) 0)))
      (should (equal (gethash "interval" kept) "oversight"))
      (should (equal (gethash "every" kept) 600))
      (should-not (romacs-agent--value (gethash "maxTicks" kept))))
    ;; Another name is another watch; the same name again replaces it.
    (romacs-agent-watch-tests--watch "taskId" "child" "interval" "drift" "everySeconds" 60 "prompt" "x")
    (romacs-agent-watch-tests--watch "taskId" "child" "interval" "oversight"
                                     "everySeconds" 900 "prompt" "Check again." "maxTicks" 3)
    (should (equal (mapcar #'romacs-agent-watch--named (gethash "child" romacs-agent-watch--watches))
                   '("interval:drift" "interval:oversight")))
    (should (equal (plist-get (cadr (romacs-agent-watch-tests--intervals "child")) :max-ticks) 3))
    ;; Kept across a restart.
    (clrhash romacs-agent-watch--watches)
    (romacs-agent-watch--restore)
    (should (equal (mapcar (lambda (w) (plist-get w :prompt)) (romacs-agent-watch-tests--intervals "child"))
                   '("x" "Check again.")))
    ;; Stopped by name, idempotently.
    (romacs-agent-watch-tests--watch "taskId" "child" "interval" "drift" "stop" t)
    (let ((answer (romacs-agent-watch-tests--watch "taskId" "child" "interval" "drift" "stop" t)))
      (should (equal (gethash "watching" answer) ["interval:oversight"])))
    (romacs-agent-watch-tests--watch "taskId" "child" "interval" "oversight" "stop" t)
    (should-not (gethash "child" romacs-agent-watch--watches))
    (should-not (file-exists-p (romacs-agent-watch--file child)))
    (should-not romacs-agent-watch--timer)))

(ert-deftest romacs-agent-watch-interval-refusals ()
  (romacs-agent-watch-tests--with
    (dolist (bad '(("everySeconds" 59 "prompt" "x") ("prompt" "x") ("everySeconds" 60.5 "prompt" "x")
                   ("everySeconds" 60) ("everySeconds" 60 "prompt" "  ")
                   ("everySeconds" 60 "prompt" "x" "maxTicks" 0) ("everySeconds" 60 "prompt" "x" "unit" "check")))
      (should-error (apply #'romacs-agent-watch-tests--watch "taskId" "child" "interval" "o" bad)
                    :type 'user-error))
    (should-not (gethash "child" romacs-agent-watch--watches))
    ;; Only the task's own parent may tick it.
    (setq caller "stranger")
    (should-error (romacs-agent-watch-tests--watch "taskId" "child" "interval" "o" "everySeconds" 60 "prompt" "x")
                  :type 'user-error)))

(ert-deftest romacs-agent-watch-interval-ticks-the-task-not-the-lead ()
  (romacs-agent-watch-tests--with
    (romacs-agent-watch-tests--watch "taskId" "child" "interval" "oversight"
                                     "everySeconds" 600 "prompt" "Check the lane." "maxTicks" 2)
    ;; Not due yet: nothing.
    (romacs-agent-watch--check-intervals (romacs-agent-watch--all) (float-time))
    (should-not told)
    (let ((now (romacs-agent-watch-tests--due "child")))
      (should (equal (mapcar #'car told) (list child)))
      (should (string-match-p "\\`\\[watch: oversight #1/2\\]" (cdar told)))
      (should (string-match-p "Check the lane\\.\\'" (cdar told)))
      (let ((w (car (romacs-agent-watch-tests--intervals "child"))))
        (should (equal (plist-get w :ticks) 1))
        (should (equal (plist-get w :next-at) (+ now 600))))
      (should (equal (gethash "ticks" (aref (romacs-agent--read-json (romacs-agent-watch--file child)) 0)) 1)))
    ;; The lead hears of it only by the child's end and its wake rule:
    ;; a green checkpoint is quiet.
    (should (romacs-agent-tools--quiet-p "[quiet] all on track"))
    (should-not (romacs-agent-tools--quiet-p "Lane stalled: no commit in 2 h."))
    ;; The last tick is told and retires the watch.
    (romacs-agent-watch-tests--due "child")
    (should (equal (mapcar #'car told) (list child child)))
    (should (string-match-p "#2/2" (cdar told)))
    (should-not (gethash "child" romacs-agent-watch--watches))
    ;; The one watch timer's tick is what ticks it.
    (romacs-agent-watch-tests--watch "taskId" "child" "interval" "o" "everySeconds" 600 "prompt" "p")
    (let ((w (car (romacs-agent-watch-tests--intervals "child"))))
      (romacs-agent-watch--replace child w (plist-put (copy-sequence w) :next-at 1.0)))
    (romacs-agent-watch--tick)
    (should (string-match-p "\\`\\[watch: o #1\\]" (cdar told)))
    (romacs-agent-watch-tests--watch "taskId" "child" "interval" "o" "stop" t)
    (should-not (gethash "child" romacs-agent-watch--watches))
    (should-not (file-exists-p (romacs-agent-watch--file child)))))

(ert-deftest romacs-agent-watch-interval-waits-for-a-busy-task ()
  (romacs-agent-watch-tests--with
    (romacs-agent-watch-tests--watch "taskId" "child" "interval" "o" "everySeconds" 600 "prompt" "p")
    (dolist (busy (list (lambda () (setf (romacs-agent-state child) 'running))
                        (lambda () (setf (romacs-agent-state child) 'waiting-approval))
                        (lambda () (setf (romacs-agent-limited child) (list :resets (+ (float-time) 9999))))))
      (funcall busy)
      (let ((now (romacs-agent-watch-tests--due "child")))
        (should-not told)
        (let ((w (car (romacs-agent-watch-tests--intervals "child"))))
          (should (equal (plist-get w :ticks) 0))
          (should (equal (plist-get w :next-at) (+ now 600)))))
      (setf (romacs-agent-state child) 'idle (romacs-agent-limited child) nil))
    ;; A limit since reset no longer holds it.
    (setf (romacs-agent-limited child) (list :resets 1))
    (romacs-agent-watch-tests--due "child")
    (should (= (length told) 1))))

(ert-deftest romacs-agent-watch-interval-ends-with-its-task-or-parent ()
  (romacs-agent-watch-tests--with
    (romacs-agent-watch-tests--watch "taskId" "child" "interval" "o" "everySeconds" 600 "prompt" "p")
    (setf (romacs-agent-cancelled child) t)
    (romacs-agent-watch-tests--due "child")
    (should-not told)
    (should-not (gethash "child" romacs-agent-watch--watches))
    (setf (romacs-agent-cancelled child) nil)
    ;; Its parent stopped: the interval goes, a unit it waits on stays.
    (romacs-agent-watch-tests--watch "taskId" "child" "interval" "o" "everySeconds" 600 "prompt" "p")
    (romacs-agent-watch-tests--watch "taskId" "child" "unit" "check")
    (romacs-agent--set-stopped lead t)
    (romacs-agent-watch-tests--due "child")
    (should-not told)
    (should (equal (mapcar #'romacs-agent-watch--named (gethash "child" romacs-agent-watch--watches))
                   '("check.service")))))

(ert-deftest romacs-agent-watch-interval-restore-drops-malformed-records ()
  (romacs-agent-watch-tests--with
    (let ((good (format "{\"interval\":\"ok\",\"every\":600,\"prompt\":\"p\",\"nextAt\":%s,\"ticks\":0,\"maxTicks\":null}"
                        (+ (float-time) 600)))
          (unit "{\"unit\":\"check.service\",\"output\":null,\"invocation\":null}"))
      (with-temp-file (romacs-agent-watch--file child)
        (insert "[" (string-join
                     (list "{\"interval\":\"no-next\",\"every\":600,\"prompt\":\"p\",\"ticks\":0}"
                           "{\"interval\":\"fast\",\"every\":5,\"prompt\":\"p\",\"nextAt\":1.0,\"ticks\":0}"
                           "{\"interval\":\"\",\"every\":600,\"prompt\":\"p\",\"nextAt\":1.0,\"ticks\":0}"
                           "{\"interval\":\"t\",\"every\":600,\"prompt\":\" \",\"nextAt\":1.0,\"ticks\":-1}"
                           "{\"interval\":\"m\",\"every\":600,\"prompt\":\"p\",\"nextAt\":1.0,\"ticks\":0,\"maxTicks\":0}"
                           "7" unit good)
                     ",")
                "]"))
      ;; The next session restored too: child's directory sorts first.
      (with-temp-file (romacs-agent-watch--file lead) (insert "[" good "]")))
    (romacs-agent-watch--restore)
    (should (equal (mapcar #'romacs-agent-watch--named (gethash "child" romacs-agent-watch--watches))
                   '("check.service" "interval:ok")))
    (should (equal (mapcar #'romacs-agent-watch--named (gethash "lead" romacs-agent-watch--watches))
                   '("interval:ok")))
    (should romacs-agent-watch--timer)))

(ert-deftest romacs-agent-watch-interval-restore-does-not-stampede ()
  (romacs-agent-watch-tests--with
    (romacs-agent-watch-tests--watch "taskId" "child" "interval" "o" "everySeconds" 3600 "prompt" "p")
    (romacs-agent-watch-tests--watch "taskId" "child" "interval" "later" "everySeconds" 3600 "prompt" "p")
    (let* ((late (car (romacs-agent-watch-tests--intervals "child")))
           (future (+ (float-time) 1800)))
      (romacs-agent-watch--replace child late (plist-put (copy-sequence late) :next-at 100.0))
      (let ((other (cadr (romacs-agent-watch-tests--intervals "child"))))
        (romacs-agent-watch--replace child other (plist-put (copy-sequence other) :next-at future)))
      (clrhash romacs-agent-watch--watches)
      (let ((before (float-time)))
        (romacs-agent-watch--restore)
        (let ((restored (romacs-agent-watch-tests--intervals "child")))
          (should (<= (+ before 60) (plist-get (car restored) :next-at) (+ (float-time) 60)))
          (should (equal (plist-get (cadr restored) :next-at) future)))))))

(defun romacs-agent-watch-tests--schedule (action &rest pairs)
  (romacs-agent-watch--schedule-tool (apply #'romacs-mcp--object "action" action pairs)))

(ert-deftest romacs-agent-schedule-ownership-retry-and-cancel ()
  (romacs-agent-watch-tests--with
    (let* ((args '("taskId" "child" "everySeconds" 1800 "prompt" "review"))
           (first (apply #'romacs-agent-watch-tests--schedule "create" args))
           (timer romacs-agent-watch--timer))
      (should (timerp timer))
      (should (equal (gethash "nextAt" first)
                     (gethash "nextAt" (apply #'romacs-agent-watch-tests--schedule "create" args))))
      (should (eq timer romacs-agent-watch--timer))
      (should-not (file-exists-p (romacs-agent-watch--file child)))
      (should-error (romacs-agent-watch-tests--schedule "create" "taskId" "child"
                                                       "everySeconds" 60 "prompt" "changed"))
      (should (= 1 (length (gethash "schedules" (romacs-agent-watch-tests--schedule "list")))))
      (setq caller nil)
      (should-error (romacs-agent-watch-tests--schedule "list"))
      (setq caller "other")
      (should (equal [] (gethash "schedules" (romacs-agent-watch-tests--schedule "list"))))
      (dolist (action '("status" "cancel" "runNow"))
        (should-error (romacs-agent-watch-tests--schedule action "taskId" "child")))
      (setq caller "child")
      (should (eq t (gethash "scheduled" (romacs-agent-watch-tests--schedule "status"))))
      (dotimes (_ 2)
        (should (eq :false (gethash "scheduled" (romacs-agent-watch-tests--schedule "cancel")))))
      (should-not romacs-agent-watch--timer))))

(ert-deftest romacs-agent-schedule-skips-busy-and-does-not-catch-up ()
  (romacs-agent-watch-tests--with
    (setq caller "child")
    (let* ((created (romacs-agent-watch-tests--schedule "create" "everySeconds" 1800 "prompt" "(error \"data\")"))
           (late (+ 9000 (gethash "nextAt" created)))
           (worker (romacs-agent--make :id "worker" :state 'running :options '(:parent "child"))))
      (cl-letf (((symbol-function 'romacs-agent--open-p) (lambda (&rest _) t))
                ((symbol-function 'romacs-agent--open) #'ignore)
                ((symbol-function 'romacs-agent--write)
                 (lambda (task item &rest _) (push (cons task (romacs-agent-item-text item)) told))))
        (romacs-agent-watch--run-due late)
        (romacs-agent-watch--run-due late)
        (should (equal told (list (cons child "[Scheduled prompt]\n(error \"data\")"))))
        (should (= (+ late 1800) (gethash "nextAt" (romacs-agent-watch-tests--schedule "status"))))
        (setf (romacs-agent-state child) 'running)
        (romacs-agent-watch-tests--schedule "runNow")
        (setf (romacs-agent-state child) 'idle)
        (puthash "pending" t (romacs-agent-approvals child))
        (romacs-agent-watch-tests--schedule "runNow")
        (clrhash (romacs-agent-approvals child))
        (setf (romacs-agent-queue child) (list (romacs-agent-item "waiting")))
        (romacs-agent-watch-tests--schedule "runNow")
        (setf (romacs-agent-queue child) nil)
        (puthash "worker" worker romacs-agent--sessions)
        (romacs-agent--index worker)
        (romacs-agent-watch-tests--schedule "runNow")
        (setf (romacs-agent-state worker) 'idle
              (romacs-agent-children-rows child) '((:key watching)))
        (romacs-agent-watch-tests--schedule "runNow")
        (setf (romacs-agent-children-rows child) nil)
        (cl-letf (((symbol-function 'romacs-agent--dispatch) #'ignore))
          (should (equal "skipped" (gethash "last" (romacs-agent-watch-tests--schedule "runNow")))))
        (should-not (romacs-agent-queue child))
        (should (= 1 (length told)))
        (should (= 2 (gethash "sent" (romacs-agent-watch-tests--schedule "runNow"))))
        (setf (romacs-agent-cancelled lead) t)
        (romacs-agent-watch--tick)
        (should-not romacs-agent-watch--timer)))))

(ert-deftest romacs-agent-schedule-refuses-sleeping-child ()
  (romacs-agent-watch-tests--with
    (romacs-agent--set-stopped child 'reaped)
    (should-error (romacs-agent-watch-tests--schedule "create" "taskId" "child"
                                                     "everySeconds" 1800 "prompt" "x")
                  :type 'user-error)
    (should-not romacs-agent-watch--timer)))

(ert-deftest romacs-agent-schedule-self-stops-with-session ()
  (romacs-agent-watch-tests--with
    (should-error (romacs-agent-watch-tests--schedule "create" "everySeconds" 0 "prompt" "x"))
    (romacs-agent-watch-tests--schedule "create" "everySeconds" 60 "prompt" "x")
    (should (romacs-agent-watch-active-p lead))
    (should (= 1 (length (gethash "schedules" (romacs-agent-watch-tests--schedule "list")))))
    (romacs-agent-watch-stop lead)
    (should-not (romacs-agent-watch-active-p lead))
    (should-not romacs-agent-watch--timer)))

(provide 'romacs-agent-watch-tests)
;;; romacs-agent-watch-tests.el ends here
