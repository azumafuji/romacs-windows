;;; romacs-agent-codex-maintenance-tests.el --- Codex renewal traffic -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'romacs-mcp)
(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent))

(defun romacs-agent-codex-maintenance-tests--send (session method purpose params)
  (let (line)
    (cl-letf (((symbol-function 'romacs-agent--line)
               (lambda (_ object journal) (should (equal object journal)) (setq line object))))
      (let* ((id (romacs-agent-codex-maintenance session method params purpose))
             (events (romacs-agent--record-input-events session line)))
        (should (equal (gethash "method" line) method))
        (should (equal (gethash "id" line) id))
        (should-not (romacs-agent-driver-rpc-method id))
        (should (equal (car events) (list :type 'maintenance :purpose purpose :id id :method method
                                          :direction 'in :params params)))
        (dolist (event events) (romacs-agent--apply-event session event))
        id))))

(ert-deftest romacs-agent-codex-maintenance-sample-and-late-steer ()
  (let* ((naming '(pending "thread/sample:42" "one"))
         (session (romacs-agent--make :id "test" :harness 'codex :harness-session "source"
                                      :driver-state (list :naming naming :turn "one")))
         (params (romacs-mcp--object "threadId" "source" "expectedTurnId" "one"))
         (sample (romacs-agent-codex-maintenance-tests--send session "thread/sample" 'sample params))
         (result (romacs-mcp--object "text" "Next steps" "sourceTurnId" "one"))
         (reply (romacs-mcp--object "id" sample "result" result))
         (checkpoint (romacs-agent-codex-maintenance-tests--send session "turn/steer" 'checkpoint params)))
    (should (equal (romacs-agent--decode-driver-record session 'out reply)
                   (list (list :type 'maintenance :purpose 'sample :id sample :method "thread/sample"
                               :direction 'out :result result :error nil))))
    (should (equal naming (plist-get (romacs-agent-driver-state session) :naming)))
    (let* ((turn (romacs-mcp--object "id" "one" "status" "completed"))
           (done (romacs-mcp--object "method" "turn/completed" "params" (romacs-mcp--object "turn" turn)))
           (events (romacs-agent--decode-driver-record session 'out done)))
      (should (equal (plist-get (car (last events)) :native-turn) "one"))
      (romacs-agent--apply-event session (cadr events)))
    (let ((miss (romacs-mcp--object "id" checkpoint "error" (romacs-mcp--object "message" "Too late"))))
      (should (equal (romacs-agent--decode-driver-record session 'out miss)
                     (list (list :type 'maintenance :purpose 'checkpoint :id checkpoint :method "turn/steer"
                                 :direction 'out :result nil :error "Too late")))))
    (should-not (plist-get (romacs-agent-driver-state session) :steers))
    (should-not (plist-get (romacs-agent-driver-state session) :owed))))

(ert-deftest romacs-agent-codex-maintenance-candidate-is-not-source-or-worker ()
  (let* ((session (romacs-agent--make :id "test" :harness 'codex :harness-session "source"
                                      :driver-state (list :thread "source" :sent "initialized")))
         (id (romacs-agent-codex-maintenance-tests--send session "thread/start" 'stage (romacs-mcp--object)))
         (candidate (romacs-mcp--object "id" "other" "name" "Candidate"))
         (result (romacs-mcp--object "thread" candidate))
         (reply (romacs-mcp--object "id" id "result" result)))
    (should-not (romacs-agent--decode-driver-record
                 session 'out (romacs-mcp--object "method" "thread/started" "params" result)))
    (dolist (event (romacs-agent--decode-driver-record session 'out reply))
      (romacs-agent--apply-event session event))
    (should (equal (plist-get (romacs-agent-driver-state session) :sent) "initialized"))
    (should (equal (romacs-agent-harness-session session) "source"))
    (let* ((params (romacs-mcp--object "threadId" "other" "status" (romacs-mcp--object "type" "idle")))
           (status (romacs-mcp--object "method" "thread/status/changed" "params" params)))
      (should-not (romacs-agent--decode-driver-record session 'out status))
      (puthash "threadId" "worker" params)
      (should (romacs-agent--decode-driver-record session 'out status)))))

;;; romacs-agent-codex-maintenance-tests.el ends here
