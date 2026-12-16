;;; romacs-agent-cooperative-tests.el --- Cooperative renewal boundaries -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'romacs-mcp)
(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent))

(defun romacs-agent-cooperative-test--session ()
  (romacs-agent--create :id (romacs-agent--uuid) :harness 'codex :provider "codex"
                        :harness-session "source" :state 'running :caught-up t
                        :driver-state (list :run 3 :turn "turn" :window 258400 :experimental t
                                        :thread "source" :ready t)))

(defun romacs-agent-cooperative-test--checkpoint (marker)
  (romacs-mcp--object "type" "checkpoint" "source" "source" "turn" "turn" "run" 3
                      "marker" marker "continue" "go on"))

(defun romacs-agent-cooperative-test--records (marker)
  (let* ((rpc "renew:checkpoint:turn/steer:1")
         (params (romacs-mcp--object "threadId" "source" "expectedTurnId" "turn"
                                    "input" (vector (romacs-agent--codex-text marker)))))
    (list (romacs-mcp--object "note" (romacs-agent-cooperative-test--checkpoint marker))
          (romacs-mcp--object "in" (romacs-mcp--object "id" rpc "method" "turn/steer" "params" params))
          (romacs-mcp--object "out" (romacs-mcp--object "id" rpc "result" (romacs-mcp--object "turnId" "turn")))
          (romacs-mcp--object "out" (romacs-mcp--object
                                     "method" "turn/completed"
                                     "params" (romacs-mcp--object "threadId" "source" "turn"
                                                                  (romacs-mcp--object "id" "turn" "status" "completed"))))
          (romacs-mcp--object "in" (romacs-mcp--object "id" "renew:stage:thread/inject_items:2"
                                                      "method" "thread/inject_items"))
          (romacs-mcp--object "note" (romacs-mcp--object "type" "renew" "from" "source" "to" "new"
                                                        "brief" "" "continue" "go on" "checkpoint" marker))
          (romacs-mcp--object "in" (romacs-mcp--object
                                    "id" "turn/start:3" "method" "turn/start" "romacsRequest" 3
                                    "params" (romacs-mcp--object "threadId" "new"
                                                                 "input" (vector (romacs-agent--codex-text "go on"))))))))

(defun romacs-agent-cooperative-test--fold (session records)
  (let ((romacs-agent-event-functions nil) (romacs-agent--advance-function nil))
    (cl-loop for record in records for seq from 1
             do (puthash "seq" seq record)
             (puthash "t" 1.0 record)
             (romacs-agent--record session record))))

(defun romacs-agent-cooperative-test--cold (session)
  "Read SESSION's disk decision without its host ring or driver state."
  (let* ((manifest (romacs-agent--manifest-of session))
         (cold (romacs-agent--make :id (romacs-agent-id session) :dir (romacs-agent-dir session)
                                   :harness 'codex :harness-session (gethash "harnessSession" manifest))))
    (romacs-agent-checkpoint--restore cold manifest)
    cold))

(ert-deftest romacs-agent-cooperative-cold-manifest ()
  (let* ((session (romacs-agent-cooperative-test--session))
         (dir (make-temp-file "cold-" t))
         (usage (romacs-mcp--object "threadId" "source" "tokensUsed" 13)))
    (unwind-protect
        (progn
          (setf (romacs-agent-dir session) dir)
          (romacs-agent--write-json (expand-file-name "manifest.json" dir) (romacs-mcp--object "harnessSession" "source"))
          (romacs-agent-checkpoint-start session '(:source "source" :turn "turn" :marker "m"))
          (let ((state (romacs-agent-driver-state (romacs-agent-cooperative-test--cold session))))
            (should (equal "turn" (plist-get state :checkpoint-attempt)))
            (should-not (plist-get state :renew-continuation)))
          (romacs-agent--apply-driver-state session '(:checkpoint-ready "m" :renew-continuation "continue"))
          (romacs-agent-checkpoint-observe session '(:type done))
          (let ((cold (romacs-agent-cooperative-test--cold session)))
            (should (equal "source" (romacs-agent-harness-session cold)))
            (should (equal "continue" (plist-get (romacs-agent-driver-state cold) :renew-continuation))))
          (romacs-agent-checkpoint-select session "new" usage)
          (romacs-agent-renew--commit session "new")
          (let ((cold (romacs-agent-cooperative-test--cold session)))
            (should (romacs-agent-renewing cold))
            (setf (romacs-agent-harness-session cold) "source" (romacs-agent-renewing cold) nil)
            (puthash cold t romacs-agent--manifest-owed)
            (run-hook-with-args 'romacs-agent-replay-aborted-functions cold)
            (should (equal "new" (romacs-agent-harness-session (romacs-agent-cooperative-test--cold cold))))
            (should (equal "new" (romacs-agent-harness-session cold)))
            (should (romacs-agent-renewing cold))
            (should (equal "continue" (plist-get (romacs-agent-driver-state cold) :renew-continuation)))
            (should (= 13 (gethash "tokensUsed" (gethash "source" (gethash "usage" (romacs-agent-checkpoint--record cold))))))
            (romacs-agent-checkpoint-before-input cold)
            (should-not (plist-get (romacs-agent-driver-state (romacs-agent-cooperative-test--cold cold)) :renew-continuation))))
      (delete-directory dir t))))

(ert-deftest romacs-agent-cooperative-replay-selects-one-owner ()
  (let ((records (romacs-agent-cooperative-test--records "marker")))
    (dotimes (cut 8)
      (let ((session (romacs-agent-cooperative-test--session)))
        (setf (romacs-agent-reply session) "pending\nmarker")
        (dotimes (_ 2) (romacs-agent-cooperative-test--fold session (seq-take records cut)))
        (should (equal (romacs-agent-harness-session session) (if (< cut 6) "source" "new")))
        (should-not (romacs-agent-brief session))
        (should (equal (plist-get (romacs-agent-driver-state session) :renew-continuation)
                       (and (<= 4 cut 6) "go on")))))))

(ert-deftest romacs-agent-cooperative-missing-evidence-never-continues ()
  (dotimes (missing 4)
    (let ((session (romacs-agent-cooperative-test--session))
          (records (seq-take (romacs-agent-cooperative-test--records "marker") 4)))
      (setf (romacs-agent-reply session) "pending\nmarker")
      (romacs-agent-cooperative-test--fold session (delq (nth missing records) records))
      (should-not (plist-get (romacs-agent-driver-state session) :renew-continuation)))))

(ert-deftest romacs-agent-cooperative-pressure-requires-two-poor-compactions ()
  (let ((session (romacs-agent-cooperative-test--session)) (fires 0))
    (cl-letf (((symbol-function 'run-at-time) (lambda (&rest _) (cl-incf fires))))
      (dolist (used '(180000 120000 162000 180000))
        (romacs-agent-cooperative--pressure-event session '(:type handshake :state (:compaction nil)))
        (setf (romacs-agent-context-used session) used)
        (dotimes (_ 2) (romacs-agent-cooperative--pressure-event session '(:type usage))))
      (should (= fires 1)))))

(ert-deftest romacs-agent-cooperative-inactive-goal-suppresses-fallback ()
  (let* ((session (romacs-agent-cooperative-test--session))
         (romacs-agent--sessions (make-hash-table :test #'equal)))
    (puthash (romacs-agent-id session) session romacs-agent--sessions)
    (setf (romacs-agent-state session) 'idle)
    (romacs-agent--apply-driver-state session '(:checkpoint-ready "ok" :renew-continuation "continue"))
    (should (romacs-agent--pending-renewal-input session))
    (romacs-agent--apply-driver-state session '(:renew-block ("source" . "paused")))
    (should-not (romacs-agent--pending-renewal-input session))))

(defun romacs-agent-cooperative-test--feed (session key object)
  (romacs-agent--record session (romacs-mcp--object "seq" (1+ (romacs-agent-seq session))
                                                  "t" (float-time) key object)))

(defun romacs-agent-cooperative-test--drive (session wire path)
  (let* ((method (gethash "method" wire))
         (params (gethash "params" wire))
         (id (gethash "id" wire))
         (thread (romacs-mcp--object "id" "new" "path" path)))
    (romacs-agent-cooperative-test--feed session "in" wire)
    (romacs-agent-cooperative-test--feed
     session "out"
     (romacs-mcp--object
      "id" id "result"
      (pcase method
        ("thread/goal/get" (romacs-mcp--object "goal" :null))
        ("thread/sample" (romacs-mcp--object "sourceTurnId" "turn" "text" "initial progress"))
        ("turn/steer" (romacs-mcp--object "turnId" "turn"))
        ((or "thread/start" "thread/resume") (romacs-mcp--object "thread" thread))
        ("thread/inject_items"
         (with-temp-file path
           (insert (json-serialize (romacs-mcp--object "type" "response_item"
                                                       "payload" (aref (gethash "items" params) 0))) "\n"))
         (romacs-mcp--object))
        ("thread/unsubscribe" (romacs-mcp--object "status" "unsubscribed"))
        (_ (ert-fail method)))))))

(ert-deftest romacs-agent-cooperative-live-completion-holds-through-reload ()
  (let* ((session (romacs-agent-cooperative-test--session))
         (romacs-agent--sessions (make-hash-table :test #'equal))
         (romacs-agent-event-functions (list #'romacs-agent-cooperative--event))
         (romacs-agent--advance-function nil)
         (dir (make-temp-file "checkpoint-" t))
         (path (make-temp-file "rollout-" nil "-new.jsonl"))
         (wire nil) (note nil) (finished nil))
    (puthash (romacs-agent-id session) session romacs-agent--sessions)
    (setf (romacs-agent-dir session) dir)
    (romacs-agent--write-json (expand-file-name "manifest.json" dir) (romacs-mcp--object "harnessSession" "source"))
    (unwind-protect
        (cl-letf (((symbol-function 'romacs-agent--line) (lambda (_ object &optional _) (setq wire object)))
                  ((symbol-function 'romacs-agent--note) (lambda (_ object) (setq note object)))
                  ((symbol-function 'romacs-agent--codex-thread-params) (lambda (_) (romacs-mcp--object)))
                  ((symbol-function 'romacs-agent-renew--finish) (lambda (_ id) (setq finished id))))
          (romacs-agent-cooperative--begin session "turn")
          (dotimes (_ 2) (romacs-agent-cooperative-test--drive session (prog1 wire (setq wire nil)) path))
          (should (equal "checkpoint" (gethash "type" note)))
          (romacs-agent-cooperative-test--feed session "note" note)
          (romacs-agent-cooperative-test--drive session (prog1 wire (setq wire nil)) path)
          (setf (romacs-agent-reply session) (concat "latest progress\n" (gethash "marker" note)))
          (romacs-agent-cooperative-test--feed
           session "out" (gethash "out" (nth 3 (romacs-agent-cooperative-test--records "unused"))))
          (should (romacs-agent--held-p session))
          (dotimes (_ 7)
            (should (equal "source" (romacs-agent-harness-session session)))
            (romacs-agent-cooperative-test--drive session (prog1 wire (setq wire nil)) path))
          (should (equal "renew" (gethash "type" note)))
          (should (romacs-agent--held-p session))
          (romacs-agent-cooperative-test--feed session "note" note)
          (should (equal finished "new"))
          (should-not (romacs-agent-brief session))
          (should (romacs-agent--pending-renewal-input session)))
      (delete-directory dir t)
      (delete-file path))))
(ert-deftest romacs-agent-cooperative-inactive-probe-never-arms-continuation ()
  (let* ((session (romacs-agent-cooperative-test--session))
         (job (romacs-agent-cooperative--make :turn "turn" :source "source" :run 3 :marker "marker"
                                              :goal (romacs-mcp--object "status" "blocked")))
         (records (seq-take (romacs-agent-cooperative-test--records "marker") 4)))
    (cl-letf (((symbol-function 'romacs-agent--note)
               (lambda (_ note) (puthash "note" note (car records)))))
      (romacs-agent-cooperative--intent session job (romacs-mcp--object "sourceTurnId" "turn" "text" "progress")))
    (setf (romacs-agent-reply session) "pending\nmarker")
    (romacs-agent-cooperative-test--fold session records)
    (should (plist-get (romacs-agent-driver-state session) :checkpoint-ready))
    (should-not (plist-get (romacs-agent-driver-state session) :renew-continuation))))

(ert-deftest romacs-agent-cooperative-work-in-flight ()
  (let* ((session (romacs-agent-cooperative-test--session))
         (child (romacs-agent-cooperative-test--session))
         (romacs-agent-watch--watches (make-hash-table :test #'equal)))
    (should (romacs-agent-cooperative--quiet-p session))
    (cl-letf (((symbol-function 'romacs-agent-children) (lambda (_) (list child))))
      (should-not (romacs-agent-cooperative--quiet-p session)))
    (puthash (romacs-agent-id session) (list '(:unit "build")) romacs-agent-watch--watches)
    (should-not (romacs-agent-cooperative--quiet-p session))
    (setf (romacs-agent-options child) '(:parent "source"))
    (should-not (romacs-agent-cooperative--enabled-p child))))

(ert-deftest romacs-agent-cooperative-late-corrections ()
  (let* ((session (romacs-agent-cooperative-test--session))
         (romacs-agent--sessions (make-hash-table :test #'equal))
         (job (romacs-agent-cooperative--make :run 3 :turn "turn" :source "source" :cutoff 2 :marker "end")))
    (puthash (romacs-agent-id session) session romacs-agent--sessions)
    (romacs-agent-cooperative--observe session job '(:type input :text "new correction" :seq 3))
    (should (string-match-p "new correction" (romacs-agent-cooperative--brief job '(:text "later\nend"))))
    (should-error (romacs-agent-cooperative--observe session job '(:type answered :seq 4)))
    (should-error (romacs-agent-cooperative--observe session job '(:type input :messages ((:id "m")) :seq 5)))))

(ert-deftest romacs-agent-cooperative-lost-ack-never-resteers ()
  (let* ((sent 0) (session (romacs-agent-cooperative-test--session))
         (romacs-agent--sessions (make-hash-table :test #'equal)))
    (romacs-agent-cooperative-test--fold session (seq-take (romacs-agent-cooperative-test--records "m") 2))
    (puthash (romacs-agent-id session) session romacs-agent--sessions)
    (cl-letf (((symbol-function 'romacs-agent-codex-maintenance) (lambda (&rest _) (cl-incf sent)))
              ((symbol-function 'run-at-time) (lambda (_ _ f &rest args) (apply f args))))
      (dotimes (_ 2)
        (romacs-agent-cooperative--pressure-event session '(:type handshake :state (:compaction nil)))
        (setf (romacs-agent-context-used session) 170000)
        (romacs-agent-cooperative--pressure-event session '(:type usage)))
      (should (zerop sent))
      (should-not (gethash session romacs-agent-cooperative--pending)))))

(ert-deftest romacs-agent-cooperative-complete-goal-stays-on-source ()
  (let* ((session (romacs-agent-cooperative-test--session))
         (job (romacs-agent-cooperative--make :source "source"))
         (goal (romacs-mcp--object "threadId" "source" "objective" "done" "status" "complete"
                                   "createdAt" 1 "updatedAt" 2 "tokensUsed" 5 "timeUsedSeconds" 2)))
    (puthash session job romacs-agent-cooperative--pending)
    (cl-letf (((symbol-function 'romacs-agent-codex-maintenance) (lambda (&rest _) (ert-fail "sample"))))
      (romacs-agent-cooperative--sample-turn session job (romacs-mcp--object "goal" goal))
      (should-not (gethash session romacs-agent-cooperative--pending)))))

(provide 'romacs-agent-cooperative-tests)
;;; romacs-agent-cooperative-tests.el ends here
