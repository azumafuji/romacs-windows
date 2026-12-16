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

(provide 'romacs-agent-cooperative-tests)
;;; romacs-agent-cooperative-tests.el ends here
