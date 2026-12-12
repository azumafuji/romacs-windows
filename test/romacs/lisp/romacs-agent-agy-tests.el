;;; romacs-agent-agy-tests.el --- Antigravity ACP driver -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
(require 'ert)
(require 'cl-lib)
(require 'romacs-mcp)

;; Loading romacs-agent installs romacs-agent-tools: the endpoint's
;; registrations are left as they were.
(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent))

(defvar romacs-agent-agy-tests--written nil
  "What the session wrote, newest first: (OBJECT . JOURNAL).")

(defun romacs-agent-agy-tests--json (object)
  "OBJECT as the journal gives it back: parsed from its JSON."
  (json-parse-string (romacs-agent--json object) :object-type 'hash-table :null-object :null :false-object :false))

(defun romacs-agent-agy-tests--session-result (sid &optional model effort mode)
  "A typical ACP `session/new' or `session/resume' result hash table."
  (romacs-mcp--object
   "sessionId" sid
   "models" (romacs-mcp--object
             "currentModelId" (format "%s-%s" (or model "gemini-4-neon") (or effort "high"))
             "availableModels"
             (vector (romacs-mcp--object "modelId" "gemini-4-neon-low" "name" "Gemini 4 Neon (Low)")
                     (romacs-mcp--object "modelId" "gemini-4-neon-medium" "name" "Gemini 4 Neon (Medium)")
                     (romacs-mcp--object "modelId" "gemini-4-neon-high" "name" "Gemini 4 Neon (High)")
                     (romacs-mcp--object "modelId" "gemini-4-neon-xhigh" "name" "Gemini 4 Neon (XHigh)")
                     (romacs-mcp--object "modelId" "gemini-3.8-flash-low" "name" "Gemini 3.8 Flash (Low)")
                     (romacs-mcp--object "modelId" "gemini-3.8-flash-medium" "name" "Gemini 3.8 Flash (Medium)")
                     (romacs-mcp--object "modelId" "gemini-3.8-flash-high" "name" "Gemini 3.8 Flash (High)")
                     (romacs-mcp--object "modelId" "gemini-pro-orchestrator-neon" "name" "Orchestrator (Neon)")))
   "modes" (romacs-mcp--object "currentModeId" (or mode "default"))
   "configOptions"
   (vector (romacs-mcp--object
            "id" "model" "name" "Model" "category" "model" "type" "select"
            "currentValue" (or model "gemini-4-neon")
            "options" (vector (romacs-mcp--object "value" "gemini-4-neon" "name" "Gemini 4 Neon")
                              (romacs-mcp--object "value" "gemini-3.8-flash" "name" "Gemini 3.8 Flash")
                              (romacs-mcp--object "value" "gemini-pro-orchestrator-neon" "name" "Orchestrator (Neon)")))
           (romacs-mcp--object
            "id" "thought_level" "name" "Thinking Level" "category" "thought_level" "type" "select"
            "currentValue" (or effort "high")
            "options" (vector (romacs-mcp--object "value" "low" "name" "Low")
                              (romacs-mcp--object "value" "medium" "name" "Medium")
                              (romacs-mcp--object "value" "high" "name" "High")
                              (romacs-mcp--object "value" "xhigh" "name" "Extra")))
           (romacs-mcp--object
            "id" "mode" "name" "Mode" "category" "mode" "type" "select"
            "currentValue" (or mode "default")
            "options" (vector (romacs-mcp--object "value" "default" "name" "Default")
                              (romacs-mcp--object "value" "accept-edits" "name" "Accept edits")
                              (romacs-mcp--object "value" "auto" "name" "Auto")
                              (romacs-mcp--object "value" "plan" "name" "Plan"))))))

(defmacro romacs-agent-agy-tests--with (fields &rest body)
  "BODY with `session', a live Antigravity session of FIELDS, its writes in
`romacs-agent-agy-tests--written' and journaled back by `echo'; `out'
journals what its harness writes."
  (declare (indent 1))
  `(let* ((dir (make-temp-file "romacs-agy-" t))
          (romacs-agent--sessions (make-hash-table :test #'equal))
          (romacs-agent-agy-tests--written nil)
          (romacs-agent-event-functions nil)
          (seq 0)
          (session (romacs-agent--make :id "a" :harness 'agy :provider "agy" :cwd dir :dir dir
                                       :title "t" :state 'starting :caught-up t ,@fields)))
     (puthash "a" session romacs-agent--sessions)
     (unwind-protect
         (cl-letf (((symbol-function 'romacs-agent--line)
                    (lambda (_session object &optional journal) (push (cons object journal) romacs-agent-agy-tests--written)))
                   ((symbol-function 'process-live-p) (lambda (_) t)))
           (cl-flet* ((feed (key object)
                        (let ((record (make-hash-table :test #'equal)))
                          (puthash "seq" (cl-incf seq) record)
                          (puthash key (romacs-agent-agy-tests--json object) record)
                          (romacs-agent--record session record)))
                      (last-written () (caar romacs-agent-agy-tests--written))
                      (echo () (let ((entry (car romacs-agent-agy-tests--written)))
                                 (feed "in" (or (cdr entry) (car entry)))))
                      (out (&rest fields) (feed "out" (apply #'romacs-mcp--object fields)))
                      (update (&rest fields)
                        (out "jsonrpc" "2.0" "method" "session/update"
                             "params" (romacs-mcp--object "sessionId" (or (romacs-agent-harness-session session) "s")
                                                          "update" (apply #'romacs-mcp--object fields)))))
             (ignore #'last-written #'echo #'out #'update)
             ,@body))
       (delete-directory dir t))))

(defun romacs-agent-agy-tests--handshake (session last-written echo out)
  "Take SESSION through `initialize' and return the session start/resume request."
  (romacs-agent--step session)
  (let ((init (funcall last-written)))
    (should (equal (gethash "method" init) "initialize"))
    (funcall echo)
    (should (eq (funcall last-written) init))
    (funcall out "jsonrpc" "2.0" "id" (gethash "id" init)
             "result" (romacs-mcp--object "protocolVersion" 1)))
  (funcall last-written))

(ert-deftest romacs-agent-agy-not-signed-in-fails-its-launch-at-once ()
  ;; agy acp with no sign-in answers `session/new' with ACP's auth_required
  ;; (its answer as a probe of it recorded): the launch ends then, its
  ;; deadline disarmed, not 120 s later as a run that never came up.
  (romacs-agent-agy-tests--with ()
    (let ((seen nil) (token (romacs-agent--attempt session)))
      (add-hook 'romacs-agent-event-functions #'romacs-agent--attempt-ended)
      (add-hook 'romacs-agent-event-functions (lambda (_s event) (push event seen)))
      (let ((start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
        (should (equal (gethash "method" start) "session/new"))
        (echo)
        (out "jsonrpc" "2.0" "id" (gethash "id" start)
             "error" (romacs-mcp--object "code" -32000 "message" "Authentication required")))
      (let ((unstarted (cl-find 'unstarted seen :key (lambda (e) (plist-get e :type)))))
        (should unstarted)
        (should (eq (plist-get unstarted :failure) 'authentication))
        (should (string-match-p "auth_required" (plist-get unstarted :text))))
      (should (eq (romacs-agent-state session) 'unstarted))
      (should (romacs-agent-failed session))
      (should (string-match-p "not signed in" (romacs-agent-reply session)))
      (should-not (romacs-agent--attempt-current-p session token))))
  ;; Any other refusal of a start request ends the launch too.
  (let ((events (romacs-agent--agy-answer
                 '(:state nil) "session/resume:2"
                 (romacs-agent-agy-tests--json
                  (romacs-mcp--object "jsonrpc" "2.0" "id" "session/resume:2"
                                      "error" (romacs-mcp--object "code" -32602 "message" "unknown session"))))))
    (should (equal events '((:type unstarted :text "Antigravity could not start: unknown session" :failure nil))))))

(ert-deftest romacs-agent-agy-argv-and-mcp-servers ()
  (let ((romacs-agent-providers '(("agy" . "~/.gemini")
                                  ("agy-work" . "/tmp/agy-work")))
        (romacs-agent-agy-program "agy")
        (romacs-agent-agy-arguments '("--sandbox"))
        (romacs-agent-extra-mcp-servers '(("tracker" :command "/usr/bin/tracker" :args ("mcp") :env (("FOO" . "1"))))))
    (let* ((default-s (romacs-agent--make :id "s1" :harness 'agy :provider "agy" :cwd "/tmp" :dir "/tmp"))
           (custom-s (romacs-agent--make :id "s2" :harness 'agy :provider "agy-work"
                                         :config-dir "/tmp/agy-work" :cwd "/tmp" :dir "/tmp"))
           (argv-default (romacs-agent--agy-argv default-s nil))
           (argv-custom (romacs-agent--agy-argv custom-s nil))
           (servers (romacs-agent--agy-mcp-servers default-s)))
      (should (equal (seq-take argv-default 3) '("env" "-u" "GEMINI_HOME")))
      (should (member "acp" argv-default))
      (should (member "--stdio" argv-default))
      (should (member "--sandbox" argv-default))
      (should-not (member "--gemini-dir" argv-default))
      (should (equal (seq-take argv-custom 2) '("env" "GEMINI_HOME=/tmp/agy-work")))
      (should (equal (cadr (member "--gemini-dir" argv-custom)) "/tmp/agy-work"))
      (should (= (length servers) 2))
      (should (equal (gethash "name" (aref servers 0)) "romacs"))
      (should (equal (gethash "name" (aref servers 1)) "tracker"))
      (should (equal (gethash "name" (aref (gethash "env" (aref servers 1)) 0)) "FOO"))
      (should (equal (gethash "value" (aref (gethash "env" (aref servers 1)) 0)) "1")))))

(ert-deftest romacs-agent-agy-starts-session-and-applies-options ()
  (romacs-agent-agy-tests--with (:options '(:model "gemini-3.8-flash" :effort "medium" :plan t))
    (let ((start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (should (equal (gethash "method" start) "session/new"))
      (should (equal (gethash "cwd" (gethash "params" start)) dir))
      (should (equal (gethash "append" (gethash "systemPrompt" (gethash "antigravity" (gethash "_meta" (gethash "params" start)))))
                     (romacs-agent--instructions session)))
      (echo)
      (should-not (romacs-agent--ready-p session))
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "11111111-1111-1111-1111-111111111111"))
      ;; Startup applies model, thought_level, and mode before marking ready.
      (should-not (romacs-agent--ready-p session))
      (let ((req1 (last-written)))
        (should (equal (gethash "method" req1) "session/set_config_option"))
        (should (equal (gethash "configId" (gethash "params" req1)) "model"))
        (should (equal (gethash "value" (gethash "params" req1)) "gemini-3.8-flash"))
        (echo)
        (out "jsonrpc" "2.0" "id" (gethash "id" req1)
             "result" (romacs-mcp--object "configOptions"
                                          (vector (romacs-mcp--object "id" "model" "currentValue" "gemini-3.8-flash")))))
      (should-not (romacs-agent--ready-p session))
      (let ((req2 (last-written)))
        (should (equal (gethash "configId" (gethash "params" req2)) "thought_level"))
        (should (equal (gethash "value" (gethash "params" req2)) "medium"))
        (echo)
        (out "jsonrpc" "2.0" "id" (gethash "id" req2) "result" (romacs-mcp--object "configOptions" [])))
      (should-not (romacs-agent--ready-p session))
      (let ((req3 (last-written)))
        (should (equal (gethash "configId" (gethash "params" req3)) "mode"))
        (should (equal (gethash "value" (gethash "params" req3)) "plan"))
        (echo)
        (out "jsonrpc" "2.0" "id" (gethash "id" req3)
             "result" (romacs-mcp--object "configOptions"
                                          (vector (romacs-mcp--object "id" "mode" "currentValue" "plan")))))
      (should (romacs-agent--ready-p session))
      (should (equal (romacs-agent-harness-session session) "11111111-1111-1111-1111-111111111111"))
      (should (equal (romacs-agent-model session) "gemini-3.8-flash"))
      (should (equal (romacs-agent-permission-mode session) "plan"))
      (should (eq (romacs-agent-state session) 'idle)))))

(ert-deftest romacs-agent-agy-resumes-session-and-ends-cut-turn ()
  (romacs-agent-agy-tests--with (:harness-session "22222222-2222-2222-2222-222222222222" :interrupted t :input-seq 3)
    (let ((resume (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (should (equal (gethash "method" resume) "session/resume"))
      (should (equal (gethash "sessionId" (gethash "params" resume)) "22222222-2222-2222-2222-222222222222"))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" resume)
           "result" (romacs-agent-agy-tests--session-result "22222222-2222-2222-2222-222222222222"))
      (should (romacs-agent--ready-p session))
      (should (eq (romacs-agent-state session) 'idle))
      (should-not (romacs-agent-interrupted session)))))

(ert-deftest romacs-agent-agy-resumes-after-hard-kill-without-exit-record ()
  ;; Supervisor OOM/SIGKILL leaves no `exit' record: input-seq > completed-seq
  ;; with `interrupted' still nil.  The next run's `run' note must mark the cut
  ;; turn interrupted and clear stale asks so `session/resume' returns to idle.
  (romacs-agent-agy-tests--with (:harness-session "22222222-2222-2222-2222-222222222222"
                                 :interrupted nil :input-seq 3 :completed-seq 1)
    (puthash "stale-ask" t (romacs-agent-approvals session))
    (romacs-agent--set-asks session '("stale-ask"))
    (romacs-agent--raise session (list :type 'run :harness 'agy :seq 4))
    (should (romacs-agent-interrupted session))
    (should-not (romacs-agent-asks session))
    (should (= (hash-table-count (romacs-agent-approvals session)) 0))
    (let ((resume (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" resume)
           "result" (romacs-agent-agy-tests--session-result "22222222-2222-2222-2222-222222222222"))
      (should (romacs-agent--ready-p session))
      (should (eq (romacs-agent-state session) 'idle))
      (should-not (romacs-agent-interrupted session)))))

(ert-deftest romacs-agent-agy-models-probe-and-efforts ()
  (let* ((res (romacs-agent-agy-tests--session-result "33333333-3333-3333-3333-333333333333"))
         (probed (romacs-agent--agy-probed-models
                  (romacs-mcp--object "jsonrpc" "2.0" "id" "session/new:2" "result" res)))
         (rows (cadr probed)))
    (should (eq (car probed) :models))
    (should (equal (plist-get (cdr (assoc "gemini-4-neon" rows)) :efforts) '("low" "medium" "high" "xhigh")))
    (should (eq (plist-get (cdr (assoc "gemini-4-neon" rows)) :default-model) t))
    (should (equal (plist-get (cdr (assoc "gemini-4-neon" rows)) :default-effort) "high"))
    (should (equal (plist-get (cdr (assoc "gemini-3.8-flash" rows)) :efforts) '("low" "medium" "high")))
    (should-not (plist-get (cdr (assoc "gemini-pro-orchestrator-neon" rows)) :efforts))))

(ert-deftest romacs-agent-agy-turn-streams-thoughts-tools-and-usage ()
  (romacs-agent-agy-tests--with ()
    (let ((seen nil)
          (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "44444444-4444-4444-4444-444444444444"))
      (setq romacs-agent-event-functions (list (lambda (_s ev) (push ev seen))))
      (let ((prompt (romacs-agent--agy-input session "hello" 5)))
        (romacs-agent--line session prompt)
        (echo)
        (update "sessionUpdate" "usage_update" "used" 1200 "size" 1048576)
        (update "sessionUpdate" "agent_thought_chunk" "content" (romacs-mcp--object "type" "text" "text" "thinking"))
        (update "sessionUpdate" "tool_call" "toolCallId" "t1" "name" "run_command" "status" "in_progress"
                "args" (romacs-mcp--object "CommandLine" "echo hi" "toolSummary" "Say hi"))
        (update "sessionUpdate" "tool_call_update" "toolCallId" "t1" "name" "run_command" "status" "completed"
                "args" (romacs-mcp--object "CommandLine" "echo hi" "toolSummary" "Say hi")
                "rawOutput" (romacs-mcp--object "output" "hi\n" "exit_code" 0))
        (update "sessionUpdate" "agent_message_chunk" "content" (romacs-mcp--object "type" "text" "text" "Done"))
        (out "jsonrpc" "2.0" "id" (gethash "id" prompt) "result" (romacs-mcp--object "stopReason" "end_turn"))
        (let ((events (nreverse seen)))
          (should (cl-find-if (lambda (e) (and (eq (plist-get e :type) 'thinking)
                                               (equal (plist-get e :text) "thinking"))) events))
          (should (cl-find-if (lambda (e) (and (eq (plist-get e :type) 'tool)
                                               (eq (plist-get e :state) 'started)
                                               (equal (plist-get e :name) "Bash"))) events))
          (should (cl-find-if (lambda (e) (and (eq (plist-get e :type) 'tool)
                                               (eq (plist-get e :state) 'completed)
                                               (equal (plist-get e :output) "hi\n"))) events))
          (should (cl-find-if (lambda (e) (and (eq (plist-get e :type) 'delta)
                                               (equal (plist-get e :text) "Done"))) events))
          (should (cl-find-if (lambda (e) (eq (plist-get e :type) 'message-end)) events))
          (let ((done (cl-find-if (lambda (e) (eq (plist-get e :type) 'done)) events)))
            (should done)
            (should-not (plist-get done :error))
            (should (equal (plist-get done :text) "Done"))
            (should (= (plist-get done :context-window) 1048576))))
        (should (= (romacs-agent-context-used session) 1200))))))

(defun romacs-agent-agy-tests--turn-done (steps)
  "The `done' event of a live agy turn of STEPS, each a string (an
assistant message chunk) or :tool (a tool call run and ended)."
  (romacs-agent-agy-tests--with (:state 'running :driver-state '(:initialized t :session "s" :prompt "session/prompt:1"))
    (let ((seen nil) (n 0))
      (add-hook 'romacs-agent-event-functions (lambda (_s ev) (push ev seen)))
      (dolist (step steps)
        (if (stringp step)
            (update "sessionUpdate" "agent_message_chunk" "content" (romacs-mcp--object "type" "text" "text" step))
          (let ((id (format "t%d" (cl-incf n))))
            (update "sessionUpdate" "tool_call" "toolCallId" id "name" "run_command" "status" "in_progress")
            (update "sessionUpdate" "tool_call_update" "toolCallId" id "name" "run_command" "status" "completed"
                    "rawOutput" (romacs-mcp--object "output" "ok\n")))))
      (out "jsonrpc" "2.0" "id" "session/prompt:1" "result" (romacs-mcp--object "stopReason" "end_turn"))
      (cl-find 'done seen :key (lambda (e) (plist-get e :type))))))

(ert-deftest romacs-agent-agy-turn-reply-is-its-last-message ()
  ;; A turn of several steps answers with its last message, as Codex's and
  ;; Claude Code's do: an earlier [quiet] step never swallows the report.
  (let ((done (romacs-agent-agy-tests--turn-done
               '("[quiet] Waiting for background tasks..." :tool "[quiet] Continuing..." :tool
                 "Final " "report"))))
    (should (equal (plist-get done :text) "Final report"))
    (should (romacs-agent-tools--wakes-p nil (list 5 (plist-get done :text) nil)
                                         (romacs-agent-summary--make :wake-rule "end"))))
  ;; A last step that only runs a tool keeps the message before it.
  (should (equal (plist-get (romacs-agent-agy-tests--turn-done '("Done" :tool)) :text) "Done"))
  ;; A message of whitespace alone keeps the one before it.
  (should (equal (plist-get (romacs-agent-agy-tests--turn-done '("Done" :tool "\n" "\n")) :text) "Done"))
  ;; Words after a blank first chunk start the message's reply.
  (should (equal (plist-get (romacs-agent-agy-tests--turn-done '("Done" :tool "\n" "Final")) :text) "Final"))
  ;; A last message that is quiet still wakes no one.
  (let ((done (romacs-agent-agy-tests--turn-done '("Working" :tool "[quiet] Still building."))))
    (should (equal (plist-get done :text) "[quiet] Still building."))
    (should-not (romacs-agent-tools--wakes-p nil (list 5 (plist-get done :text) nil)
                                             (romacs-agent-summary--make :wake-rule "end")))))

(ert-deftest romacs-agent-agy-live-load-keeps-the-open-message-s-reply ()
  ;; Loaded live mid-message, its state has no `:reply-msg' yet: the open
  ;; message is the reply's, and its next chunk appends to it.
  (romacs-agent-agy-tests--with (:state 'running :reply "Final report: "
                                 :driver-state '(:initialized t :session "s" :prompt "session/prompt:1"
                                                 :msg-open "session/prompt:1:1" :msg-part 1))
    (let ((seen nil))
      (add-hook 'romacs-agent-event-functions (lambda (_s ev) (push ev seen)))
      (update "sessionUpdate" "agent_message_chunk" "content" (romacs-mcp--object "type" "text" "text" "PASS"))
      (out "jsonrpc" "2.0" "id" "session/prompt:1" "result" (romacs-mcp--object "stopReason" "end_turn"))
      (should (equal (plist-get (cl-find 'done seen :key (lambda (e) (plist-get e :type))) :text)
                     "Final report: PASS")))))

(ert-deftest romacs-agent-agy-permissions-and-unsupported-request ()
  (romacs-agent-agy-tests--with ()
    (let ((romacs-agent-approval-policy 'ask)
          (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "55555555-5555-5555-5555-555555555555"))
      (out "jsonrpc" "2.0" "id" "perm-1" "method" "session/request_permission"
           "params" (romacs-mcp--object
                     "sessionId" "55555555-5555-5555-5555-555555555555"
                     "toolCall" (romacs-mcp--object "toolCallId" "c1" "name" "run_command" "title" "echo ok"
                                                    "args" (romacs-mcp--object "CommandLine" "echo ok"))
                     "options" (vector (romacs-mcp--object "optionId" "allow" "name" "Allow" "kind" "allow_once")
                                       (romacs-mcp--object "optionId" "allow_always" "name" "Always" "kind" "allow_always")
                                       (romacs-mcp--object "optionId" "deny" "name" "Deny" "kind" "reject_once"))))
      (should (eq (romacs-agent-state session) 'waiting-approval))
      (let* ((handle (car (romacs-agent-asks session)))
             (reply (romacs-agent--agy-respond session handle '(:always t) nil)))
        (should (equal (gethash "id" reply) "perm-1"))
        (should (equal (gethash "optionId" (gethash "outcome" (gethash "result" reply))) "allow_always"))
        (romacs-agent--line session reply)
        (echo)
        (should-not (romacs-agent-asks session)))
      ;; Unsupported server request gets a JSON-RPC -32601 reply.
      (out "jsonrpc" "2.0" "id" "u-1" "method" "fs/read_text_file" "params" (romacs-mcp--object))
      (let ((refusal (last-written)))
        (should (equal (gethash "id" refusal) "u-1"))
        (should (= (gethash "code" (gethash "error" refusal)) -32601))))))

(ert-deftest romacs-agent-agy-select-plan-and-interrupt ()
  (romacs-agent-agy-tests--with ()
    (let ((start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "66666666-6666-6666-6666-666666666666"))
      (let ((reqs (romacs-agent--agy-select session "gemini-3.8-flash" "low")))
        (should (= (length reqs) 2))
        (should (equal (gethash "configId" (gethash "params" (cdar reqs))) "model"))
        (should (equal (gethash "configId" (gethash "params" (cdadr reqs))) "thought_level")))
      ;; Plan request
      (let ((plan-req (romacs-agent--agy-plan session t "default")))
        (should (equal (gethash "configId" (gethash "params" plan-req)) "mode"))
        (should (equal (gethash "value" (gethash "params" plan-req)) "plan")))
      ;; Interrupt only when a prompt is active
      (should-not (romacs-agent--agy-interrupt session))
      (let ((prompt (romacs-agent--agy-input session "work" 9)))
        (romacs-agent--line session prompt)
        (echo)
        (let ((cancel (romacs-agent--agy-interrupt session)))
          (should (equal (gethash "method" cancel) "session/cancel"))
          (should-not (gethash "id" cancel)))))))

(ert-deftest romacs-agent-agy-mcp-tool-list-normalizes-array-items ()
  (cl-labels ((check (node)
                (when (hash-table-p node)
                  (when (equal (gethash "type" node) "array")
                    (should (hash-table-p (gethash "items" node))))
                  (when-let* ((props (gethash "properties" node)))
                    (when (hash-table-p props)
                      (maphash (lambda (_k v) (check v)) props)))
                  (when-let* ((items (gethash "items" node)))
                    (check items)))))
    (cl-loop for tool across (romacs-mcp--tool-list)
             do (check (gethash "inputSchema" tool)))))

(ert-deftest romacs-agent-agy-bypass-mode-reported-and-switched ()
  (let ((romacs-agent-providers '(("agy" . "~/.gemini")))
        (romacs-agent-agy-arguments '("--dangerously-skip-permissions")))
    (romacs-agent-agy-tests--with ()
      (let ((start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
        (echo)
        ;; ACP reports "default" even under --dangerously-skip-permissions; Romacs reports "bypass".
        (out "jsonrpc" "2.0" "id" (gethash "id" start)
             "result" (romacs-agent-agy-tests--session-result "77777777-7777-7777-7777-777777777777" nil nil "default"))
        (should (equal (romacs-agent-permission-mode session) "bypass"))
        (should (eq (romacs-agent-mode-kind session) 'bypass))
        ;; Switching bypass -> plan is live; leaving plan -> bypass is live.
        (let ((plan-req (romacs-agent--agy-set-mode session "plan")))
          (should (hash-table-p plan-req))
          (should (equal (gethash "value" (gethash "params" plan-req)) "plan")))
        (let ((back-req (romacs-agent--agy-set-mode session "bypass")))
          (should (hash-table-p back-req))
          (should (equal (gethash "value" (gethash "params" back-req)) "default")))
        ;; Switching bypass -> ask requires restart and strips --dangerously-skip-permissions from argv.
        (should (eq (romacs-agent--agy-set-mode session "default") 'restart))
        (setf (romacs-agent-options session) '(:mode "default"))
        (should-not (member "--dangerously-skip-permissions" (romacs-agent--agy-argv session nil)))
        ;; Explicit bypass mode restores --dangerously-skip-permissions even if arguments omit it.
        (let ((romacs-agent-agy-arguments nil))
          (setf (romacs-agent-options session) '(:mode "bypass"))
          (should (member "--dangerously-skip-permissions" (romacs-agent--agy-argv session nil))))))))

(ert-deftest romacs-agent-mode-switching-across-harnesses ()
  ;; Claude live mode switch
  (let ((romacs-agent--sessions (make-hash-table :test #'equal))
        (written nil)
        (notes nil)
        (session (romacs-agent--make :id "m-claude" :harness 'claude :provider "claude" :state 'idle
                                     :caught-up t :permission-mode "bypassPermissions")))
    (puthash "m-claude" session romacs-agent--sessions)
    (cl-letf (((symbol-function 'romacs-agent--manifest-put) #'ignore)
              ((symbol-function 'process-live-p) (lambda (_) t))
              ((symbol-function 'romacs-agent--line) (lambda (_s obj &optional _j) (push obj written)))
              ((symbol-function 'romacs-agent--check-note) #'ignore)
              ((symbol-function 'romacs-agent--note) (lambda (_s note) (push note notes))))
      (should (assoc "acceptEdits" (romacs-agent-modes session)))
      (romacs-agent-set-mode session "acceptEdits")
      (should (equal (plist-get (romacs-agent-options session) :mode) "acceptEdits"))
      (should (equal (gethash "mode" (gethash "request" (car written))) "acceptEdits"))
      (should (equal (gethash "type" (car notes)) "mode"))
      ;; Replaying the mode note updates permission-mode.
      (let ((events (romacs-agent--record-note-events (car notes))))
        (should (cl-find-if (lambda (e) (and (eq (plist-get e :type) 'mode)
                                             (equal (plist-get e :permission-mode) "acceptEdits")))
                            events)))))
  ;; Codex carries mode on the next turn/start
  (let ((session (romacs-agent--make :id "m-codex" :harness 'codex :provider "codex"
                                     :harness-session "th-1" :options '(:mode "untrusted readOnly user"))))
    (should (assoc "untrusted readOnly user" (romacs-agent-modes session)))
    (let* ((turn (romacs-agent--codex-turn session 3 (romacs-agent--codex-items "hi")))
           (params (gethash "params" turn)))
      (should (equal (gethash "approvalPolicy" params) "untrusted"))
      (should (equal (gethash "type" (gethash "sandboxPolicy" params)) "readOnly"))
      (should (equal (gethash "approvalsReviewer" params) "user")))))

(ert-deftest romacs-agent-agy-mode-relaunch-preserves-model-and-effort ()
  (let ((romacs-agent-providers '(("agy" . "~/.gemini")))
        (romacs-agent-agy-arguments '("--dangerously-skip-permissions")))
    (romacs-agent-agy-tests--with (:options '(:model "gemini-4-neon" :effort "high"))
      (let ((start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out))
            (events nil))
        (echo)
        (out "jsonrpc" "2.0" "id" (gethash "id" start)
             "result" (romacs-agent-agy-tests--session-result "88888888-8888-8888-8888-888888888888"
                                                              "gemini-4-neon" "high" "default"))
        (should (eq (romacs-agent-state session) 'idle))
        (cl-letf (((symbol-function 'romacs-agent--manifest-put) #'ignore)
                  ((symbol-function 'romacs-agent--check-note) #'ignore)
                  ((symbol-function 'romacs-agent--note) (lambda (_s note) (push (list 'note (gethash "type" note)) events)))
                  ((symbol-function 'romacs-agent--relaunch) (lambda (_s &optional _) (push 'relaunch events)))
                  ((symbol-function 'romacs-agent--restart) (lambda (_s) (ert-fail "Must use relaunch, not selection restart"))))
          ;; Busy session refuses relaunch without mutating options.
          (setf (romacs-agent-state session) 'running)
          (should-error (romacs-agent-set-mode session "default") :type 'user-error)
          (should-not (plist-get (romacs-agent-options session) :mode))
          ;; Pending selection refuses relaunch without colliding.
          (setf (romacs-agent-state session) 'idle
                (romacs-agent-pending-selection session) '(:state restarting))
          (should-error (romacs-agent-set-mode session "default") :type 'user-error)
          (should-not (plist-get (romacs-agent-options session) :mode))
          (setf (romacs-agent-pending-selection session) nil)
          ;; Idle session journals mode note before relaunching and keeps model + effort.
          (setf (romacs-agent-state session) 'idle)
          (romacs-agent-set-mode session "default")
          (should (equal (nreverse events) '((note "mode") relaunch)))
          (should (equal (plist-get (romacs-agent-options session) :model) "gemini-4-neon"))
          (should (equal (plist-get (romacs-agent-options session) :effort) "high"))
          (should (equal (plist-get (romacs-agent-options session) :mode) "default"))
          (should-not (romacs-agent-pending-selection session)))))))

(ert-deftest romacs-agent-agy-resume-omitting-session-id-and-partial-tool-update ()
  (romacs-agent-agy-tests--with (:harness-session "99999999-9999-9999-9999-999999999999")
    ;; Before session/resume answers (even with harness-session set), select returns nil.
    (should-not (romacs-agent--agy-select session "gemini-3.8-flash" "low"))
    (let ((seen nil)
          (resume (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      ;; Resume result omits sessionId; driver retains existing harness-session and becomes ready.
      (let ((res (romacs-agent-agy-tests--session-result "99999999-9999-9999-9999-999999999999")))
        (remhash "sessionId" res)
        (out "jsonrpc" "2.0" "id" (gethash "id" resume) "result" res))
      (should (romacs-agent--ready-p session))
      (should (equal (romacs-agent-harness-session session) "99999999-9999-9999-9999-999999999999"))
      (setq romacs-agent-event-functions (list (lambda (_s ev) (push ev seen))))
      ;; Partial completed tool_call_update without args/rawInput omits :input so saved input stays intact.
      (update "sessionUpdate" "tool_call" "toolCallId" "t2" "name" "read_file" "status" "in_progress"
              "args" (romacs-mcp--object "Path" "/tmp/a.el"))
      (update "sessionUpdate" "tool_call_update" "toolCallId" "t2" "name" "read_file" "status" "completed"
              "rawOutput" (romacs-mcp--object "output" "ok"))
      (let ((completed (cl-find-if (lambda (e) (and (eq (plist-get e :type) 'tool)
                                                    (eq (plist-get e :state) 'completed)))
                                   seen)))
        (should completed)
        (should-not (plist-member completed :input)))
      ;; Refused live mode config option reports status and clears :mode via mode-refused.
      (cl-letf (((symbol-function 'romacs-agent--manifest-put) #'ignore))
        (setf (romacs-agent-options session) '(:mode "auto" :model "gemini-4-neon"))
        (let ((req (romacs-agent--agy-set-mode session "auto")))
          (romacs-agent--line session req)
          (echo)
          (out "jsonrpc" "2.0" "id" (gethash "id" req)
               "error" (romacs-mcp--object "code" -32602 "message" "invalid mode")))
        (should (cl-find-if (lambda (e) (and (eq (plist-get e :type) 'status)
                                             (string-match-p "invalid mode" (plist-get e :text))))
                            seen))
        (should (cl-find-if (lambda (e) (eq (plist-get e :type) 'mode-refused)) seen))
        (should-not (plist-get (romacs-agent-options session) :mode))
        (should (equal (plist-get (romacs-agent-options session) :model) "gemini-4-neon"))))))

(ert-deftest romacs-agent-claude-mode-refusal-clears-mode-and-codex-resume-keeps-mode ()
  ;; Claude mode refusal clears :mode from session options.
  (let ((romacs-agent--sessions (make-hash-table :test #'equal))
        (session (romacs-agent--make :id "c-refuse" :harness 'claude :provider "claude" :state 'idle
                                     :caught-up t :options '(:mode "auto" :model "claude-opus-5-5")
                                     :driver-state '(:initialized t :mode-asked "auto"))))
    (puthash "c-refuse" session romacs-agent--sessions)
    (cl-letf (((symbol-function 'romacs-agent--manifest-put) #'ignore))
      (let ((events (romacs-agent--claude-mode-refused
                     (romacs-agent-driver-state session) "romacs-mode-3"
                     (romacs-mcp--object "error" "not allowed"))))
        (should (cl-find-if (lambda (e) (eq (plist-get e :type) 'mode-refused)) events))
        (dolist (ev events) (romacs-agent--apply-event session ev))
        (should-not (plist-get (romacs-agent-options session) :mode))
        (should (equal (plist-get (romacs-agent-options session) :model) "claude-opus-5-5"))
        ;; A stale refusal for an earlier mode leaves a newer configured mode intact.
        (setf (romacs-agent-options session) '(:mode "accept-edits" :model "claude-opus-5-5"))
        (romacs-agent--apply-event session '(:type mode-refused :mode "auto"))
        (should (equal (plist-get (romacs-agent-options session) :mode) "accept-edits")))))
  ;; Codex thread/resume preserves configured :mode over the thread's initial mode.
  (let* ((result (romacs-mcp--object "thread" (romacs-mcp--object "id" "th-2")
                                     "approvalPolicy" "on-request"
                                     "sandbox" (romacs-mcp--object "type" "workspaceWrite")))
         (events (romacs-agent--codex-answer nil nil nil "thread/resume:2"
                                             (romacs-mcp--object "id" "thread/resume:2" "result" result)
                                             "untrusted readOnly user"))
         (sess-ev (cl-find-if (lambda (e) (eq (plist-get e :type) 'session)) events)))
    (should (equal (plist-get sess-ev :permission-mode) "untrusted readOnly user"))))

(ert-deftest romacs-agent-agy-parses-reset-durations-and-relative-usage-windows ()
  (should (= (romacs-agent--agy-reset-seconds "Individual quota reached. Resets in 3h27m24s.")
             (+ (* 3 3600) (* 27 60) 24)))
  (should (= (romacs-agent--agy-reset-seconds "Resets in 1d2h30m.")
             (+ 86400 (* 2 3600) (* 30 60))))
  (should (= (romacs-agent--agy-reset-seconds "resets in 45m12s") (+ (* 45 60) 12)))
  (should (= (romacs-agent--agy-reset-seconds "Resets in 30s") 30))
  (should-not (romacs-agent--agy-reset-seconds "Resets in 0s"))
  (should-not (romacs-agent--agy-reset-seconds "Quota reached without reset time"))
  (let* ((report (list :type 'rate-limit :status 'rejected :window "quota" :plan "Google AI Ultra"
                       :windows (list (romacs-agent-usage-window
                                       "quota" 1.0 nil :kind 'session :label "Quota" :resets-in 12444))))
         (applied (romacs-agent-usage-apply nil report 1000.0))
         (win (cdr (assoc "quota" (plist-get applied :windows)))))
    (should (= (plist-get win :resets) 13444.0))
    (should-not (plist-member win :resets-in))
    (should (equal (plist-get applied :plan) "Google AI Ultra"))
    (should (eq (plist-get (romacs-agent-usage-summary applied 1000.0) :status) 'rejected))
    (should (eq (plist-get (romacs-agent-usage-summary applied 13444.0) :status) 'allowed))))

(ert-deftest romacs-agent-agy-quota-notice-schedules-auto-resume ()
  (let* ((root (make-temp-file "romacs-agy-limit-" t))
         (dir (make-temp-file "romacs-agy-sess-" t))
         (agy-home (expand-file-name "agy" root))
         (now (float-time))
         (resets-in (+ (* 3 3600) (* 27 60) 24))
         (romacs-agent-state-directory root)
         (romacs-agent-providers (list (cons "agy" agy-home)))
         (romacs-agent-pools nil)
         (romacs-agent--room (make-hash-table :test #'equal))
         (romacs-agent--room-loaded t)
         (romacs-agent-room-check-interval nil)
         (romacs-agent--room-timer nil)
         (romacs-agent--room-asking (make-hash-table :test #'equal))
         (romacs-agent--sessions (make-hash-table :test #'equal))
         (romacs-agent-tools--resumes (make-hash-table :test #'eq :weakness 'key))
         (romacs-agent-tools--resets-used (make-hash-table :test #'eq :weakness 'key))
         (romacs-agent-switch-on-limit 'lossless)
         (romacs-agent-resume-at-reset t)
         (romacs-agent-resume-margin 60)
         (romacs-agent-switch-delay 0)
         (armed nil)
         (notes nil)
         (session (romacs-agent--make :id "agy-lim" :harness 'agy :provider "agy"
                                      :state 'running :caught-up t :dir dir
                                      :driver-state '(:initialized t :session "11111111-1111-4111-8111-111111111111"
                                                      :prompt "session/prompt:8")))
         (seq 0))
    (make-directory agy-home t)
    (puthash "agy-lim" session romacs-agent--sessions)
    (unwind-protect
        (cl-letf (((symbol-function 'romacs-agent--check-companions) #'ignore)
                  ((symbol-function 'romacs-agent--keep-room) #'ignore)
                  ((symbol-function 'romacs-agent--manifest-put) #'ignore)
                  ((symbol-function 'romacs-agent-mark) #'ignore)
                  ((symbol-function 'romacs-agent--keep-soon) #'ignore)
                  ((symbol-function 'romacs-agent--step) #'ignore)
                  ((symbol-function 'romacs-agent--dispatch-soon) #'ignore)
                  ((symbol-function 'run-at-time)
                   (lambda (delay _ fn &rest args) (push (list delay fn args) armed) 'timer))
                  ((symbol-function 'romacs-agent--note)
                   (lambda (_s note) (push note notes))))
          (cl-flet ((feed (out &optional at)
                      (cl-incf seq)
                      (romacs-agent--record
                       session
                       (romacs-agent-agy-tests--json
                        (romacs-mcp--object "seq" seq "t" (or at now) "out" out)))))
            ;; session/new reports tier plan.
            (let ((res (romacs-agent-agy-tests--session-result "11111111-1111-4111-8111-111111111111")))
              (puthash "_meta" (romacs-mcp--object "antigravity"
                                                   (romacs-mcp--object "tier" (romacs-mcp--object "name" "Google AI Ultra")))
                       res)
              (feed (romacs-mcp--object "jsonrpc" "2.0" "id" "session/new:2" "result" res)))
            ;; Exact ACP quota warning chunk followed by stopReason end_turn.
            (feed (romacs-mcp--object
                   "jsonrpc" "2.0" "method" "session/update"
                   "params" (romacs-mcp--object
                             "sessionId" "11111111-1111-4111-8111-111111111111"
                             "update" (romacs-mcp--object
                                       "sessionUpdate" "agent_message_chunk"
                                       "content" (romacs-mcp--object
                                                  "type" "text"
                                                  "text" "\n⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 3h27m24s.\n")))))
            (feed (romacs-mcp--object
                   "jsonrpc" "2.0" "id" "session/prompt:8"
                   "result" (romacs-mcp--object "stopReason" "end_turn"))))
          (let ((room (romacs-agent-room-of "agy")))
            (should (eq (plist-get room :status) 'rejected))
            (should (equal (plist-get room :plan) "Google AI Ultra"))
            (should (= (plist-get room :resets) (+ now resets-in))))
          (should-not (romacs-agent-room "agy"))
          (should (equal (plist-get (romacs-agent-limited session) :provider) "agy"))
          (should (= (plist-get (romacs-agent-limited session) :resets) (+ now resets-in)))
          (should (= (romacs-agent-resume-time session) (+ now resets-in 60)))
          (should (cl-find #'romacs-agent-tools--resume armed :key #'cadr))
          (should (cl-some (lambda (n) (and (equal (gethash "type" n) "resume")
                                            (equal (gethash "state" n) "scheduled")))
                           notes))
          (should (cl-some (lambda (n) (equal (gethash "type" n) "handoff")) notes))
          ;; JSON-RPC 429 error with Resets in emits rate-limit + done :limit t.
          (let* ((err-obj (romacs-agent-agy-tests--json
                           (romacs-mcp--object
                            "jsonrpc" "2.0" "id" "session/prompt:9"
                            "error" (romacs-mcp--object
                                     "code" 429
                                     "message" "RESOURCE_EXHAUSTED (code 429): Individual quota reached. Resets in 15m."))))
                 (events (romacs-agent--agy-answer '(:state (:plan "Google AI Ultra")) "session/prompt:9" err-obj))
                 (rl (cl-find-if (lambda (e) (eq (plist-get e :type) 'rate-limit)) events))
                 (done (cl-find-if (lambda (e) (eq (plist-get e :type) 'done)) events)))
            (should rl)
            (should (= (plist-get (cdr (assoc "quota" (plist-get rl :windows))) :resets-in) 900))
            (should (eq (plist-get done :limit) t))
            (should (eq (plist-get done :error) t)))
          ;; Quota error without reset duration still marks done :limit t without locking room.eld.
          (let* ((err-obj (romacs-agent-agy-tests--json
                           (romacs-mcp--object
                            "jsonrpc" "2.0" "id" "session/prompt:10"
                            "error" (romacs-mcp--object "code" 429 "message" "RESOURCE_EXHAUSTED"))))
                 (events (romacs-agent--agy-answer '(:state nil) "session/prompt:10" err-obj)))
            (should-not (cl-find-if (lambda (e) (eq (plist-get e :type) 'rate-limit)) events))
            (should (eq (plist-get (cl-find-if (lambda (e) (eq (plist-get e :type) 'done)) events) :limit) t))))
      (delete-directory dir t)
      (delete-directory root t))))

(ert-deftest romacs-agent-agy-prose-or-midturn-warning-does-not-trigger-limit ()
  ;; Ordinary prose mentioning quota reached is ignored.
  (should-not (romacs-agent--agy-quota-notice "Individual quota reached. Resets in 3h27m24s."))
  (should-not (romacs-agent--agy-quota-notice "⚠ Individual quota reached.\nSecond line."))
  ;; A warning chunk followed by more assistant text clears :limit-notice.
  (romacs-agent-agy-tests--with (:state 'running :driver-state '(:initialized t :session "s" :prompt "session/prompt:1"))
    (let ((seen nil))
      (add-hook 'romacs-agent-event-functions (lambda (_s ev) (push ev seen)))
      (update "sessionUpdate" "agent_message_chunk"
              "content" (romacs-mcp--object "type" "text" "text" "\n⚠ Individual quota reached. Resets in 1h.\n"))
      (update "sessionUpdate" "agent_message_chunk"
              "content" (romacs-mcp--object "type" "text" "text" "Still answering normally."))
      (out "jsonrpc" "2.0" "id" "session/prompt:1" "result" (romacs-mcp--object "stopReason" "end_turn"))
      (let ((done (cl-find-if (lambda (e) (eq (plist-get e :type) 'done)) seen)))
        (should done)
        (should-not (plist-get done :limit))
        (should-not (plist-get done :error)))
      (should-not (cl-find-if (lambda (e) (eq (plist-get e :type) 'rate-limit)) seen))))
  ;; A warning chunk followed by a tool call also clears :limit-notice.
  (romacs-agent-agy-tests--with (:state 'running :driver-state '(:initialized t :session "s" :prompt "session/prompt:2"))
    (let ((seen nil))
      (add-hook 'romacs-agent-event-functions (lambda (_s ev) (push ev seen)))
      (update "sessionUpdate" "agent_message_chunk"
              "content" (romacs-mcp--object "type" "text" "text" "\n⚠ Individual quota reached. Resets in 1h.\n"))
      (update "sessionUpdate" "tool_call" "toolCallId" "tc-1" "name" "read_file" "status" "in_progress")
      (out "jsonrpc" "2.0" "id" "session/prompt:2" "result" (romacs-mcp--object "stopReason" "end_turn"))
      (let ((done (cl-find-if (lambda (e) (eq (plist-get e :type) 'done)) seen)))
        (should done)
        (should-not (plist-get done :limit))
        (should-not (plist-get done :error)))
      (should-not (cl-find-if (lambda (e) (eq (plist-get e :type) 'rate-limit)) seen)))))

(ert-deftest romacs-agent-agy-usage-report-parses-groups-and-populates-limits ()
  (let* ((json-text
          (concat
           "{\"status\":\"SUCCESS\",\"command\":{\"name\":\"usage\",\"data\":{\"groups\":["
           "{\"name\":\"Gemini Models\",\"buckets\":["
           "{\"id\":\"gemini-weekly\",\"window\":\"weekly\",\"remaining_fraction\":0.97,\"reset_time\":\"2026-12-07T18:37:56Z\"},"
           "{\"id\":\"gemini-5h\",\"window\":\"5h\",\"remaining_fraction\":0.91,\"reset_time\":\"2026-11-30T23:37:56Z\"}"
           "]},"
           "{\"name\":\"Claude and GPT models\",\"buckets\":["
           "{\"id\":\"3p-weekly\",\"window\":\"weekly\",\"remaining_fraction\":1,\"reset_time\":\"1970-01-01T00:00:00Z\"},"
           "{\"id\":\"3p-5h\",\"window\":\"5h\",\"remaining_fraction\":0.5,\"reset_time\":\"2026-11-30T23:00:00Z\"}"
           "]}]}}}"))
         (obj (json-parse-string json-text :object-type 'hash-table :null-object nil :false-object nil))
         (now (float-time (parse-iso8601-time-string "2026-11-30T21:00:00Z")))
         (report (romacs-agent--agy-usage-report obj now)))
    (should (eq (plist-get report :type) 'rate-limit))
    (should (eq (plist-get report :snapshot) t))
    (should (= (plist-get report :time) now))
    (let* ((applied (romacs-agent-usage-apply nil report now))
           (wins (plist-get applied :windows))
           (g5 (cdr (assoc "gemini-5h" wins)))
           (gw (cdr (assoc "gemini-weekly" wins)))
           (p5 (cdr (assoc "3p-5h" wins)))
           (pw (cdr (assoc "3p-weekly" wins))))
      (should (= (length wins) 4))
      (should (< (abs (- (plist-get g5 :used) 0.09)) 0.001))
      (should (eq (plist-get g5 :kind) 'session))
      (should (equal (plist-get g5 :label) "Session"))
      (should-not (plist-get g5 :scope))
      (should (= (plist-get g5 :minutes) 300))
      (should (numberp (plist-get g5 :resets)))
      (should (< (abs (- (plist-get gw :used) 0.03)) 0.001))
      (should (eq (plist-get gw :kind) 'weekly))
      (should (equal (plist-get gw :label) "Weekly"))
      (should-not (plist-get gw :scope))
      (should (= (plist-get gw :minutes) 10080))
      (should (< (abs (- (plist-get p5 :used) 0.5)) 0.001))
      (should (equal (plist-get p5 :scope) "Claude & GPT"))
      (should (equal (plist-get p5 :label) "Session · 3P"))
      (should (= (plist-get pw :used) 0.0))
      (should-not (plist-get pw :resets))
      (should (equal (plist-get pw :scope) "Claude & GPT"))
      ;; Scoped 3P window does not reject account; primary Gemini windows govern room.
      (should (eq (plist-get (romacs-agent-usage-summary applied now) :status) 'allowed)))
    ;; Non-SUCCESS status returns nil.
    (should-not (romacs-agent--agy-usage-report (romacs-mcp--object "status" "ERROR") now))))

(ert-deftest romacs-agent-agy-refresh-stale-usage-polls-and-throttles ()
  (let* ((root (make-temp-file "romacs-agy-stale-" t))
         (agy-home (expand-file-name "agy" root))
         (romacs-agent-providers (list (cons "agy" agy-home)))
         (romacs-agent--room (make-hash-table :test #'equal))
         (romacs-agent--room-loaded t)
         (romacs-agent-room-check-interval 600)
         (romacs-agent--room-asking (make-hash-table :test #'equal))
         (session (romacs-agent--make :id "agy-s" :harness 'agy :provider "agy" :caught-up t))
         (asked 0))
    (make-directory agy-home t)
    (unwind-protect
        (cl-letf (((symbol-function 'romacs-agent--ask-usage)
                   (lambda (_inst cb)
                     (cl-incf asked)
                     (puthash "agy" (list :time (float-time) :windows nil) romacs-agent--room)
                     (funcall cb '(:report nil)))))
          ;; First done event when never checked triggers a poll.
          (romacs-agent--refresh-stale-usage session '(:type done))
          (should (= asked 1))
          ;; Immediate second done event is throttled because :time is fresh.
          (romacs-agent--refresh-stale-usage session '(:type done))
          (should (= asked 1)))
      (delete-directory root t))))

(ert-deftest romacs-agent-agy-subagent-lifecycle-tracks-live-workers ()
  (require 'romacs-agent-ui)
  (require 'romacs-agent-log-activity)
  (romacs-agent-agy-tests--with ()
    (let ((romacs-agent-ui--children-timer 'coalesced)
          (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"))
      (setq romacs-agent-event-functions (list #'romacs-agent-ui-track-workers))
      ;; Turn 1: launch two subagents; tool_call_update completes with no rawOutput while subagents run.
      (let ((prompt (romacs-agent--agy-input session "launch two" 10)))
        (romacs-agent--line session prompt)
        (echo)
        (update "sessionUpdate" "tool_call" "toolCallId" "sa-1" "name" "invoke_subagent" "status" "in_progress"
                "args" (romacs-mcp--object "Role" "Log Auditor" "TypeName" "research" "Prompt" "Audit logs"))
        (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-1" "name" "invoke_subagent" "status" "completed"
                "args" (romacs-mcp--object "Role" "Log Auditor" "TypeName" "research" "Prompt" "Audit logs"))
        (update "sessionUpdate" "tool_call" "toolCallId" "sa-2" "name" "default_api:invoke_subagent" "status" "in_progress"
                "args" (romacs-mcp--object "TypeName" "self" "Model" "pro" "Workspace" "share"
                                           "Prompt" "Fix impact precision\nMore detail"))
        (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-2" "name" "default_api:invoke_subagent"
                "status" "completed"
                "args" (romacs-mcp--object "TypeName" "self" "Model" "pro" "Workspace" "share"
                                           "Prompt" "Fix impact precision\nMore detail"))
        ;; Both subagents stay running after invoke_subagent returns and show in the live activity view.
        (should (= (hash-table-count (romacs-agent-subagents session)) 2))
        (let ((r1 (gethash "sa-1" (romacs-agent-subagents session)))
              (r2 (gethash "sa-2" (romacs-agent-subagents session))))
          (should (equal (plist-get r1 :state) "running"))
          (should (eq (plist-get r1 :subagent) t))
          (should (equal (plist-get r1 :title) "Log Auditor"))
          (should (equal (plist-get r2 :state) "running"))
          (should (equal (plist-get r2 :title) "Fix impact precision")))
        (let ((lines (romacs-agent-log-activity-lines (hash-table-values (romacs-agent-subagents session)) 80)))
          (should (string-match-p "Subagents (2)" lines))
          (should (string-match-p "Log Auditor" lines))
          (should (string-match-p "Fix impact precision" lines)))
        ;; Ending the prompt cleanly completes all subagents launched in that prompt.
        (out "jsonrpc" "2.0" "id" (gethash "id" prompt) "result" (romacs-mcp--object "stopReason" "end_turn"))
        (should (equal (plist-get (gethash "sa-1" (romacs-agent-subagents session)) :state) "completed"))
        (should (equal (plist-get (gethash "sa-2" (romacs-agent-subagents session)) :state) "completed"))
        (should-not (plist-get (romacs-agent-driver-state session) :subagents))
        (should (string-empty-p
                 (romacs-agent-log-activity-lines (hash-table-values (romacs-agent-subagents session)) 80))))
      ;; Turn 2: failed launch ends immediately; cancelled turn stops running subagent.
      (let ((prompt (romacs-agent--agy-input session "try again" 11)))
        (romacs-agent--line session prompt)
        (echo)
        (update "sessionUpdate" "tool_call" "toolCallId" "sa-fail" "name" "invoke_subagent" "status" "in_progress"
                "args" (romacs-mcp--object "Role" "Broken Worker" "TypeName" "self" "Prompt" "x"))
        (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-fail" "name" "invoke_subagent" "status" "failed"
                "rawOutput" "unknown type")
        (should (equal (plist-get (gethash "sa-fail" (romacs-agent-subagents session)) :state) "failed"))
        ;; Direct completed without prior tool_call starts and stays running until cancelled.
        (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-cut" "name" "invoke_subagent" "status" "completed"
                "args" (romacs-mcp--object "Role" "Cut Worker" "TypeName" "self" "Prompt" "x"))
        (should (equal (plist-get (gethash "sa-cut" (romacs-agent-subagents session)) :state) "running"))
        (out "jsonrpc" "2.0" "id" (gethash "id" prompt) "result" (romacs-mcp--object "stopReason" "cancelled"))
        (should (equal (plist-get (gethash "sa-cut" (romacs-agent-subagents session)) :state) "cancelled"))
        (should-not (plist-get (romacs-agent-driver-state session) :subagents))))))

(ert-deftest romacs-agent-agy-subagent-messaging-and-management ()
  (require 'romacs-agent-ui)
  (romacs-agent-agy-tests--with ()
    (let ((romacs-agent-ui--children-timer 'coalesced)
          (seen nil)
          (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"))
      (setq romacs-agent-event-functions
            (list #'romacs-agent-ui-track-workers (lambda (_s ev) (push ev seen))))
      (let ((prompt (romacs-agent--agy-input session "orchestrate" 12)))
        (romacs-agent--line session prompt)
        (echo)
        ;; Launch two subagents with conversationId returned on tool_call_update.
        (update "sessionUpdate" "tool_call" "toolCallId" "sa-a" "name" "invoke_subagent" "status" "in_progress"
                "args" (romacs-mcp--object "Role" "Alpha" "TypeName" "self" "Model" "pro" "Prompt" "Do A"))
        (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-a" "name" "invoke_subagent" "status" "completed"
                "args" (romacs-mcp--object "Role" "Alpha" "TypeName" "self" "Model" "pro" "Prompt" "Do A")
                "rawOutput" (romacs-mcp--object "conversationId" "conv-alpha"))
        (update "sessionUpdate" "tool_call" "toolCallId" "sa-b" "name" "invoke_subagent" "status" "in_progress"
                "args" (romacs-mcp--object "Role" "Beta" "TypeName" "research" "Prompt" "Do B"))
        (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-b" "name" "invoke_subagent" "status" "completed"
                "args" (romacs-mcp--object "Role" "Beta" "TypeName" "research" "Prompt" "Do B")
                "rawOutput" "{\"conversationId\":\"conv-beta\"}")
        ;; send_message resolves recipient title and updates worker activity.
        (update "sessionUpdate" "tool_call" "toolCallId" "msg-1" "name" "send_message" "status" "in_progress"
                "args" (romacs-mcp--object "Recipient" "conv-alpha" "Message" "Focus on tests"))
        (update "sessionUpdate" "tool_call_update" "toolCallId" "msg-1" "name" "send_message" "status" "completed"
                "args" (romacs-mcp--object "Recipient" "conv-alpha" "Message" "Focus on tests"))
        (let ((msg-ev (cl-find-if (lambda (e) (and (eq (plist-get e :type) 'tool)
                                                   (equal (plist-get e :id) "msg-1")
                                                   (eq (plist-get e :state) 'started)))
                                  seen)))
          (should (equal (plist-get msg-ev :name) "Message subagent"))
          (should (equal (gethash "recipient_title" (plist-get msg-ev :input)) "Alpha")))
        (should (equal (plist-get (gethash "sa-a" (romacs-agent-subagents session)) :activity) "Message sent"))
        ;; manage_subagents kill stops only conv-alpha; kill_all stops conv-beta.
        (update "sessionUpdate" "tool_call_update" "toolCallId" "kill-1" "name" "manage_subagents" "status" "completed"
                "args" (romacs-mcp--object "Action" "kill" "ConversationIds" ["conv-alpha"]))
        (should (equal (plist-get (gethash "sa-a" (romacs-agent-subagents session)) :state) "cancelled"))
        (should (equal (plist-get (gethash "sa-b" (romacs-agent-subagents session)) :state) "running"))
        (update "sessionUpdate" "tool_call_update" "toolCallId" "kill-2" "name" "manage_subagents" "status" "completed"
                "args" (romacs-mcp--object "Action" "kill_all"))
        (should (equal (plist-get (gethash "sa-b" (romacs-agent-subagents session)) :state) "cancelled"))
        (should-not (plist-get (romacs-agent-driver-state session) :subagents))
        ;; define_subagent normalizes cleanly.
        (pcase-let ((`(,name ,input)
                     (romacs-agent--agy-tool
                      (romacs-mcp--object "name" "define_subagent"
                                          "args" (romacs-mcp--object "Name" "reviewer" "Description" "Reviews PRs")))))
          (should (equal name "Define subagent"))
          (should (equal (gethash "name" input) "reviewer"))
          (should (equal (gethash "description" input) "Reviews PRs")))))))

(ert-deftest romacs-agent-agy-interrupted-resume-ends-subagents ()
  (require 'romacs-agent-ui)
  (romacs-agent-agy-tests--with (:harness-session "cccccccc-cccc-4ccc-8ccc-cccccccccccc"
                                 :interrupted t :input-seq 3
                                 :driver-state '(:subagents (("sa-old" nil "Stale Worker" "session/prompt:1"))))
    (let ((romacs-agent-ui--children-timer 'coalesced))
      (setq romacs-agent-event-functions (list #'romacs-agent-ui-track-workers))
      (romacs-agent-ui-track-workers
       session '(:type task :id "sa-old" :task "sa-old" :state started :subagent t :background t :title "Stale Worker"))
      (let ((resume (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
        (echo)
        (out "jsonrpc" "2.0" "id" (gethash "id" resume)
             "result" (romacs-agent-agy-tests--session-result "cccccccc-cccc-4ccc-8ccc-cccccccccccc"))
        (should (equal (plist-get (gethash "sa-old" (romacs-agent-subagents session)) :state) "cancelled"))
        (should-not (plist-get (romacs-agent-driver-state session) :subagents))))))

(ert-deftest romacs-agent-agy-background-waiting-state-and-queued-dispatch ()
  (require 'romacs-agent-ui)
  (require 'romacs-agent-log)
  (romacs-agent-agy-tests--with ()
    (let ((romacs-agent-ui--children-timer 'coalesced)
          (seen nil)
          (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "dddddddd-dddd-4ddd-8ddd-dddddddddddd"))
      (setq romacs-agent-event-functions
            (list #'romacs-agent-ui-track-workers (lambda (_s ev) (push ev seen))))
      (cl-letf (((symbol-function 'romacs-agent-store--file)
                 (lambda () (expand-file-name "no-store.sqlite" dir))))
        (let ((prompt (romacs-agent--agy-input session "launch worker" 20)))
          (romacs-agent--line session prompt)
          (echo)
          (setf (romacs-agent-turn-start session) (- (float-time) 120))
          (should (eq (romacs-agent-doing session) 'working))
          (should (eq (romacs-agent-ui--state-key session) 'working))
          (should (romacs-agent-log--running-p session))
          (update "sessionUpdate" "tool_call" "toolCallId" "sa-bg" "name" "invoke_subagent"
                  "status" "in_progress"
                  "args" (romacs-mcp--object "Role" "Worker" "TypeName" "self" "Prompt" "Work"))
          (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-bg" "name" "invoke_subagent"
                  "status" "completed"
                  "args" (romacs-mcp--object "Role" "Worker" "TypeName" "self" "Prompt" "Work"))
          (update "sessionUpdate" "agent_message_chunk"
                  "content" (romacs-mcp--object "type" "text" "text" "Subagent running."))
          (should (plist-get (romacs-agent-driver-state session) :msg-open))
          (setq seen nil)
          (update "sessionUpdate" "usage_update" "used" 1500 "size" 1048576)
          ;; Message closes, turn parks in background-waiting, UI leaves active working state.
          (should (cl-find-if (lambda (e) (eq (plist-get e :type) 'message-end)) seen))
          (should-not (plist-get (romacs-agent-driver-state session) :msg-open))
          (should (plist-get (romacs-agent-driver-state session) :waiting-bg))
          (should (romacs-agent--background-waiting-p session))
          (should (eq (romacs-agent-doing session) 'idle))
          (should (eq (romacs-agent-ui--state-key session) 'waiting))
          (cl-letf (((symbol-function 'romacs-agent-watch-unit) (lambda (_) '(:unit "job.service"))))
            (should (eq (romacs-agent-ui--state-key session) 'watching)))
          (should (romacs-agent-log--running-p session))
          (with-temp-buffer
            (romacs-agent-log-mode)
            (setq romacs-agent-log--session session
                  romacs-agent-log--end (point-min-marker)
                  romacs-agent-log--input (point-min-marker)
                  romacs-agent-log--asks nil)
            (should (equal (romacs-agent-log--doing session) '(idle)))
            (should-not (nth 2 (romacs-agent-log--header-snapshot session))))
          ;; Queued :kind 'next item (e.g. romacs_task_watch notification) dispatches at once.
          (should (romacs-agent--goes-p session (romacs-agent-item "Build watch ended" :kind 'next)))
          ;; A delegated task's result, its parent's wake, goes too: the
          ;; parked turn ends only once its workers do.
          (should (romacs-agent--goes-p session (romacs-agent-item "A done" :kind 'next
                                                                   :messages '((:id "m" :wake (:state "sent"))))))
          (romacs-agent-send-later session "Build watch ended")
          (let ((written (last-written)))
            (should (equal (gethash "method" written) "session/prompt"))
            (should (string-match-p "Build watch ended"
                                    (romacs-agent--text-of (gethash "prompt" (gethash "params" written))))))
          (should-not (romacs-agent--background-waiting-p session))
          ;; A second queued notification before echo does not double-fire.
          (romacs-agent-send-later session "Second notification")
          (should (equal (mapcar #'car (romacs-agent-queue session)) '("Second notification"))))))))

(ert-deftest romacs-agent-agy-superseded-prompt-response-preserves-steer-and-subagents ()
  (require 'romacs-agent-ui)
  (romacs-agent-agy-tests--with ()
    (let ((romacs-agent-ui--children-timer 'coalesced)
          (seen nil)
          (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee"))
      (setq romacs-agent-event-functions
            (list #'romacs-agent-ui-track-workers (lambda (_s ev) (push ev seen))))
      (let ((prompt1 (romacs-agent--agy-input session "start worker" 10))
            (prompt2 (romacs-agent--agy-input session "steer with news" 11)))
        (romacs-agent--line session prompt1)
        (echo)
        (update "sessionUpdate" "tool_call" "toolCallId" "sa-keep" "name" "invoke_subagent"
                "status" "in_progress"
                "args" (romacs-mcp--object "Role" "Keeper" "TypeName" "self" "Prompt" "Keep"))
        (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-keep" "name" "invoke_subagent"
                "status" "completed"
                "args" (romacs-mcp--object "Role" "Keeper" "TypeName" "self" "Prompt" "Keep"))
        (update "sessionUpdate" "agent_message_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Working."))
        (update "sessionUpdate" "usage_update" "used" 900 "size" 1048576)
        (should (romacs-agent--background-waiting-p session))
        ;; Steering sends prompt2 while prompt1 is still open; subagent is re-homed to prompt2.
        (romacs-agent--line session prompt2)
        (echo)
        (should (equal (plist-get (romacs-agent-driver-state session) :prompt) (gethash "id" prompt2)))
        (should-not (plist-get (romacs-agent-driver-state session) :waiting-bg))
        (should (equal (nth 3 (assoc "sa-keep" (plist-get (romacs-agent-driver-state session) :subagents)))
                       (gethash "id" prompt2)))
        ;; Superseded response for prompt1 is ignored: no done event, interrupt stays valid, subagent runs on.
        (setq seen nil)
        (out "jsonrpc" "2.0" "id" (gethash "id" prompt1) "result" (romacs-mcp--object "stopReason" "end_turn"))
        (should-not (cl-find-if (lambda (e) (eq (plist-get e :type) 'done)) seen))
        (should (eq (romacs-agent-state session) 'running))
        (should (equal (plist-get (romacs-agent-driver-state session) :prompt) (gethash "id" prompt2)))
        (should (romacs-agent--agy-interrupt session))
        (should (equal (plist-get (gethash "sa-keep" (romacs-agent-subagents session)) :state) "running"))
        ;; Matching response for prompt2 completes the turn and its subagent cleanly.
        (out "jsonrpc" "2.0" "id" (gethash "id" prompt2) "result" (romacs-mcp--object "stopReason" "end_turn"))
        (should (cl-find-if (lambda (e) (eq (plist-get e :type) 'done)) seen))
        (should (eq (romacs-agent-state session) 'idle))
        (should-not (plist-get (romacs-agent-driver-state session) :prompt))
        (should (equal (plist-get (gethash "sa-keep" (romacs-agent-subagents session)) :state) "completed"))))))

(ert-deftest romacs-agent-agy-background-waiting-clears-on-wakeup-and-skips-normal-turns ()
  (require 'romacs-agent-ui)
  (romacs-agent-agy-tests--with ()
    (let ((romacs-agent-ui--children-timer 'coalesced)
          (seen nil)
          (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "ffffffff-ffff-4fff-8fff-ffffffffffff"))
      (setq romacs-agent-event-functions
            (list #'romacs-agent-ui-track-workers (lambda (_s ev) (push ev seen))))
      ;; Normal turn without subagents never sets :waiting-bg or closes message on usage_update.
      (let ((p1 (romacs-agent--agy-input session "normal turn" 30)))
        (romacs-agent--line session p1)
        (echo)
        (update "sessionUpdate" "agent_message_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Just text"))
        (update "sessionUpdate" "usage_update" "used" 500 "size" 1048576)
        (should-not (plist-get (romacs-agent-driver-state session) :waiting-bg))
        (should (plist-get (romacs-agent-driver-state session) :msg-open))
        (out "jsonrpc" "2.0" "id" (gethash "id" p1) "result" (romacs-mcp--object "stopReason" "end_turn")))
      ;; Open foreground tool blocks :waiting-bg until that tool completes.
      (let ((p2 (romacs-agent--agy-input session "worker and tool" 31)))
        (romacs-agent--line session p2)
        (echo)
        (update "sessionUpdate" "tool_call" "toolCallId" "sa-w" "name" "invoke_subagent"
                "status" "in_progress"
                "args" (romacs-mcp--object "Role" "W" "TypeName" "self" "Prompt" "W"))
        (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-w" "name" "invoke_subagent"
                "status" "completed"
                "args" (romacs-mcp--object "Role" "W" "TypeName" "self" "Prompt" "W"))
        (update "sessionUpdate" "tool_call" "toolCallId" "fg-1" "name" "read_file"
                "status" "in_progress" "args" (romacs-mcp--object "Path" "/tmp/x"))
        (update "sessionUpdate" "agent_message_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Reading"))
        (update "sessionUpdate" "usage_update" "used" 700 "size" 1048576)
        (should (member "fg-1" (plist-get (romacs-agent-driver-state session) :open-tools)))
        (should-not (plist-get (romacs-agent-driver-state session) :waiting-bg))
        (update "sessionUpdate" "tool_call_update" "toolCallId" "fg-1" "name" "read_file" "status" "completed")
        (update "sessionUpdate" "agent_message_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Waiting now."))
        (update "sessionUpdate" "usage_update" "used" 750 "size" 1048576)
        (should (romacs-agent--background-waiting-p session))
        (romacs-agent-ui--announce session)
        (setq seen nil)
        ;; Waking with agent_thought_chunk clears :waiting-bg and signals UI state movement.
        (update "sessionUpdate" "agent_thought_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Worker finished"))
        (let ((hs (cl-find-if (lambda (e) (eq (plist-get e :type) 'handshake)) seen)))
          (should hs)
          (should (romacs-agent-ui--state-moved-p session hs)))
        (should-not (romacs-agent--background-waiting-p session))
        (should (eq (romacs-agent-ui--state-key session) 'working))
        ;; Waking with agent_message_chunk or tool_call also clears :waiting-bg.
        (update "sessionUpdate" "agent_message_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Still waiting."))
        (update "sessionUpdate" "usage_update" "used" 800 "size" 1048576)
        (should (romacs-agent--background-waiting-p session))
        (update "sessionUpdate" "agent_message_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Back again"))
        (should-not (romacs-agent--background-waiting-p session))
        (update "sessionUpdate" "usage_update" "used" 820 "size" 1048576)
        (should (romacs-agent--background-waiting-p session))
        ;; Pending approval disables both steerable and background-waiting predicates.
        (puthash "perm-x" '("perm-x" "m" nil) (romacs-agent-approvals session))
        (should-not (romacs-agent--agy-steerable-p session))
        (should-not (romacs-agent--agy-background-waiting-p session))
        (remhash "perm-x" (romacs-agent-approvals session))
        (should (romacs-agent--agy-steerable-p session))
        (should (romacs-agent--agy-background-waiting-p session))
        ;; tool_call clears :waiting-bg too.
        (update "sessionUpdate" "tool_call" "toolCallId" "fg-2" "name" "read_file"
                "status" "in_progress" "args" (romacs-mcp--object "Path" "/tmp/y"))
        (should-not (romacs-agent--background-waiting-p session))))))

(defun romacs-agent-agy-tests--write-json (path object)
  "Write JSON OBJECT to PATH, creating parent directories as needed."
  (make-directory (file-name-directory path) t)
  (let ((coding-system-for-write 'utf-8))
    (write-region (json-serialize object) nil path nil 'silent)))

(defun romacs-agent-agy-tests--write-subagent (home variant root-sid child-id role &optional state)
  "Write AGY subagent descriptor JSON for CHILD-ID under HOME/VARIANT/ROOT-SID."
  (romacs-agent-agy-tests--write-json
   (expand-file-name (format "%s/brain/%s/.system_generated/subagents/%s.json" variant root-sid child-id) home)
   (romacs-mcp--object
    "conversationId" child-id
    "subagentDescriptor" (romacs-mcp--object "typeName" "self" "role" role)
    "state" (or state "SUBAGENT_STATE_ALIVE"))))

(defun romacs-agent-agy-tests--write-msg (home variant box-sid msg-id sender recipient ts)
  "Write AGY inbox message JSON MSG-ID in BOX-SID under HOME/VARIANT."
  (romacs-agent-agy-tests--write-json
   (expand-file-name (format "%s/brain/%s/.system_generated/messages/%s.json" variant box-sid msg-id) home)
   (romacs-mcp--object "id" msg-id "sender" sender "recipient" recipient "timestamp" ts)))

(ert-deftest romacs-agent-agy-brain-completes-replied-subagent-while-other-runs ()
  (require 'romacs-agent-ui)
  (require 'romacs-agent-log-activity)
  (let ((agy-home (make-temp-file "romacs-agy-home-" t))
        (root-sid "11111111-1111-4111-8111-111111111111"))
    (unwind-protect
        (romacs-agent-agy-tests--with (:config-dir agy-home)
          (let ((romacs-agent-ui--children-timer 'coalesced)
                (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
            (echo)
            (out "jsonrpc" "2.0" "id" (gethash "id" start)
                 "result" (romacs-agent-agy-tests--session-result root-sid))
            (setq romacs-agent-event-functions (list #'romacs-agent-ui-track-workers))
            (let ((prompt (romacs-agent--agy-input session "run two" 40)))
              (romacs-agent--line session prompt)
              (echo)
              (update "sessionUpdate" "tool_call" "toolCallId" "sa-1" "name" "invoke_subagent"
                      "status" "in_progress"
                      "args" (romacs-mcp--object "Role" "Auditor" "TypeName" "research" "Prompt" "A"))
              (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-1" "name" "invoke_subagent"
                      "status" "completed"
                      "args" (romacs-mcp--object "Role" "Auditor" "TypeName" "research" "Prompt" "A"))
              (update "sessionUpdate" "tool_call" "toolCallId" "sa-2" "name" "invoke_subagent"
                      "status" "in_progress"
                      "args" (romacs-mcp--object "Role" "Fixer" "TypeName" "self" "Prompt" "B"))
              (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-2" "name" "invoke_subagent"
                      "status" "completed"
                      "args" (romacs-mcp--object "Role" "Fixer" "TypeName" "self" "Prompt" "B")
                      "rawOutput" (romacs-mcp--object "conversationId" "child-2"))
              (romacs-agent-agy-tests--write-subagent agy-home "antigravity-cli" root-sid "child-1" "Auditor")
              (romacs-agent-agy-tests--write-subagent agy-home "antigravity-cli" root-sid "child-2" "Fixer")
              (romacs-agent-agy-tests--write-msg
               agy-home "antigravity-cli" "child-1" "m-launch-1" root-sid "child-1" "2026-12-01T09:14:10.100000000Z")
              (romacs-agent-agy-tests--write-msg
               agy-home "antigravity-cli" "child-2" "m-launch-2" root-sid "child-2" "2026-12-01T09:14:10.100000000Z")
              (romacs-agent-agy-tests--write-json
               (expand-file-name (format "antigravity-cli/brain/%s/.system_generated/messages/read.json" root-sid) agy-home)
               (romacs-mcp--object "m-reply-1" t))
              (romacs-agent-agy-tests--write-msg
               agy-home "antigravity-cli" root-sid "m-reply-1" "child-1" root-sid "2026-12-01T09:14:10.200000000Z")
              (update "sessionUpdate" "agent_message_chunk"
                      "content" (romacs-mcp--object "type" "text" "text" "Waiting on workers."))
              (update "sessionUpdate" "usage_update" "used" 1000 "size" 1048576)
              (should (equal (plist-get (gethash "sa-1" (romacs-agent-subagents session)) :state) "completed"))
              (should (equal (plist-get (gethash "sa-2" (romacs-agent-subagents session)) :state) "running"))
              (should (equal (mapcar #'car (plist-get (romacs-agent-driver-state session) :subagents)) '("sa-2")))
              (should (romacs-agent--background-waiting-p session))
              (let ((lines (romacs-agent-log-activity-lines (hash-table-values (romacs-agent-subagents session)) 80)))
                (should (string-match-p "Subagents (1)" lines))
                (should (string-match-p "Fixer" lines))
                (should-not (string-match-p "Auditor" lines)))
              ;; Second child finishes: :subagents empties and :waiting-bg clears cleanly.
              (romacs-agent-agy-tests--write-msg
               agy-home "antigravity-cli" root-sid "m-reply-2" "child-2" root-sid "2026-12-01T09:14:11.000000000Z")
              (update "sessionUpdate" "usage_update" "used" 1100 "size" 1048576)
              (should (equal (plist-get (gethash "sa-2" (romacs-agent-subagents session)) :state) "completed"))
              (should-not (plist-get (romacs-agent-driver-state session) :subagents))
              (should-not (plist-get (romacs-agent-driver-state session) :waiting-bg))
              (should-not (romacs-agent--background-waiting-p session)))))
      (delete-directory agy-home t))))

(ert-deftest romacs-agent-agy-brain-followup-keeps-subagent-running-until-newer-reply ()
  (require 'romacs-agent-ui)
  (let ((agy-home (make-temp-file "romacs-agy-follow-" t))
        (root-sid "22222222-2222-4222-8222-222222222222"))
    (unwind-protect
        (romacs-agent-agy-tests--with (:config-dir agy-home)
          (let ((romacs-agent-ui--children-timer 'coalesced)
                (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
            (echo)
            (out "jsonrpc" "2.0" "id" (gethash "id" start)
                 "result" (romacs-agent-agy-tests--session-result root-sid))
            (setq romacs-agent-event-functions (list #'romacs-agent-ui-track-workers))
            (let ((prompt (romacs-agent--agy-input session "follow up" 41)))
              (romacs-agent--line session prompt)
              (echo)
              (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-f" "name" "invoke_subagent"
                      "status" "completed"
                      "args" (romacs-mcp--object "Role" "Researcher" "TypeName" "research" "Prompt" "R"))
              (romacs-agent-agy-tests--write-subagent agy-home "antigravity-cli" root-sid "child-f" "Researcher")
              (romacs-agent-agy-tests--write-msg
               agy-home "antigravity-cli" "child-f" "m1" root-sid "child-f" "2026-12-01T09:14:10.100000000Z")
              (romacs-agent-agy-tests--write-msg
               agy-home "antigravity-cli" root-sid "r1" "child-f" root-sid "2026-12-01T09:14:10.200000000Z")
              (romacs-agent-agy-tests--write-msg
               agy-home "antigravity-cli" "child-f" "m2" root-sid "child-f" "2026-12-01T09:14:10.300000000Z")
              (update "sessionUpdate" "usage_update" "used" 500 "size" 1048576)
              (should (equal (plist-get (gethash "sa-f" (romacs-agent-subagents session)) :state) "running"))
              (romacs-agent-agy-tests--write-msg
               agy-home "antigravity-cli" root-sid "r2" "child-f" root-sid "2026-12-01T09:14:10.400000000Z")
              (update "sessionUpdate" "usage_update" "used" 600 "size" 1048576)
              (should (equal (plist-get (gethash "sa-f" (romacs-agent-subagents session)) :state) "completed")))))
      (delete-directory agy-home t))))

(ert-deftest romacs-agent-agy-brain-killed-fallback-and-safety-bounds ()
  (require 'romacs-agent-ui)
  (let ((agy-home (make-temp-file "romacs-agy-killed-" t))
        (root-sid "33333333-3333-4333-8333-333333333333"))
    (unwind-protect
        (romacs-agent-agy-tests--with (:config-dir agy-home)
          (let ((romacs-agent-ui--children-timer 'coalesced)
                (seen nil)
                (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
            (echo)
            (out "jsonrpc" "2.0" "id" (gethash "id" start)
                 "result" (romacs-agent-agy-tests--session-result root-sid))
            (setq romacs-agent-event-functions
                  (list #'romacs-agent-ui-track-workers (lambda (_s ev) (push ev seen))))
            (let ((prompt (romacs-agent--agy-input session "check states" 42)))
              (romacs-agent--line session prompt)
              (echo)
              (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-k" "name" "invoke_subagent"
                      "status" "completed"
                      "args" (romacs-mcp--object "Role" "Killable" "TypeName" "self" "Prompt" "K")
                      "rawOutput" (romacs-mcp--object "conversationId" "child-k"))
              (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-no-inbox" "name" "invoke_subagent"
                      "status" "completed"
                      "args" (romacs-mcp--object "Role" "NoInbox" "TypeName" "self" "Prompt" "N")
                      "rawOutput" (romacs-mcp--object "conversationId" "child-no-inbox"))
              (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-sym" "name" "invoke_subagent"
                      "status" "completed"
                      "args" (romacs-mcp--object "Role" "Symlinked" "TypeName" "self" "Prompt" "S")
                      "rawOutput" (romacs-mcp--object "conversationId" "child-sym"))
              (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-amb" "name" "invoke_subagent"
                      "status" "completed"
                      "args" (romacs-mcp--object "Role" "Dup" "TypeName" "self" "Prompt" "D"))
              (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-big" "name" "invoke_subagent"
                      "status" "completed"
                      "args" (romacs-mcp--object "Role" "Big" "TypeName" "self" "Prompt" "G")
                      "rawOutput" (romacs-mcp--object "conversationId" "child-big"))
              (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-bad" "name" "invoke_subagent"
                      "status" "completed"
                      "args" (romacs-mcp--object "Role" "Corrupt" "TypeName" "self" "Prompt" "C")
                      "rawOutput" (romacs-mcp--object "conversationId" "child-bad"))
              ;; Use antigravity-acp path layout for parity coverage.
              (romacs-agent-agy-tests--write-subagent
               agy-home "antigravity-acp" root-sid "child-k" "Killable" "SUBAGENT_STATE_KILLED")
              (romacs-agent-agy-tests--write-subagent
               agy-home "antigravity-acp" root-sid "child-no-inbox" "NoInbox")
              (romacs-agent-agy-tests--write-subagent
               agy-home "antigravity-acp" root-sid "child-sym" "Symlinked")
              (romacs-agent-agy-tests--write-subagent agy-home "antigravity-acp" root-sid "dup-1" "Dup")
              (romacs-agent-agy-tests--write-subagent agy-home "antigravity-acp" root-sid "dup-2" "Dup")
              (romacs-agent-agy-tests--write-subagent agy-home "antigravity-acp" root-sid "child-big" "Big")
              (romacs-agent-agy-tests--write-subagent agy-home "antigravity-acp" root-sid "child-bad" "Corrupt")
              (romacs-agent-agy-tests--write-msg
               agy-home "antigravity-acp" root-sid "r-ni" "child-no-inbox" root-sid "2026-12-01T09:14:10Z")
              (romacs-agent-agy-tests--write-msg
               agy-home "antigravity-acp" root-sid "r-dup" "dup-1" root-sid "2026-12-01T09:14:10Z")
              (romacs-agent-agy-tests--write-msg
               agy-home "antigravity-acp" root-sid "r-sym" "child-sym" root-sid "2026-12-01T09:14:10Z")
              (romacs-agent-agy-tests--write-msg
               agy-home "antigravity-acp" root-sid "r-bad" "child-bad" root-sid "2026-12-01T09:14:10Z")
              ;; Large (> 1048576 bytes) reply in parent inbox is read and completes normally.
              (let ((big-path (expand-file-name
                               (format "antigravity-acp/brain/%s/.system_generated/messages/r-big.json" root-sid)
                               agy-home)))
                (let ((coding-system-for-write 'utf-8))
                  (write-region (format "{\"sender\":\"child-big\",\"timestamp\":\"2026-12-01T09:14:10Z\",\"pad\":\"%s\"}"
                                        (make-string 1048576 ?a))
                                nil big-path nil 'silent)))
              ;; Corrupt JSON in child-bad's inbox must fail closed and leave sa-bad running.
              (let ((bad-path (expand-file-name
                               "antigravity-acp/brain/child-bad/.system_generated/messages/corrupt.json"
                               agy-home)))
                (make-directory (file-name-directory bad-path) t)
                (write-region "{not-json" nil bad-path nil 'silent))
              ;; Symlink inside child-sym's inbox must fail closed and leave sa-sym running.
              (let ((sym-target (make-temp-file "romacs-agy-sym-"))
                    (sym-dir (expand-file-name "antigravity-acp/brain/child-sym/.system_generated/messages" agy-home)))
                (make-directory sym-dir t)
                (make-symbolic-link sym-target (expand-file-name "m.json" sym-dir))
                (unwind-protect
                    (progn
                      (setq seen nil)
                      (update "sessionUpdate" "usage_update" "used" 500 "size" 1048576)
                      (should (cl-find-if (lambda (e) (and (eq (plist-get e :type) 'task)
                                                           (equal (plist-get e :id) "sa-k")
                                                           (eq (plist-get e :state) 'stopped)))
                                          seen))
                      (should (equal (plist-get (gethash "sa-k" (romacs-agent-subagents session)) :state) "cancelled"))
                      (should (equal (plist-get (gethash "sa-no-inbox" (romacs-agent-subagents session)) :state) "completed"))
                      (should (equal (plist-get (gethash "sa-sym" (romacs-agent-subagents session)) :state) "running"))
                      (should (equal (plist-get (gethash "sa-amb" (romacs-agent-subagents session)) :state) "running"))
                      (should (equal (plist-get (gethash "sa-big" (romacs-agent-subagents session)) :state) "completed"))
                      (should (equal (plist-get (gethash "sa-bad" (romacs-agent-subagents session)) :state) "running")))
                  (delete-file sym-target))))))
      (delete-directory agy-home t))))

(ert-deftest romacs-agent-agy-replay-never-reads-brain-disk ()
  (require 'romacs-agent-ui)
  (let ((agy-home (make-temp-file "romacs-agy-replay-" t))
        (root-sid "44444444-4444-4444-8444-444444444444"))
    (unwind-protect
        (progn
          (romacs-agent-agy-tests--write-subagent
           agy-home "antigravity-cli" root-sid "child-r" "ReplayWorker" "SUBAGENT_STATE_KILLED")
          (let* ((romacs-agent--sessions (make-hash-table :test #'equal))
                 (usage (romacs-agent-agy-tests--json
                         (romacs-mcp--object
                          "jsonrpc" "2.0" "method" "session/update"
                          "params" (romacs-mcp--object
                                    "sessionId" root-sid
                                    "update" (romacs-mcp--object "sessionUpdate" "usage_update"
                                                                 "used" 200 "size" 1048576)))))
                 (replay-copy (romacs-agent--make
                               :id "r" :harness 'agy :provider "agy" :config-dir agy-home
                               :harness-session root-sid :state 'running :caught-up t
                               :driver-state '(:initialized t :session "44444444-4444-4444-8444-444444444444"
                                               :prompt "session/prompt:1"
                                               :subagents (("sa-r" "child-r" "ReplayWorker" "session/prompt:1")))))
                 (uncaught (romacs-agent--make
                            :id "u" :harness 'agy :provider "agy" :config-dir agy-home
                            :harness-session root-sid :state 'running :caught-up nil
                            :driver-state '(:initialized t :session "44444444-4444-4444-8444-444444444444"
                                            :prompt "session/prompt:1"
                                            :subagents (("sa-r" "child-r" "ReplayWorker" "session/prompt:1"))))))
            (let* ((idle-replay (romacs-agent--make
                                 :id "ir" :harness 'agy :provider "agy" :config-dir agy-home
                                 :harness-session root-sid :state 'running :caught-up t
                                 :driver-state (list :initialized t :session root-sid)))
                   (idle-uncaught (romacs-agent--make
                                   :id "iu" :harness 'agy :provider "agy" :config-dir agy-home
                                   :harness-session root-sid :state 'running :caught-up nil
                                   :driver-state (list :initialized t :session root-sid)))
                   (prompt-in (romacs-agent-agy-tests--json
                               (romacs-mcp--object
                                "jsonrpc" "2.0" "id" "session/prompt:1" "method" "session/prompt"
                                "params" (romacs-mcp--object "sessionId" root-sid
                                                             "prompt" (vector (romacs-mcp--object "type" "text" "text" "hi"))))))
                   (resume-out (romacs-agent-agy-tests--json
                                (romacs-mcp--object
                                 "jsonrpc" "2.0" "id" "session/resume:1"
                                 "result" (romacs-mcp--object "sessionId" root-sid)))))
              (puthash "u" uncaught romacs-agent--sessions)
              (puthash "iu" idle-uncaught romacs-agent--sessions)
              (cl-letf (((symbol-function 'romacs-agent--agy-settled-subagents)
                         (lambda (&rest _) (ert-fail "Replay must never read AGY brain files")))
                        ((symbol-function 'romacs-agent--agy-existing-subagent-ids)
                         (lambda (&rest _) (ert-fail "Replay must never list AGY subagents"))))
                (should-not (plist-get (romacs-agent--agy-decode-context replay-copy 'out usage) :brain-scan))
                (should-not (plist-get (romacs-agent--agy-decode-context uncaught 'out usage) :brain-scan))
                (should-not (plist-get (romacs-agent--agy-decode-context idle-replay 'in prompt-in) :existing-subagent-ids))
                (should-not (plist-get (romacs-agent--agy-decode-context idle-uncaught 'in prompt-in) :existing-subagent-ids))
                (should-not (plist-get (romacs-agent--agy-decode-context idle-replay 'out resume-out) :existing-subagent-ids))
                (should-not (plist-get (romacs-agent--agy-decode-context idle-uncaught 'out resume-out) :existing-subagent-ids))
                (romacs-agent--record replay-copy (romacs-agent-agy-tests--json
                                                   (romacs-mcp--object "seq" 1 "out" usage)))
                (romacs-agent--record uncaught (romacs-agent-agy-tests--json
                                                (romacs-mcp--object "seq" 1 "out" usage)))
                (romacs-agent--record idle-replay (romacs-agent-agy-tests--json
                                                   (romacs-mcp--object "seq" 1 "in" prompt-in)))
                (romacs-agent--record idle-replay (romacs-agent-agy-tests--json
                                                   (romacs-mcp--object "seq" 2 "out" resume-out)))
                (romacs-agent--agy-caught-up idle-replay)
                (romacs-agent--agy-caught-up idle-uncaught)
                (should (equal (mapcar #'car (plist-get (romacs-agent-driver-state replay-copy) :subagents)) '("sa-r")))
                (should (equal (mapcar #'car (plist-get (romacs-agent-driver-state uncaught) :subagents)) '("sa-r")))
                (should-not (plist-get (romacs-agent-driver-state idle-replay) :seen-subagents))
                (should-not (plist-get (romacs-agent-driver-state idle-uncaught) :seen-subagents))))))
      (delete-directory agy-home t))))

(ert-deftest romacs-agent-agy-detached-reply-closes-on-usage-update ()
  (romacs-agent-agy-tests--with ()
    (let ((seen nil)
          (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "55555555-5555-4555-8555-555555555555"))
      (setq romacs-agent-event-functions (list (lambda (_s ev) (push ev seen))))
      (let ((prompt (romacs-agent--agy-input session "initial" 50)))
        (romacs-agent--line session prompt)
        (echo)
        (out "jsonrpc" "2.0" "id" (gethash "id" prompt) "result" (romacs-mcp--object "stopReason" "end_turn")))
      (should-not (plist-get (romacs-agent-driver-state session) :prompt))
      ;; Detached wake streams assistant text with :prompt nil, then usage_update closes it.
      (setq seen nil)
      (update "sessionUpdate" "agent_message_chunk"
              "content" (romacs-mcp--object "type" "text" "text" "Detached reply"))
      (should (plist-get (romacs-agent-driver-state session) :msg-open))
      (update "sessionUpdate" "usage_update" "used" 900 "size" 1048576)
      (should-not (plist-get (romacs-agent-driver-state session) :msg-open))
      (should-not (plist-get (romacs-agent-driver-state session) :waiting-bg))
      (should (cl-find-if (lambda (e) (eq (plist-get e :type) 'message-end)) seen))
      ;; Open foreground tool during a detached wake defers closing on usage_update.
      (update "sessionUpdate" "agent_message_chunk"
              "content" (romacs-mcp--object "type" "text" "text" "With tool"))
      (setf (romacs-agent-driver-state session)
            (plist-put (copy-sequence (romacs-agent-driver-state session)) :open-tools '("fg-d")))
      (setq seen nil)
      (update "sessionUpdate" "usage_update" "used" 950 "size" 1048576)
      (should (plist-get (romacs-agent-driver-state session) :msg-open))
      (should-not (cl-find-if (lambda (e) (eq (plist-get e :type) 'message-end)) seen)))))

(ert-deftest romacs-agent-agy-brain-scans-only-on-usage-update-and-skips-unchanged-mtime ()
  (require 'romacs-agent-ui)
  (let ((agy-home (make-temp-file "romacs-agy-mtime-" t))
        (root-sid "66666666-6666-4666-8666-666666666666"))
    (unwind-protect
        (romacs-agent-agy-tests--with (:config-dir agy-home)
          (let ((romacs-agent-ui--children-timer 'coalesced)
                (scans 0)
                (json-reads 0)
                (orig-settled (symbol-function 'romacs-agent--agy-settled-subagents))
                (orig-read (symbol-function 'romacs-agent--agy-read-json))
                (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
            (echo)
            (out "jsonrpc" "2.0" "id" (gethash "id" start)
                 "result" (romacs-agent-agy-tests--session-result root-sid))
            (setq romacs-agent-event-functions (list #'romacs-agent-ui-track-workers))
            (romacs-agent-agy-tests--write-subagent agy-home "antigravity-cli" root-sid "child-m" "Scanner")
            (let ((prompt (romacs-agent--agy-input session "stream work" 60)))
              (romacs-agent--line session prompt)
              (echo)
              (update "sessionUpdate" "tool_call" "toolCallId" "sa-m" "name" "invoke_subagent"
                      "status" "in_progress"
                      "args" (romacs-mcp--object "Role" "Scanner" "TypeName" "self" "Prompt" "S"))
              (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-m" "name" "invoke_subagent"
                      "status" "completed"
                      "args" (romacs-mcp--object "Role" "Scanner" "TypeName" "self" "Prompt" "S")
                      "rawOutput" (romacs-mcp--object "conversationId" "child-m"))
              (cl-letf (((symbol-function 'romacs-agent--agy-settled-subagents)
                         (lambda (s st) (cl-incf scans) (funcall orig-settled s st)))
                        ((symbol-function 'romacs-agent--agy-read-json)
                         (lambda (f) (cl-incf json-reads) (funcall orig-read f))))
                ;; Streamed chunks and foreground tool updates trigger zero brain scans.
                (update "sessionUpdate" "agent_thought_chunk"
                        "content" (romacs-mcp--object "type" "text" "text" "Thinking"))
                (update "sessionUpdate" "agent_message_chunk"
                        "content" (romacs-mcp--object "type" "text" "text" "Streaming."))
                (update "sessionUpdate" "tool_call" "toolCallId" "fg-m" "name" "read_file"
                        "status" "in_progress" "args" (romacs-mcp--object "Path" "/tmp/x"))
                (update "sessionUpdate" "tool_call_update" "toolCallId" "fg-m" "name" "read_file"
                        "status" "completed")
                (should (= scans 0))
                (should (= json-reads 0))
                ;; First usage_update scans brain and caches directory/child mtimes.
                (update "sessionUpdate" "usage_update" "used" 500 "size" 1048576)
                (should (= scans 1))
                (should (> json-reads 0))
                ;; Second usage_update with unchanged mtimes skips all JSON reads.
                (let ((reads-after-first json-reads))
                  (update "sessionUpdate" "usage_update" "used" 520 "size" 1048576)
                  (should (= scans 2))
                  (should (= json-reads reads-after-first)))))))
      (delete-directory agy-home t))))

(ert-deftest romacs-agent-agy-reused-role-ignores-previous-turn-subagent ()
  (require 'romacs-agent-ui)
  (let ((agy-home (make-temp-file "romacs-agy-role-" t))
        (root-sid "77777777-7777-4777-8777-777777777777"))
    (unwind-protect
        (romacs-agent-agy-tests--with (:config-dir agy-home)
          (let ((romacs-agent-ui--children-timer 'coalesced)
                (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
            (echo)
            (out "jsonrpc" "2.0" "id" (gethash "id" start)
                 "result" (romacs-agent-agy-tests--session-result root-sid))
            (setq romacs-agent-event-functions (list #'romacs-agent-ui-track-workers))
            ;; Turn 1: Worker launches and finishes; child-old record + reply stay on disk.
            (let ((p1 (romacs-agent--agy-input session "turn one" 70)))
              (romacs-agent--line session p1)
              (echo)
              (update "sessionUpdate" "tool_call" "toolCallId" "sa-old" "name" "invoke_subagent"
                      "status" "in_progress"
                      "args" (romacs-mcp--object "Role" "Worker" "TypeName" "self" "Prompt" "Old"))
              (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-old" "name" "invoke_subagent"
                      "status" "completed"
                      "args" (romacs-mcp--object "Role" "Worker" "TypeName" "self" "Prompt" "Old"))
              (romacs-agent-agy-tests--write-subagent agy-home "antigravity-cli" root-sid "child-old" "Worker")
              (romacs-agent-agy-tests--write-msg
               agy-home "antigravity-cli" root-sid "old-reply" "child-old" root-sid "2026-12-01T09:10:00Z")
              (out "jsonrpc" "2.0" "id" (gethash "id" p1) "result" (romacs-mcp--object "stopReason" "end_turn"))
              (should (member "child-old" (plist-get (romacs-agent-driver-state session) :seen-subagents))))
            ;; Turn 2: Reuses Role "Worker" without conversationId.
            (let ((p2 (romacs-agent--agy-input session "turn two" 71)))
              (romacs-agent--line session p2)
              (echo)
              (update "sessionUpdate" "tool_call" "toolCallId" "sa-new" "name" "invoke_subagent"
                      "status" "in_progress"
                      "args" (romacs-mcp--object "Role" "Worker" "TypeName" "self" "Prompt" "New"))
              (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-new" "name" "invoke_subagent"
                      "status" "completed"
                      "args" (romacs-mcp--object "Role" "Worker" "TypeName" "self" "Prompt" "New"))
              (update "sessionUpdate" "agent_message_chunk"
                      "content" (romacs-mcp--object "type" "text" "text" "Running new worker."))
              ;; Repro A: before child-new.json exists, child-old must not settle sa-new.
              (update "sessionUpdate" "usage_update" "used" 700 "size" 1048576)
              (should (equal (plist-get (gethash "sa-new" (romacs-agent-subagents session)) :state) "running"))
              (should (romacs-agent--background-waiting-p session))
              (should (equal (mapcar #'car (plist-get (romacs-agent-driver-state session) :subagents)) '("sa-new")))
              ;; Repro B: once child-new.json + reply exist, sa-new uniquely matches child-new and completes.
              (romacs-agent-agy-tests--write-subagent agy-home "antigravity-cli" root-sid "child-new" "Worker")
              (romacs-agent-agy-tests--write-msg
               agy-home "antigravity-cli" "child-new" "new-launch" root-sid "child-new" "2026-12-01T09:15:00Z")
              (romacs-agent-agy-tests--write-msg
               agy-home "antigravity-cli" root-sid "new-reply" "child-new" root-sid "2026-12-01T09:15:05Z")
              (update "sessionUpdate" "usage_update" "used" 750 "size" 1048576)
              (should (equal (plist-get (gethash "sa-new" (romacs-agent-subagents session)) :state) "completed"))
              (should-not (plist-get (romacs-agent-driver-state session) :subagents)))))
      (delete-directory agy-home t))))

(ert-deftest romacs-agent-agy-late-superseded-response-after-steer-done-emits-no-second-done ()
  (romacs-agent-agy-tests--with ()
    (let ((seen nil)
          (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "88888888-8888-4888-8888-888888888888"))
      (setq romacs-agent-event-functions (list (lambda (_s ev) (push ev seen))))
      (let ((p1 (romacs-agent--agy-input session "first" 80))
            (p2 (romacs-agent--agy-input session "steer" 81)))
        (romacs-agent--line session p1)
        (echo)
        (romacs-agent--line session p2)
        (echo)
        (should (member (gethash "id" p1) (plist-get (romacs-agent-driver-state session) :superseded-prompts)))
        ;; Steered prompt p2 finishes first.
        (setq seen nil)
        (out "jsonrpc" "2.0" "id" (gethash "id" p2) "result" (romacs-mcp--object "stopReason" "end_turn"))
        (should (= 1 (cl-count-if (lambda (e) (eq (plist-get e :type) 'done)) seen)))
        (should (eq (romacs-agent-state session) 'idle))
        ;; Late cancelled response for superseded p1 must emit no second done event.
        (setq seen nil)
        (out "jsonrpc" "2.0" "id" (gethash "id" p1) "result" (romacs-mcp--object "stopReason" "cancelled"))
        (should-not (cl-find-if (lambda (e) (eq (plist-get e :type) 'done)) seen))
        (should (eq (romacs-agent-state session) 'idle))
        (should-not (member (gethash "id" p1) (plist-get (romacs-agent-driver-state session) :superseded-prompts)))))))

(ert-deftest romacs-agent-agy-child-file-before-tool-call-still-matches-by-role ()
  (require 'romacs-agent-ui)
  (let ((agy-home (make-temp-file "romacs-agy-early-file-" t))
        (root-sid "99999999-9999-4999-8999-999999999999"))
    (unwind-protect
        (romacs-agent-agy-tests--with (:config-dir agy-home)
          (let ((romacs-agent-ui--children-timer 'coalesced)
                (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
            (echo)
            (out "jsonrpc" "2.0" "id" (gethash "id" start)
                 "result" (romacs-agent-agy-tests--session-result root-sid))
            (setq romacs-agent-event-functions (list #'romacs-agent-ui-track-workers))
            (let ((prompt (romacs-agent--agy-input session "spawn worker" 90)))
              (romacs-agent--line session prompt)
              (echo)
              ;; Child record hits disk BEFORE tool_call is decoded; no conversationId on wire.
              (romacs-agent-agy-tests--write-subagent agy-home "antigravity-cli" root-sid "child-new" "Worker")
              (update "sessionUpdate" "tool_call" "toolCallId" "sa-new" "name" "invoke_subagent"
                      "status" "in_progress"
                      "args" (romacs-mcp--object "Role" "Worker" "TypeName" "self" "Prompt" "New"))
              (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-new" "name" "invoke_subagent"
                      "status" "completed"
                      "args" (romacs-mcp--object "Role" "Worker" "TypeName" "self" "Prompt" "New"))
              (should-not (member "child-new" (plist-get (romacs-agent-driver-state session) :seen-subagents)))
              (romacs-agent-agy-tests--write-msg
               agy-home "antigravity-cli" root-sid "reply-new" "child-new" root-sid "2026-12-01T09:20:00Z")
              (update "sessionUpdate" "usage_update" "used" 500 "size" 1048576)
              (should (equal (plist-get (gethash "sa-new" (romacs-agent-subagents session)) :state) "completed"))
              (should-not (plist-get (romacs-agent-driver-state session) :subagents)))))
      (delete-directory agy-home t))))

(ert-deftest romacs-agent-agy-completed-first-after-restart-ignores-old-role-record ()
  (require 'romacs-agent-ui)
  (let ((agy-home (make-temp-file "romacs-agy-restart-role-" t))
        (root-sid "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"))
    (unwind-protect
        (progn
          ;; Prior-turn Worker record and reply already sit on disk before restart/resume.
          (romacs-agent-agy-tests--write-subagent agy-home "antigravity-cli" root-sid "child-old" "Worker")
          (romacs-agent-agy-tests--write-msg
           agy-home "antigravity-cli" root-sid "old-reply" "child-old" root-sid "2026-12-01T09:00:00Z")
          (romacs-agent-agy-tests--with (:config-dir agy-home)
            (let ((romacs-agent-ui--children-timer 'coalesced)
                  (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
              (echo)
              (out "jsonrpc" "2.0" "id" (gethash "id" start)
                   "result" (romacs-agent-agy-tests--session-result root-sid))
              (setq romacs-agent-event-functions (list #'romacs-agent-ui-track-workers))
              (should (member "child-old" (plist-get (romacs-agent-driver-state session) :seen-subagents)))
              (let ((prompt (romacs-agent--agy-input session "resumed turn" 91)))
                (romacs-agent--line session prompt)
                (echo)
                ;; Completed-first invoke_subagent without prior in_progress or conversationId.
                (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-new" "name" "invoke_subagent"
                        "status" "completed"
                        "args" (romacs-mcp--object "Role" "Worker" "TypeName" "self" "Prompt" "New"))
                (update "sessionUpdate" "usage_update" "used" 600 "size" 1048576)
                (should (equal (plist-get (gethash "sa-new" (romacs-agent-subagents session)) :state) "running"))
                (should (equal (mapcar #'car (plist-get (romacs-agent-driver-state session) :subagents)) '("sa-new")))
                ;; Once child-new appears and replies, sa-new uniquely matches it and completes.
                (romacs-agent-agy-tests--write-subagent agy-home "antigravity-cli" root-sid "child-new" "Worker")
                (romacs-agent-agy-tests--write-msg
                 agy-home "antigravity-cli" "child-new" "new-launch" root-sid "child-new" "2026-12-01T09:25:00Z")
                (romacs-agent-agy-tests--write-msg
                 agy-home "antigravity-cli" root-sid "new-reply" "child-new" root-sid "2026-12-01T09:25:05Z")
                (update "sessionUpdate" "usage_update" "used" 650 "size" 1048576)
                (should (equal (plist-get (gethash "sa-new" (romacs-agent-subagents session)) :state) "completed"))
                (should-not (plist-get (romacs-agent-driver-state session) :subagents))))))
      (delete-directory agy-home t))))

(ert-deftest romacs-agent-agy-newly-bound-conv-id-clears-brain-stamp ()
  (require 'romacs-agent-ui)
  (let ((agy-home (make-temp-file "romacs-agy-stamp-" t))
        (root-sid "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"))
    (unwind-protect
        (romacs-agent-agy-tests--with (:config-dir agy-home)
          (let ((romacs-agent-ui--children-timer 'coalesced)
                (json-reads 0)
                (orig-read (symbol-function 'romacs-agent--agy-read-json))
                (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
            (echo)
            (out "jsonrpc" "2.0" "id" (gethash "id" start)
                 "result" (romacs-agent-agy-tests--session-result root-sid))
            (setq romacs-agent-event-functions (list #'romacs-agent-ui-track-workers))
            (let ((prompt (romacs-agent--agy-input session "bind child" 92)))
              (romacs-agent--line session prompt)
              (echo)
              (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-b" "name" "invoke_subagent"
                      "status" "completed"
                      "args" (romacs-mcp--object "Role" "Binder" "TypeName" "self" "Prompt" "B"))
              (romacs-agent-agy-tests--write-subagent agy-home "antigravity-cli" root-sid "child-b" "Binder")
              ;; First scan binds child-b via role fallback and leaves :brain-stamp nil.
              (update "sessionUpdate" "usage_update" "used" 700 "size" 1048576)
              (let ((entry (car (plist-get (romacs-agent-driver-state session) :subagents))))
                (should (equal (nth 1 entry) "child-b")))
              (should-not (plist-get (romacs-agent-driver-state session) :brain-stamp))
              ;; Second scan takes a fresh pre-read stamp including child-b.
              (update "sessionUpdate" "usage_update" "used" 710 "size" 1048576)
              (should (plist-get (romacs-agent-driver-state session) :brain-stamp))
              ;; Third scan with unchanged mtimes skips all JSON reads.
              (cl-letf (((symbol-function 'romacs-agent--agy-read-json)
                         (lambda (f) (cl-incf json-reads) (funcall orig-read f))))
                (update "sessionUpdate" "usage_update" "used" 720 "size" 1048576)
                (should (= json-reads 0)))
              ;; Reply arrives -> next usage_update settles sa-b.
              (romacs-agent-agy-tests--write-msg
               agy-home "antigravity-cli" root-sid "reply-b" "child-b" root-sid "2026-12-01T09:30:00Z")
              (update "sessionUpdate" "usage_update" "used" 730 "size" 1048576)
              (should (equal (plist-get (gethash "sa-b" (romacs-agent-subagents session)) :state) "completed"))
              (should-not (plist-get (romacs-agent-driver-state session) :subagents)))))
      (delete-directory agy-home t))))

(ert-deftest romacs-agent-agy-usage-spawn-failure-cleans-buffers-and-calls-back ()
  (let* ((before (buffer-list))
         (romacs-agent-agy-program "/nonexistent/romacs-agy-missing-bin")
         (calls 0)
         (got nil)
         (proc (romacs-agent--agy-usage
                nil (lambda (report &optional why)
                      (cl-incf calls)
                      (setq got (list report why))))))
    (should-not proc)
    (should (= calls 1))
    (should-not (car got))
    (should (stringp (cadr got)))
    (should-not (string-empty-p (cadr got)))
    (should-not (cl-set-difference (buffer-list) before))))

(ert-deftest romacs-agent-agy-usage-env-never-opens-a-browser ()
  "The usage check's environment unsets the display and desktop and any
inherited browser, for either profile home, so a sign-in miss cannot open
a page through `xdg-open' or `gio open'."
  (let ((process-environment (append '("BROWSER=firefox" "NO_BROWSER=0" "DISPLAY=:0"
                                       "WAYLAND_DISPLAY=wayland-1" "XDG_CURRENT_DESKTOP=GNOME"
                                       "DESKTOP_SESSION=gnome" "KDE_FULL_SESSION=true" "DE=gnome" "PATH=/usr/bin")
                                     process-environment)))
    (dolist (env (list (romacs-agent--agy-usage-env nil)
                       (romacs-agent--agy-usage-env "/tmp/agy-other" "/tmp/agy-usage-home")))
      (should (equal (cl-remove-if-not (lambda (e) (string-match-p "\\`\\(BROWSER\\|NO_BROWSER\\)=" e)) env)
                     '("BROWSER=false" "NO_BROWSER=1")))
      (should (member "AGY_CLI_DISABLE_AUTO_UPDATE=true" env))
      ;; Bare names unset them in the child; a removed DISPLAY would return.
      (dolist (var '("DISPLAY" "WAYLAND_DISPLAY" "DE" "XDG_CURRENT_DESKTOP" "DESKTOP_SESSION"
                     "GNOME_DESKTOP_SESSION_ID" "KDE_FULL_SESSION"))
        (should (member var env))
        (should-not (cl-find-if (lambda (e) (string-prefix-p (concat var "=") e)) env)))
      (should (member "PATH=/usr/bin" env)))))

(ert-deftest romacs-agent-agy-usage-sign-in-prompt-reports-not-signed-in ()
  "An `agy' that waits on stdin for a sign-in gets its end at once and
reports not signed in, run without a display and with a failing browser."
  (let* ((dir (make-temp-file "romacs-agy-usage-guard-" t))
         (romacs-agent-agy-program (expand-file-name "agy" dir))
         (seen (expand-file-name "env" dir))
         (process-environment (append '("BROWSER=firefox" "DISPLAY=:0") process-environment))
         (got nil))
    (unwind-protect
        (progn
          (with-temp-file romacs-agent-agy-program
            (insert "#!/bin/sh\necho \"$BROWSER|$NO_BROWSER|${DISPLAY-unset}\" > " seen "\n"
                    "cat >/dev/null\necho 'Error: Please sign in to view account usage.' >&2\nexit 1\n"))
          (set-file-modes romacs-agent-agy-program #o755)
          (romacs-agent--agy-usage nil (lambda (report &optional why) (setq got (list report why))))
          (let ((deadline (+ (float-time) 5)))
            (while (and (not got) (< (float-time) deadline))
              (accept-process-output nil 0.05)))
          (should (equal got '(nil "not signed in")))
          (should (equal (with-temp-buffer (insert-file-contents seen) (string-trim (buffer-string)))
                         "false|1|unset")))
      (delete-directory dir t))))

(ert-deftest romacs-agent-agy-steer-before-tool-call-does-not-mark-child-seen ()
  (require 'romacs-agent-ui)
  (let ((agy-home (make-temp-file "romacs-agy-steer-race-" t))
        (root-sid "cccccccc-cccc-4ccc-8ccc-cccccccccccc"))
    (unwind-protect
        (romacs-agent-agy-tests--with (:config-dir agy-home)
          (let ((romacs-agent-ui--children-timer 'coalesced)
                (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
            (echo)
            (out "jsonrpc" "2.0" "id" (gethash "id" start)
                 "result" (romacs-agent-agy-tests--session-result root-sid))
            (setq romacs-agent-event-functions (list #'romacs-agent-ui-track-workers))
            (let ((p1 (romacs-agent--agy-input session "initial turn" 93)))
              (romacs-agent--line session p1)
              (echo))
            ;; Child record hits disk BEFORE invoke_subagent tool_call decodes; user steers meanwhile.
            (romacs-agent-agy-tests--write-subagent agy-home "antigravity-cli" root-sid "child-new" "Worker")
            (let ((p2 (romacs-agent--agy-input session "steer note" 94)))
              (romacs-agent--line session p2)
              (echo))
            (should-not (member "child-new" (plist-get (romacs-agent-driver-state session) :seen-subagents)))
            (update "sessionUpdate" "tool_call" "toolCallId" "sa-new" "name" "invoke_subagent"
                    "status" "in_progress"
                    "args" (romacs-mcp--object "Role" "Worker" "TypeName" "self" "Prompt" "New"))
            (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-new" "name" "invoke_subagent"
                    "status" "completed"
                    "args" (romacs-mcp--object "Role" "Worker" "TypeName" "self" "Prompt" "New"))
            (romacs-agent-agy-tests--write-msg
             agy-home "antigravity-cli" root-sid "reply-new" "child-new" root-sid "2026-12-01T09:35:00Z")
            (update "sessionUpdate" "usage_update" "used" 500 "size" 1048576)
            (should (equal (plist-get (gethash "sa-new" (romacs-agent-subagents session)) :state) "completed"))
            (should-not (plist-get (romacs-agent-driver-state session) :subagents))))
      (delete-directory agy-home t))))

(ert-deftest romacs-agent-agy-caught-up-snapshots-after-full-replay-not-kept-mid-turn ()
  (require 'romacs-agent-ui)
  (let ((agy-home (make-temp-file "romacs-agy-caught-up-" t))
        (root-sid "dddddddd-dddd-4ddd-8ddd-dddddddddddd"))
    (unwind-protect
        (progn
          (romacs-agent-agy-tests--write-subagent agy-home "antigravity-cli" root-sid "child-old" "Worker")
          (romacs-agent-agy-tests--write-msg
           agy-home "antigravity-cli" root-sid "old-reply" "child-old" root-sid "2026-12-01T09:00:00Z")
          ;; Part A: full replay mid-turn without kept image seeds :seen-subagents on catch-up.
          (romacs-agent-agy-tests--with
              (:config-dir agy-home :harness-session root-sid :state 'running :caught-up nil
               :driver-state (list :initialized t :session root-sid :prompt "session/prompt:1"))
            (let ((romacs-agent-ui--children-timer 'coalesced))
              (setf (romacs-agent-caught-up session) t)
              (romacs-agent--run-hook 'romacs-agent-caught-up-functions session)
              (should (member "child-old" (plist-get (romacs-agent-driver-state session) :seen-subagents)))
              (should (plist-get (romacs-agent-driver-state session) :seen-seeded))
              (setq romacs-agent-event-functions (list #'romacs-agent-ui-track-workers))
              (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-new" "name" "invoke_subagent"
                      "status" "completed"
                      "args" (romacs-mcp--object "Role" "Worker" "TypeName" "self" "Prompt" "New"))
              (update "sessionUpdate" "usage_update" "used" 600 "size" 1048576)
              (should (equal (plist-get (gethash "sa-new" (romacs-agent-subagents session)) :state) "running"))
              (should (equal (mapcar #'car (plist-get (romacs-agent-driver-state session) :subagents)) '("sa-new")))
              ;; Part B: kept-image mid-turn catch-up must not mark untracked child-inflight seen.
              (romacs-agent-agy-tests--write-subagent agy-home "antigravity-cli" root-sid "child-inflight" "Worker")
              (let ((kept (romacs-agent--make
                           :id "kept" :harness 'agy :provider "agy" :config-dir agy-home
                           :harness-session root-sid :state 'running :caught-up t
                           :driver-state (list :initialized t :session root-sid
                                               :prompt "session/prompt:2"
                                               :seen-seeded t
                                               :seen-subagents '("child-old")))))
                (puthash "kept" kept romacs-agent--sessions)
                (romacs-agent--run-hook 'romacs-agent-caught-up-functions kept)
                (should (equal (plist-get (romacs-agent-driver-state kept) :seen-subagents) '("child-old")))))))
      (delete-directory agy-home t))))

(ert-deftest romacs-agent-agy-nonzero-shell-exit-code-marks-tool-failed ()
  (romacs-agent-agy-tests--with ()
    (let ((seen nil)
          (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "12121212-1212-4121-8121-121212121212"))
      (setq romacs-agent-event-functions (list (lambda (_s ev) (push ev seen))))
      (update "sessionUpdate" "tool_call" "toolCallId" "sh-1" "name" "run_command" "status" "in_progress"
              "args" (romacs-mcp--object "CommandLine" "false"))
      (update "sessionUpdate" "tool_call_update" "toolCallId" "sh-1" "name" "run_command" "status" "completed"
              "rawOutput" (romacs-mcp--object "output" "boom" "exitCode" 1))
      (update "sessionUpdate" "tool_call_update" "toolCallId" "sh-2" "name" "run_command" "status" "completed"
              "rawOutput" (romacs-mcp--object "output" "err" "exit_code" 2))
      (update "sessionUpdate" "tool_call_update" "toolCallId" "sh-ok" "name" "run_command" "status" "completed"
              "rawOutput" (romacs-mcp--object "output" "ok" "exitCode" 0))
      (let ((ev1 (cl-find-if (lambda (e) (and (eq (plist-get e :type) 'tool) (equal (plist-get e :id) "sh-1")
                                              (not (eq (plist-get e :state) 'started)))) seen))
            (ev2 (cl-find-if (lambda (e) (and (eq (plist-get e :type) 'tool) (equal (plist-get e :id) "sh-2")
                                              (not (eq (plist-get e :state) 'started)))) seen))
            (ev-ok (cl-find-if (lambda (e) (and (eq (plist-get e :type) 'tool) (equal (plist-get e :id) "sh-ok")
                                                (not (eq (plist-get e :state) 'started)))) seen)))
        (should (eq (plist-get ev1 :state) 'failed))
        (should (eq (plist-get ev2 :state) 'failed))
        (should (eq (plist-get ev-ok :state) 'completed))))))

(ert-deftest romacs-agent-agy-system-idle-notice-settles-and-send-message-revives ()
  (require 'romacs-agent-ui)
  (let ((agy-home (make-temp-file "romacs-agy-idle-revive-" t))
        (root-sid "13131313-1313-4131-8131-131313131313"))
    (unwind-protect
        (romacs-agent-agy-tests--with (:config-dir agy-home)
          (let ((romacs-agent-ui--children-timer 'coalesced)
                (seen nil)
                (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
            (echo)
            (out "jsonrpc" "2.0" "id" (gethash "id" start)
                 "result" (romacs-agent-agy-tests--session-result root-sid))
            (setq romacs-agent-event-functions
                  (list #'romacs-agent-ui-track-workers (lambda (_s ev) (push ev seen))))
            (let ((prompt (romacs-agent--agy-input session "run worker" 50)))
              (romacs-agent--line session prompt)
              (echo)
              (update "sessionUpdate" "tool_call" "toolCallId" "sa-idle" "name" "invoke_subagent"
                      "status" "in_progress"
                      "args" (romacs-mcp--object "Role" "Quiet Worker" "TypeName" "self" "Prompt" "Work"))
              (update "sessionUpdate" "tool_call_update" "toolCallId" "sa-idle" "name" "invoke_subagent"
                      "status" "completed"
                      "args" (romacs-mcp--object "Role" "Quiet Worker" "TypeName" "self" "Prompt" "Work")
                      "rawOutput" (romacs-mcp--object "conversationId" "child-idle"))
              (romacs-agent-agy-tests--write-subagent agy-home "antigravity-cli" root-sid "child-idle" "Quiet Worker")
              (romacs-agent-agy-tests--write-msg
               agy-home "antigravity-cli" "child-idle" "launch-1" root-sid "child-idle" "2026-12-06T01:00:00Z")
              ;; Child goes idle without send_message: system notice names it in sourceMetadata.conversationId.
              (romacs-agent-agy-tests--write-json
               (expand-file-name (format "antigravity-cli/brain/%s/.system_generated/messages/idle-1.json" root-sid)
                                 agy-home)
               (romacs-mcp--object
                "id" "idle-1" "sender" "system" "recipient" root-sid "timestamp" "2026-12-06T01:01:00Z"
                "sourceMetadata" (romacs-mcp--object "conversationId" "child-idle")))
              (update "sessionUpdate" "usage_update" "used" 400 "size" 1048576)
              (should (equal (plist-get (gethash "sa-idle" (romacs-agent-subagents session)) :state) "completed"))
              (should-not (plist-get (romacs-agent-driver-state session) :subagents))
              ;; Sending a follow-up message revives the retired subagent back to running with its title.
              (setq seen nil)
              (update "sessionUpdate" "tool_call" "toolCallId" "msg-revive" "name" "send_message"
                      "status" "in_progress"
                      "args" (romacs-mcp--object "Recipient" "child-idle" "Message" "Keep going"))
              (update "sessionUpdate" "tool_call_update" "toolCallId" "msg-revive" "name" "send_message"
                      "status" "completed"
                      "args" (romacs-mcp--object "Recipient" "child-idle" "Message" "Keep going"))
              (let ((msg-ev (cl-find-if (lambda (e) (and (eq (plist-get e :type) 'tool)
                                                         (equal (plist-get e :id) "msg-revive")
                                                         (eq (plist-get e :state) 'started))) seen)))
                (should (equal (gethash "recipient_title" (plist-get msg-ev :input)) "Quiet Worker")))
              (should (equal (plist-get (gethash "sa-idle" (romacs-agent-subagents session)) :state) "running"))
              (should (equal (plist-get (gethash "sa-idle" (romacs-agent-subagents session)) :activity) "Message sent"))
              (should (equal (mapcar #'car (plist-get (romacs-agent-driver-state session) :subagents)) '("sa-idle"))))))
      (delete-directory agy-home t))))

(ert-deftest romacs-agent-agy-refusal-json-quota-and-sqlite-error-step ()
  ;; stopReason "refusal" marks limit + error.
  (let* ((events (romacs-agent--agy-answer
                  '(:state (:prompt "session/prompt:1")) "session/prompt:1"
                  (romacs-agent-agy-tests--json
                   (romacs-mcp--object "jsonrpc" "2.0" "id" "session/prompt:1"
                                       "result" (romacs-mcp--object "stopReason" "refusal")))))
         (done (cl-find-if (lambda (e) (eq (plist-get e :type) 'done)) events)))
    (should done)
    (should (eq (plist-get done :limit) t))
    (should (eq (plist-get done :error) t)))
  ;; JSON quota reset timestamp and Go durations parse cleanly.
  (let* ((json-err "{\"error\":{\"code\":429,\"status\":\"RESOURCE_EXHAUSTED\",\"details\":[{\"reason\":\"QUOTA_EXHAUSTED\",\"metadata\":{\"quotaResetTimeStamp\":\"2026-12-06T08:00:00Z\",\"quotaResetDelay\":\"1h30m\"}}]}}")
         (parsed (romacs-agent--agy-parse-error-step json-err))
         (lim (plist-get parsed :limit))
         (rl (romacs-agent--agy-rate-limit-event lim "Google AI Ultra")))
    (should lim)
    (should (= (plist-get lim :resets) (float-time (parse-iso8601-time-string "2026-12-06T08:00:00Z"))))
    (should (= (plist-get lim :resets-in) 5400))
    (should rl)
    (should (= (plist-get (cdr (assoc "quota" (plist-get rl :windows))) :resets)
               (plist-get lim :resets))))
  (should (= (romacs-agent--agy-reset-seconds "{\"retryDelay\": \"45s\"}") 45))
  (should (= (romacs-agent--agy-duration-seconds "500ms") 0.5))
  (should (string-match-p "invalid thinking signature"
                          (plist-get (romacs-agent--agy-parse-error-step
                                      "messages.4.content.0.thinking.signature: Field required") :error)))
  (should (string-match-p "https://accounts.google.com/verify"
                          (plist-get (romacs-agent--agy-parse-error-step
                                      "{\"error\":{\"code\":403,\"status\":\"PERMISSION_DENIED\",\"details\":[{\"reason\":\"VALIDATION_REQUIRED\",\"metadata\":{\"validation_url\":\"https://accounts.google.com/verify\"}}]}}")
                                     :error)))
  ;; End-to-end live SQLite ERROR_MESSAGE step hidden behind stopReason "end_turn".
  (when (fboundp 'sqlite-open)
    (let* ((agy-home (make-temp-file "romacs-agy-db-" t))
           (root-sid "14141414-1414-4141-8141-141414141414")
           (db-path (expand-file-name (format "antigravity-cli/conversations/%s.db" root-sid) agy-home)))
      (make-directory (file-name-directory db-path) t)
      (let ((db (sqlite-open db-path)))
        (unwind-protect
            (progn
              (sqlite-execute db "CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, status INTEGER, step_payload BLOB)")
              (sqlite-execute db "INSERT INTO steps VALUES (1, 15, 3, 'ok')"))
          (sqlite-close db)))
      (unwind-protect
          (romacs-agent-agy-tests--with (:config-dir agy-home)
            (let ((seen nil)
                  (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
              (echo)
              (out "jsonrpc" "2.0" "id" (gethash "id" start)
                   "result" (romacs-agent-agy-tests--session-result root-sid))
              (setq romacs-agent-event-functions (list (lambda (_s ev) (push ev seen))))
              (let ((prompt (romacs-agent--agy-input session "hit quota" 60)))
                ;; Fast error written after :input (before inbound echo) is still caught by baseline.
                (let ((db (sqlite-open db-path)))
                  (unwind-protect
                      (sqlite-execute db "INSERT INTO steps VALUES (2, 17, 3, ?)"
                                      (list "{\"error\":{\"details\":[{\"reason\":\"QUOTA_EXHAUSTED\",\"metadata\":{\"retryDelay\":\"42s\",\"quotaResetDelay\":\"2h\"}}]}}"))
                    (sqlite-close db)))
                (romacs-agent--line session prompt)
                (echo)
                (should (= (plist-get (romacs-agent-driver-state session) :step-idx) 1))
                (out "jsonrpc" "2.0" "id" (gethash "id" prompt) "result" (romacs-mcp--object "stopReason" "end_turn"))
                (let ((done (cl-find-if (lambda (e) (eq (plist-get e :type) 'done)) seen))
                      (rl (cl-find-if (lambda (e) (eq (plist-get e :type) 'rate-limit)) seen)))
                  (should done)
                  (should (eq (plist-get done :limit) t))
                  (should (eq (plist-get done :error) t))
                  (should rl)
                  ;; Prefers quotaResetDelay (7200s) over earlier retryDelay (42s).
                  (should (= (plist-get (cdr (assoc "quota" (plist-get rl :windows))) :resets-in) 7200))))))
        (delete-directory agy-home t)))))

(ert-deftest romacs-agent-agy-mid-reply-steer-orders-after-first-answer ()
  (require 'romacs-agent-log)
  (romacs-agent-agy-tests--with ()
    (let ((seen nil)
          (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "15151515-1515-4151-8151-151515151515"))
      (setq romacs-agent-event-functions (list (lambda (_s ev) (push ev seen))))
      (let ((p1 (romacs-agent--agy-input session "first question" 70))
            (p2 (romacs-agent--agy-input session "steer note" 71)))
        (puthash "uuid" "steer-uuid-71" p2)
        (puthash "queued" "draft-71" p2)
        (romacs-agent--line session p1)
        (echo)
        ;; All agy steers skip optimistic composer drawing regardless of :msg-open timing;
        ;; unknown/remote harnesses return nil without signaling.
        (should (romacs-agent--steer-deferred-p session))
        (should-not (romacs-agent--steer-deferred-p (romacs-agent--make :id "rem" :harness 'remote-only)))
        (update "sessionUpdate" "agent_message_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Part 1 "))
        (with-temp-buffer
          (romacs-agent-log-mode)
          (setq romacs-agent-log--session session
                romacs-agent-log--end (point-min-marker)
                romacs-agent-log--input (point-min-marker))
          (set-marker-insertion-type romacs-agent-log--end t)
          (romacs-agent-log--draw-sent '(:draft-id "draft-71") nil t)
          (should-not romacs-agent-log--drawn-ahead)
          (should (string-empty-p (buffer-substring-no-properties (point-min) romacs-agent-log--end))))
        ;; Steer arrives mid-reply while :msg-open is active: deferred, not emitted yet.
        (setq seen nil)
        (romacs-agent--line session p2)
        (echo)
        (should-not (cl-find-if (lambda (e) (eq (plist-get e :type) 'input)) seen))
        (should (plist-get (romacs-agent-driver-state session) :msg-open))
        (should (= (length (plist-get (romacs-agent-driver-state session) :deferred-steers)) 1))
        ;; Rest of reply 1 still streams into reply 1, then usage_update closes reply 1 and releases steer.
        (update "sessionUpdate" "agent_message_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "end."))
        (update "sessionUpdate" "usage_update" "used" 500 "size" 1048576)
        ;; Even after usage_update clears :msg-open, a late submit callback still skips optimistic drawing.
        (should (romacs-agent--steer-deferred-p session))
        (let* ((ordered (nreverse seen))
               (tail-pos (cl-position-if (lambda (e) (and (eq (plist-get e :type) 'delta)
                                                          (equal (plist-get e :text) "end."))) ordered))
               (end-pos (cl-position-if (lambda (e) (eq (plist-get e :type) 'message-end)) ordered))
               (steer-pos (cl-position-if (lambda (e) (and (eq (plist-get e :type) 'input)
                                                           (equal (plist-get e :text) "steer note"))) ordered))
               (steer-ev (and steer-pos (nth steer-pos ordered))))
          (should (and tail-pos end-pos steer-pos (< tail-pos end-pos) (< end-pos steer-pos)))
          (should (equal (plist-get steer-ev :uuid) "steer-uuid-71"))
          (should (eq (plist-get steer-ev :steer) t)))
        (should-not (plist-get (romacs-agent-driver-state session) :deferred-steers))
        ;; Follow-up reply answers the steer cleanly.
        (update "sessionUpdate" "agent_message_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Handled steer."))
        (out "jsonrpc" "2.0" "id" (gethash "id" p2) "result" (romacs-mcp--object "stopReason" "end_turn"))
        (should (equal (romacs-agent-reply session) "Handled steer."))))))

(ert-deftest romacs-agent-agy-elicitation-interaction-and-update-steps ()
  (romacs-agent-agy-tests--with ()
    (let ((romacs-agent-approval-policy 'ask)
          (seen nil)
          (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "16161616-1616-4161-8161-161616161616"))
      (setq romacs-agent-event-functions (list (lambda (_s ev) (push ev seen))))
      ;; elicitation/create sorts q1, q2, q10 numerically and folds qN_other for single & multi-select.
      (let* ((props (romacs-mcp--object
                     "q10" (romacs-mcp--object "type" "array" "title" "Pick features"
                                               "items" (romacs-mcp--object "enum" ["Lint" "Tests"]))
                     "q10_other" (romacs-mcp--object "type" "string" "title" "Other")
                     "q2" (romacs-mcp--object "type" "string" "title" "Deploy target?" "enum" ["Prod" "Stage"])
                     "q1" (romacs-mcp--object "type" "string" "title" "Framework?"
                                              "oneOf" (vector (romacs-mcp--object "const" "elisp" "title" "Elisp")
                                                              (romacs-mcp--object "const" "rust" "title" "Rust")))
                     "q1_other" (romacs-mcp--object "type" "string" "title" "Other")))
             (params (romacs-mcp--object "mode" "form" "message" "3 questions"
                                         "requestedSchema" (romacs-mcp--object "type" "object" "properties" props))))
        (out "jsonrpc" "2.0" "id" "el-1" "method" "elicitation/create" "params" params)
        (let* ((ev (cl-find-if (lambda (e) (eq (plist-get e :type) 'approval)) seen))
               (qs (plist-get ev :questions))
               (handle (plist-get ev :request-id)))
          (should ev)
          (should (eq (plist-get ev :user) t))
          (should (equal (mapcar #'car qs) '("Framework?" "Deploy target?" "Pick features")))
          (should (equal (plist-get (cdr (nth 2 qs)) :multi) t))
          (let* ((reply (romacs-agent--agy-respond
                         session handle
                         (list :answers '(("Framework?" . "CustomLang")
                                          ("Deploy target?" . "Prod")
                                          ("Pick features" . "Lint, CustomCheck")))
                         nil))
                 (content (gethash "content" (gethash "result" reply))))
            (should (equal (gethash "action" (gethash "result" reply)) "accept"))
            (should (equal (gethash "q1_other" content) "CustomLang"))
            (should (equal (gethash "q2" content) "Prod"))
            (should (equal (gethash "q10" content) ["Lint"]))
            (should (equal (gethash "q10_other" content) "CustomCheck"))
            (setq seen nil)
            (romacs-agent--line session reply)
            (echo)
            (let ((ans (cl-find-if (lambda (e) (eq (plist-get e :type) 'answered)) seen)))
              (should (equal (plist-get ans :behavior) "allow"))
              (should (equal (gethash "Pick features" (plist-get ans :answers)) "Lint, CustomCheck"))))))
      ;; interaction_* permission request maps to :questions and resolves chosen optionId.
      (setq seen nil)
      (out "jsonrpc" "2.0" "id" "int-1" "method" "session/request_permission"
           "params" (romacs-mcp--object
                     "toolCall" (romacs-mcp--object "toolCallId" "interaction_42" "title" "Continue?")
                     "options" (vector (romacs-mcp--object "optionId" "opt_yes" "name" "Yes")
                                       (romacs-mcp--object "optionId" "opt_no" "name" "No"))))
      (let* ((ev (cl-find-if (lambda (e) (eq (plist-get e :type) 'approval)) seen))
             (handle (plist-get ev :request-id))
             (reply (romacs-agent--agy-respond session handle '(:answers (("Continue?" . "Yes"))) nil)))
        (should (equal (mapcar #'car (plist-get ev :questions)) '("Continue?")))
        (should (eq (plist-get (cdar (plist-get ev :questions)) :no-other) t))
        (should (equal (gethash "optionId" (gethash "outcome" (gethash "result" reply))) "opt_yes"))
        (romacs-agent--line session reply)
        (echo)
        (should-not (romacs-agent-asks session)))
      ;; Native title-only "Run update_steps" with rawInput.steps emits Plan status.
      (setq seen nil)
      (update "sessionUpdate" "tool_call" "toolCallId" "us-1" "title" "Run update_steps" "status" "in_progress"
              "rawInput" (romacs-mcp--object
                          "steps" (vector (romacs-mcp--object "title" "Inspect" "status" "done")
                                          (romacs-mcp--object "title" "Patch" "status" "in_progress"))))
      (let ((status (cl-find-if (lambda (e) (eq (plist-get e :type) 'status)) seen)))
        (should status)
        (should (string-match-p "Plan:.*Inspect.*Patch" (plist-get status :text)))))))

(ert-deftest romacs-agent-agy-disable-auto-update-and-usage-isolation ()
  (let ((romacs-agent-providers '(("agy" . "~/.gemini")
                                  ("agy-work" . "/tmp/agy-work")))
        (romacs-agent-agy-program "agy"))
    (let* ((s (romacs-agent--make :id "s1" :harness 'agy :provider "agy" :cwd "/tmp" :dir "/tmp"))
           (argv (romacs-agent--agy-argv s nil))
           (probe (romacs-agent--agy-models-probe '(:harness agy :program "agy" :arguments nil)))
           (env-default (romacs-agent--agy-usage-env nil)))
      (should (member "AGY_CLI_DISABLE_AUTO_UPDATE=true" argv))
      (should (member "AGY_CLI_DISABLE_AUTO_UPDATE=true" (plist-get probe :argv)))
      (should (member "AGY_CLI_DISABLE_AUTO_UPDATE=true" env-default))
      (should-not (cl-some (lambda (e) (string-prefix-p "SSH_CONNECTION=" e)) env-default)))
    ;; Non-default profile without an OAuth token refuses without spawning agy.
    (let ((empty-home (make-temp-file "romacs-agy-empty-" t))
          (called nil)
          (got nil))
      (unwind-protect
          (cl-letf (((symbol-function 'make-process)
                     (lambda (&rest _) (setq called t) (error "must not spawn"))))
            (should-not (romacs-agent--agy-usage empty-home (lambda (rep why) (setq got (list rep why)))))
            (should-not called)
            (should (equal got '(nil "not signed in"))))
        (delete-directory empty-home t)))
    ;; Non-default home with an OAuth token gets a private temp usage-home linking the token.
    (let* ((alt-home (make-temp-file "romacs-agy-alt-" t))
           (tok (expand-file-name "antigravity-acp/antigravity-oauth-token" alt-home)))
      (unwind-protect
          (progn
            (make-directory (file-name-directory tok) t)
            (write-region "secret" nil tok nil 'silent)
            (let* ((usage-home (romacs-agent--agy-usage-home alt-home))
                   (env-alt (romacs-agent--agy-usage-env alt-home usage-home)))
              (unwind-protect
                  (progn
                    (should (stringp usage-home))
                    (should (file-symlink-p
                             (expand-file-name ".gemini/antigravity-cli/antigravity-oauth-token" usage-home)))
                    (should (member (format "HOME=%s" usage-home) env-alt))
                    (should (member "AGY_ACP_FORCE_FILE_STORAGE=1" env-alt))
                    (should (cl-some (lambda (e) (string-prefix-p "SSH_CONNECTION=" e)) env-alt)))
                (when (and usage-home (file-directory-p usage-home))
                  (delete-directory usage-home t)))))
        (delete-directory alt-home t)))
    (should (equal (romacs-agent--agy-usage-failure 1 nil "Error: Please sign in to view account usage.")
                   "not signed in"))
    (should (equal (romacs-agent--agy-usage-failure 2 nil "unexpected argument \"usage\"")
                   "update agy to 1.5.22+ for usage"))))

(ert-deftest romacs-agent-agy-credentials-stamp-and-conversation-files ()
  (require 'romacs-agent-pools)
  (let* ((home (make-temp-file "romacs-agy-home-" t))
         (sid "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb")
         (s (romacs-agent--make :id "s-move" :harness 'agy :provider "agy"
                                :harness-session sid :config-dir home :cwd "/tmp" :dir "/tmp")))
    (unwind-protect
        (progn
          ;; Absent OAuth token yields nil credentials stamp.
          (should-not (romacs-agent--agy-credentials-stamp home))
          (let ((cli-tok (expand-file-name "antigravity-cli/antigravity-oauth-token" home))
                (acp-tok (expand-file-name "antigravity-acp/antigravity-oauth-token" home)))
            (make-directory (file-name-directory cli-tok) t)
            (make-directory (file-name-directory acp-tok) t)
            (write-region "t1" nil cli-tok nil 'silent)
            (set-file-times cli-tok '(26000 100))
            (let ((s1 (romacs-agent--agy-credentials-stamp home)))
              (should (romacs-agent--valid-stamp-p s1))
              (should (equal (car s1) (file-truename cli-tok)))
              ;; Newer ACP token replaces CLI stamp.
              (write-region "t2" nil acp-tok nil 'silent)
              (set-file-times acp-tok '(26000 200))
              (let ((s2 (romacs-agent--agy-credentials-stamp home)))
                (should (romacs-agent--valid-stamp-p s2))
                (should (equal (car s2) (file-truename acp-tok)))
                (should-not (romacs-agent--same-stamp-p s1 s2)))))
          ;; Conversation files include symlink-free SQLite db/wal and brain directory.
          (let ((db (expand-file-name (format "antigravity-cli/conversations/%s.db" sid) home))
                (wal (expand-file-name (format "antigravity-cli/conversations/%s.db-wal" sid) home))
                (shm (expand-file-name (format "antigravity-cli/conversations/%s.db-shm" sid) home))
                (brain (expand-file-name (format "antigravity-cli/brain/%s" sid) home)))
            (make-directory (file-name-directory db) t)
            (make-directory brain t)
            (write-region "db" nil db nil 'silent)
            (write-region "wal" nil wal nil 'silent)
            (make-symbolic-link db shm)
            (let ((files (romacs-agent--agy-conversation-files home s)))
              (should (equal (sort files #'string<)
                             (sort (list (format "antigravity-cli/conversations/%s.db" sid)
                                         (format "antigravity-cli/conversations/%s.db-wal" sid)
                                         (format "antigravity-cli/brain/%s" sid))
                                   #'string<))))))
      (delete-directory home t))))

(ert-deftest romacs-agent-agy-resume-seeds-resumable-subagents-without-phantoms ()
  (require 'romacs-agent-ui)
  (let ((agy-home (make-temp-file "romacs-agy-resumable-" t))
        (root-sid "cccccccc-cccc-4ccc-8ccc-cccccccccccc"))
    (unwind-protect
        (progn
          (romacs-agent-agy-tests--write-subagent agy-home "antigravity-cli" root-sid
                                                  "child-alive" "Researcher" "SUBAGENT_STATE_ALIVE")
          (romacs-agent-agy-tests--write-subagent agy-home "antigravity-cli" root-sid
                                                  "child-dead" "Dead" "SUBAGENT_STATE_KILLED")
          (romacs-agent-agy-tests--with (:config-dir agy-home :harness-session root-sid)
            (let ((romacs-agent-ui--children-timer 'coalesced)
                  (seen nil)
                  (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
              (should (equal (gethash "method" start) "session/resume"))
              (echo)
              (setq romacs-agent-event-functions
                    (list #'romacs-agent-ui-track-workers (lambda (_s ev) (push ev seen))))
              (out "jsonrpc" "2.0" "id" (gethash "id" start)
                   "result" (romacs-agent-agy-tests--session-result root-sid))
              ;; No phantom running subagents on resume, but alive child is seeded for revival.
              (should-not (plist-get (romacs-agent-driver-state session) :subagents))
              (should-not (romacs-agent-subagents session))
              (should (member "child-alive" (plist-get (romacs-agent-driver-state session) :seen-subagents)))
              (should (member "child-dead" (plist-get (romacs-agent-driver-state session) :seen-subagents)))
              (let ((retired (plist-get (romacs-agent-driver-state session) :retired-subagents)))
                (should (equal (mapcar #'cadr retired) '("child-alive")))
                (should (equal (nth 2 (car retired)) "Researcher")))
              ;; Native "Run send_message" start + ID-only completion revives child-alive.
              (let ((prompt (romacs-agent--agy-input session "follow up" 5)))
                (romacs-agent--line session prompt)
                (echo)
                (setq seen nil)
                (update "sessionUpdate" "tool_call" "toolCallId" "msg-1" "title" "Run send_message"
                        "status" "in_progress"
                        "rawInput" (romacs-mcp--object "Recipient" "child-alive" "Message" "ping"))
                ;; ID-only completion frame (no title, no rawInput) still revives via retained pending tool.
                (update "sessionUpdate" "tool_call_update" "toolCallId" "msg-1" "status" "completed")
                (let ((msg-ev (cl-find-if (lambda (e) (and (eq (plist-get e :type) 'tool)
                                                           (equal (plist-get e :id) "msg-1")
                                                           (eq (plist-get e :state) 'started)))
                                          seen)))
                  (should msg-ev)
                  (should (equal (gethash "recipient_title" (plist-get msg-ev :input)) "Researcher")))
                (should (equal (plist-get (gethash "child-alive" (romacs-agent-subagents session)) :state) "running"))
                (should-not (plist-get (romacs-agent-driver-state session) :pending-tools))
                ;; Native "Run manage_subagents" + ID-only completion removes killed subagent.
                (update "sessionUpdate" "tool_call" "toolCallId" "kill-1" "title" "Run manage_subagents"
                        "status" "in_progress"
                        "rawInput" (romacs-mcp--object "Action" "kill" "ConversationIds" (vector "child-alive")))
                (update "sessionUpdate" "tool_call_update" "toolCallId" "kill-1" "status" "completed")
                (should-not (plist-get (romacs-agent-driver-state session) :subagents))
                (should-not (plist-get (romacs-agent-driver-state session) :retired-subagents))))))
      (delete-directory agy-home t))))

(ert-deftest romacs-agent-agy-bg-tool-parks-waiting-and-dispatches-queued-wake ()
  (require 'romacs-agent-ui)
  (require 'romacs-agent-log)
  (require 'romacs-agent-composer)
  ;; Pure helper promotes candidates out of :open-tools into deduped :bg-tools without touching foreground tools.
  (should-not (romacs-agent--agy-promote-bg-tools '(:open-tools ("fg-1") :bg-tools ("bg-0"))))
  (let ((promo (romacs-agent--agy-promote-bg-tools
                '(:open-tools ("fg-1" "cmd-1" "sch-1")
                  :bg-candidates (("cmd-1" . "a") ("sch-1" . "b") ("bg-0" . "c"))
                  :bg-tools ("bg-0")))))
    (should (equal (plist-get promo :open-tools) '("fg-1")))
    (should-not (plist-get promo :bg-candidates))
    (should (equal (sort (copy-sequence (plist-get promo :bg-tools)) #'string<) '("bg-0" "cmd-1" "sch-1"))))
  (romacs-agent-agy-tests--with ()
    (let ((romacs-agent-ui--children-timer 'coalesced)
          (seen nil)
          (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "17171717-1717-4171-8171-171717171717"))
      (setq romacs-agent-event-functions
            (list #'romacs-agent-ui-track-workers (lambda (_s ev) (push ev seen))))
      (cl-letf (((symbol-function 'romacs-agent-store--file)
                 (lambda () (expand-file-name "no-store.sqlite" dir))))
        (let ((prompt (romacs-agent--agy-input session "start background build" 101)))
          (romacs-agent--line session prompt)
          (echo)
          ;; Backgrounded run_command stays in_progress while LLM resumes with thought, message, and usage_update.
          (update "sessionUpdate" "tool_call" "toolCallId" "cmd-1" "name" "run_command"
                  "status" "in_progress"
                  "args" (romacs-mcp--object "CommandLine" "sleep 30" "WaitMsBeforeAsync" 500))
          (should (equal (plist-get (romacs-agent-driver-state session) :open-tools) '("cmd-1")))
          (should (equal (plist-get (romacs-agent-driver-state session) :bg-candidates) '(("cmd-1" . "sleep 30"))))
          (update "sessionUpdate" "agent_thought_chunk"
                  "content" (romacs-mcp--object "type" "text" "text" "Command moved to background."))
          (should-not (plist-get (romacs-agent-driver-state session) :open-tools))
          (should-not (plist-get (romacs-agent-driver-state session) :bg-candidates))
          (should (equal (plist-get (romacs-agent-driver-state session) :bg-tools) '("cmd-1")))
          (update "sessionUpdate" "agent_message_chunk"
                  "content" (romacs-mcp--object "type" "text" "text" "Build running in background."))
          (setq seen nil)
          (update "sessionUpdate" "usage_update" "used" 1400 "size" 1048576)
          ;; Message closes, turn parks in background-waiting, UI switches to waiting, composer is non-busy.
          (should (cl-find-if (lambda (e) (eq (plist-get e :type) 'message-end)) seen))
          (should-not (plist-get (romacs-agent-driver-state session) :msg-open))
          (should (plist-get (romacs-agent-driver-state session) :waiting-bg))
          (should (romacs-agent--background-waiting-p session))
          (should (eq (romacs-agent-doing session) 'idle))
          (should (eq (romacs-agent-ui--state-key session) 'waiting))
          ;; The command in the background is a running worker, its row a line
          ;; of the chat's live view, titled by its command.
          (let ((row (romacs-agent-ui-worker session "cmd-1")))
            (should (equal (plist-get row :state) "running"))
            (should (equal (plist-get row :title) "sleep 30"))
            (should-not (plist-get row :hidden)))
          (romacs-agent-ui--summarize-children session)
          (should (romacs-agent-ui--workers-live-p session))
          (let ((lines (romacs-agent-log-activity-lines (romacs-agent-children-rows session) 80)))
            (should (string-match-p "Commands (1)" lines))
            (should (string-match-p "sleep 30" lines)))
          (with-temp-buffer
            (romacs-agent-log-mode)
            (setq romacs-agent-log--session session
                  romacs-agent-log--end (point-min-marker)
                  romacs-agent-log--input (point-min-marker)
                  romacs-agent-log--asks nil)
            (should (equal (romacs-agent-log--doing session) '(idle)))
            (should-not (romacs-agent-composer--busy-p (current-buffer))))
          ;; Queued child wake dispatches immediately without waiting for cmd-1 to exit.
          (should (romacs-agent--goes-p session (romacs-agent-item "Child wake arrived" :kind 'next)))
          (romacs-agent-send-later session "Child wake arrived")
          (let ((written (last-written)))
            (should (equal (gethash "method" written) "session/prompt"))
            (should (string-match-p "Child wake arrived"
                                    (romacs-agent--text-of (gethash "prompt" (gethash "params" written))))))
          (should-not (romacs-agent--background-waiting-p session)))))))

;; Recorded from a live agy session: a turn parks on a backgrounded
;; `cargo build --release' for minutes; agy answers its prompt only once a
;; new one comes.  Two children's results queued meanwhile went nowhere.
(ert-deftest romacs-agent-agy-parked-build-takes-queued-results-and-shows-its-command ()
  (require 'romacs-agent-ui)
  (require 'romacs-agent-log-activity)
  (romacs-agent-agy-tests--with ()
    (let ((romacs-agent-ui--children-timer 'coalesced)
          (seen nil)
          (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out))
          (message (lambda (id) (append (romacs-agent-make-message id "child" (list :session "c" :name "child"))
                                        (list :wake (list :state "completed" :chars 1))))))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "1a1a1a1a-1a1a-41a1-81a1-1a1a1a1a1a1a"))
      (setq romacs-agent-event-functions
            (list #'romacs-agent-ui-track-workers (lambda (_s ev) (push ev seen))))
      (let ((prompt (romacs-agent--agy-input session "merge, then build release" 157)))
        (romacs-agent--line session prompt)
        (echo)
        (update "sessionUpdate" "tool_call" "toolCallId" "build" "name" "run_command" "kind" "execute"
                "title" "set -euo pipefail" "status" "in_progress"
                "args" (romacs-mcp--object "CommandLine" "set -euo pipefail\ncargo build --release"
                                           "WaitMsBeforeAsync" 10000 "toolSummary" "Build the release binary"))
        (update "sessionUpdate" "agent_thought_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Build moved to the background."))
        (update "sessionUpdate" "agent_message_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Waiting on the --release build now."))
        ;; Two results arrive before the attachment catches up.
        (setf (romacs-agent-caught-up session) nil)
        (dolist (id '("m-1" "m-2"))
          (romacs-agent--admit session (romacs-agent-item (concat "Delegated task " id) :kind 'next
                                                          :messages (list (funcall message id)))))
        (should (= (length (romacs-agent-queue session)) 2))
        (setf (romacs-agent-caught-up session) t)
        (update "sessionUpdate" "usage_update" "used" 312014 "size" 1048576)
        (should (romacs-agent--background-waiting-p session))
        ;; The build runs: a worker of the session, a line of its chat.
        (romacs-agent-ui--summarize-children session)
        (should (string-match-p "Commands (1)[^z-a]*Build the release binary"
                                (romacs-agent-log-activity-lines (romacs-agent-children-rows session) 80)))
        ;; Parked, the turn takes both results, in one prompt.
        (romacs-agent--dispatch session)
        (should-not (romacs-agent-queue session))
        (let ((written (last-written)))
          (should (equal (gethash "method" written) "session/prompt"))
          (should (string-match-p "m-1[^z-a]*m-2"
                                  (romacs-agent--text-of (gethash "prompt" (gethash "params" written))))))
        (echo)
        ;; agy answers the parked prompt as the new one comes: no turn end,
        ;; and the build still runs.
        (setq seen nil)
        (out "jsonrpc" "2.0" "id" (gethash "id" prompt) "result" (romacs-mcp--object "stopReason" "end_turn"))
        (should-not (cl-find-if (lambda (e) (eq (plist-get e :type) 'done)) seen))
        (should (equal (plist-get (romacs-agent-ui-worker session "build") :state) "running"))
        (setq seen nil)
        (update "sessionUpdate" "tool_call_update" "toolCallId" "build" "status" "completed"
                "rawOutput" (romacs-mcp--object "output" "Finished release"))
        (should (equal (plist-get (romacs-agent-ui-worker session "build") :state) "completed"))
        ;; Its end is the worker row's alone (`task-end'): no `task' event,
        ;; which the chat would draw as a note, splitting a reply.
        (should (cl-find-if (lambda (e) (and (eq (plist-get e :type) 'task-end) (equal (plist-get e :id) "build"))) seen))
        (should-not (cl-find-if (lambda (e) (eq (plist-get e :type) 'task)) seen))
        (romacs-agent-ui--summarize-children session)
        (should-not (string-match-p "Commands"
                                    (romacs-agent-log-activity-lines (romacs-agent-children-rows session) 80)))))))

(ert-deftest romacs-agent-agy-background-command-uses-the-chat-title ()
  (let ((input (romacs-mcp--object "command" "/usr/bin/bash -lc 'set -eo pipefail; make quick'")))
    (should (equal (romacs-agent--agy-bg-title "run_command" input) "make quick"))
    (puthash "description" "Check changes" input)
    (should (equal (romacs-agent--agy-bg-title "run_command" input) "Check changes"))))

(ert-deftest romacs-agent-agy-a-background-command-ends-with-its-turn ()
  ;; A turn interrupted while its command runs: its row ends with the turn.
  (require 'romacs-agent-ui)
  (romacs-agent-agy-tests--with ()
    (let ((romacs-agent-ui--children-timer 'coalesced)
          (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "1b1b1b1b-1b1b-41b1-81b1-1b1b1b1b1b1b"))
      (setq romacs-agent-event-functions (list #'romacs-agent-ui-track-workers))
      (let ((prompt (romacs-agent--agy-input session "sleep" 130)))
        (romacs-agent--line session prompt)
        (echo)
        (update "sessionUpdate" "tool_call" "toolCallId" "cmd" "name" "run_command" "status" "in_progress"
                "args" (romacs-mcp--object "CommandLine" "sleep 600"))
        (update "sessionUpdate" "agent_message_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Sleeping."))
        (should (equal (plist-get (romacs-agent-ui-worker session "cmd") :state) "running"))
        (out "jsonrpc" "2.0" "id" (gethash "id" prompt) "result" (romacs-mcp--object "stopReason" "cancelled"))
        (should-not (equal (plist-get (romacs-agent-ui-worker session "cmd") :state) "running"))))))

(ert-deftest romacs-agent-agy-bg-tool-survives-superseded-prompt-and-completes-cleanly ()
  (require 'romacs-agent-ui)
  (romacs-agent-agy-tests--with ()
    (let ((romacs-agent-ui--children-timer 'coalesced)
          (seen nil)
          (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "18181818-1818-4181-8181-181818181818"))
      (setq romacs-agent-event-functions
            (list #'romacs-agent-ui-track-workers (lambda (_s ev) (push ev seen))))
      (let ((p1 (romacs-agent--agy-input session "kick off workflow" 110))
            (p2 (romacs-agent--agy-input session "queued child wake" 111)))
        (romacs-agent--line session p1)
        (echo)
        ;; Promotion directly via agent_message_chunk (no thought chunk) for run_workflow.
        (update "sessionUpdate" "tool_call" "toolCallId" "wf-1" "name" "default_api:run_workflow"
                "status" "in_progress")
        (update "sessionUpdate" "agent_message_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Workflow launched."))
        (update "sessionUpdate" "usage_update" "used" 900 "size" 1048576)
        (should (equal (plist-get (romacs-agent-driver-state session) :bg-tools) '("wf-1")))
        (should (romacs-agent--background-waiting-p session))
        ;; Queued prompt p2 supersedes p1 while preserving :bg-tools.
        (romacs-agent--line session p2)
        (echo)
        (should (equal (plist-get (romacs-agent-driver-state session) :prompt) (gethash "id" p2)))
        (should-not (plist-get (romacs-agent-driver-state session) :waiting-bg))
        (should (equal (plist-get (romacs-agent-driver-state session) :bg-tools) '("wf-1")))
        ;; Superseded response for p1 does not drop :bg-tools or emit done.
        (setq seen nil)
        (out "jsonrpc" "2.0" "id" (gethash "id" p1) "result" (romacs-mcp--object "stopReason" "cancelled"))
        (should-not (cl-find-if (lambda (e) (eq (plist-get e :type) 'done)) seen))
        (should (equal (plist-get (romacs-agent-driver-state session) :bg-tools) '("wf-1")))
        ;; Intermediate in_progress update for already-promoted bg tool does not re-add to :open-tools.
        (update "sessionUpdate" "tool_call_update" "toolCallId" "wf-1" "status" "in_progress")
        (should-not (plist-get (romacs-agent-driver-state session) :open-tools))
        ;; p2 replies and re-parks in :waiting-bg on usage_update.
        (update "sessionUpdate" "agent_message_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Noted; still waiting on workflow."))
        (update "sessionUpdate" "usage_update" "used" 950 "size" 1048576)
        (should (romacs-agent--background-waiting-p session))
        ;; Background workflow completes: clears :bg-tools and :waiting-bg.
        (update "sessionUpdate" "tool_call_update" "toolCallId" "wf-1" "status" "completed"
                "rawOutput" (romacs-mcp--object "output" "done"))
        (should-not (plist-get (romacs-agent-driver-state session) :bg-tools))
        (should-not (romacs-agent--background-waiting-p session))
        ;; Final reply + usage_update does NOT falsely re-enter :waiting-bg.
        (update "sessionUpdate" "agent_message_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Workflow finished."))
        (update "sessionUpdate" "usage_update" "used" 1000 "size" 1048576)
        (should-not (plist-get (romacs-agent-driver-state session) :waiting-bg))
        (should-not (romacs-agent--background-waiting-p session))
        (should (plist-get (romacs-agent-driver-state session) :msg-open))
        ;; p2 response completes cleanly to idle.
        (setq seen nil)
        (out "jsonrpc" "2.0" "id" (gethash "id" p2) "result" (romacs-mcp--object "stopReason" "end_turn"))
        (should (cl-find-if (lambda (e) (eq (plist-get e :type) 'done)) seen))
        (should (eq (romacs-agent-state session) 'idle))
        (should-not (plist-get (romacs-agent-driver-state session) :bg-tools))))))

(ert-deftest romacs-agent-agy-two-concurrent-bg-commands-park-until-both-complete ()
  (require 'romacs-agent-ui)
  (romacs-agent-agy-tests--with ()
    (let ((romacs-agent-ui--children-timer 'coalesced)
          (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "19191919-1919-4191-8191-191919191919"))
      (setq romacs-agent-event-functions (list #'romacs-agent-ui-track-workers))
      (let ((prompt (romacs-agent--agy-input session "run two jobs" 120)))
        (romacs-agent--line session prompt)
        (echo)
        (update "sessionUpdate" "tool_call" "toolCallId" "cmd-a" "name" "run_command" "status" "in_progress")
        (update "sessionUpdate" "tool_call" "toolCallId" "cmd-b" "name" "schedule" "status" "in_progress")
        (update "sessionUpdate" "agent_message_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Both running."))
        (update "sessionUpdate" "usage_update" "used" 600 "size" 1048576)
        (should (equal (sort (copy-sequence (plist-get (romacs-agent-driver-state session) :bg-tools)) #'string<)
                       '("cmd-a" "cmd-b")))
        (should (romacs-agent--background-waiting-p session))
        ;; First completing wakes session (:waiting-bg nil) and keeps second in :bg-tools.
        (should (equal (plist-get (romacs-agent-ui-worker session "cmd-a") :state) "running"))
        (update "sessionUpdate" "tool_call_update" "toolCallId" "cmd-a" "status" "completed")
        (should (equal (plist-get (romacs-agent-ui-worker session "cmd-a") :state) "completed"))
        (should (equal (plist-get (romacs-agent-ui-worker session "cmd-b") :state) "running"))
        (should-not (plist-get (romacs-agent-driver-state session) :waiting-bg))
        (should-not (romacs-agent--background-waiting-p session))
        (should (equal (plist-get (romacs-agent-driver-state session) :bg-tools) '("cmd-b")))
        ;; Re-parks on next usage_update while cmd-b still runs.
        (update "sessionUpdate" "agent_message_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Job A done, waiting for B."))
        (update "sessionUpdate" "usage_update" "used" 650 "size" 1048576)
        (should (romacs-agent--background-waiting-p session))
        ;; Second completing empties :bg-tools and prevents re-parking.
        (update "sessionUpdate" "tool_call_update" "toolCallId" "cmd-b" "status" "completed")
        (should-not (plist-get (romacs-agent-driver-state session) :bg-tools))
        (should-not (romacs-agent--background-waiting-p session))
        (update "sessionUpdate" "agent_message_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Both done."))
        (update "sessionUpdate" "usage_update" "used" 700 "size" 1048576)
        (should-not (romacs-agent--background-waiting-p session))
        (out "jsonrpc" "2.0" "id" (gethash "id" prompt) "result" (romacs-mcp--object "stopReason" "end_turn"))
        (should (eq (romacs-agent-state session) 'idle))))))

(ert-deftest romacs-agent-agy-sync-run-command-and-foreground-read-file-do-not-park ()
  (require 'romacs-agent-ui)
  (romacs-agent-agy-tests--with ()
    (let ((romacs-agent-ui--children-timer 'coalesced)
          (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "20202020-2020-4202-8202-202020202020"))
      ;; Synchronous run_command completes before next step: never enters :bg-tools or :waiting-bg.
      (let ((p1 (romacs-agent--agy-input session "echo hi" 130)))
        (romacs-agent--line session p1)
        (echo)
        (update "sessionUpdate" "tool_call" "toolCallId" "sync-1" "name" "run_command" "status" "in_progress")
        (update "sessionUpdate" "tool_call_update" "toolCallId" "sync-1" "status" "completed"
                "rawOutput" (romacs-mcp--object "output" "hi" "exitCode" 0))
        (should-not (plist-get (romacs-agent-driver-state session) :open-tools))
        (should-not (plist-get (romacs-agent-driver-state session) :bg-candidates))
        (should-not (plist-get (romacs-agent-driver-state session) :bg-tools))
        (update "sessionUpdate" "agent_message_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Output was hi."))
        (update "sessionUpdate" "usage_update" "used" 400 "size" 1048576)
        (should-not (plist-get (romacs-agent-driver-state session) :waiting-bg))
        (should-not (romacs-agent--background-waiting-p session))
        (out "jsonrpc" "2.0" "id" (gethash "id" p1) "result" (romacs-mcp--object "stopReason" "end_turn")))
      ;; Open foreground read_file stays in :open-tools and blocks :waiting-bg even with an active bg command.
      (let ((p2 (romacs-agent--agy-input session "bg and read" 131)))
        (romacs-agent--line session p2)
        (echo)
        (update "sessionUpdate" "tool_call" "toolCallId" "bg-1" "name" "run_command" "status" "in_progress")
        (update "sessionUpdate" "tool_call" "toolCallId" "fg-1" "name" "read_file" "status" "in_progress"
                "args" (romacs-mcp--object "Path" "/tmp/a"))
        (update "sessionUpdate" "agent_message_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Reading while running."))
        (update "sessionUpdate" "usage_update" "used" 500 "size" 1048576)
        (should (equal (plist-get (romacs-agent-driver-state session) :open-tools) '("fg-1")))
        (should (equal (plist-get (romacs-agent-driver-state session) :bg-tools) '("bg-1")))
        (should-not (plist-get (romacs-agent-driver-state session) :waiting-bg))
        ;; Once read_file completes, next reply + usage_update parks on bg-1.
        (update "sessionUpdate" "tool_call_update" "toolCallId" "fg-1" "status" "completed")
        (update "sessionUpdate" "agent_message_chunk"
                "content" (romacs-mcp--object "type" "text" "text" "Waiting on bg-1."))
        (update "sessionUpdate" "usage_update" "used" 550 "size" 1048576)
        (should (romacs-agent--background-waiting-p session))
        ;; Active prompt response clears :bg-tools and :bg-candidates even if tool_call_update never arrived.
        (update "sessionUpdate" "tool_call" "toolCallId" "cand-1" "name" "run_command" "status" "in_progress")
        (should (equal (plist-get (romacs-agent-driver-state session) :bg-candidates) '(("cand-1" . "run_command"))))
        (out "jsonrpc" "2.0" "id" (gethash "id" p2) "result" (romacs-mcp--object "stopReason" "end_turn"))
        (should-not (plist-get (romacs-agent-driver-state session) :bg-tools))
        (should-not (plist-get (romacs-agent-driver-state session) :bg-candidates))
        (should-not (plist-get (romacs-agent-driver-state session) :open-tools))
        (should-not (plist-get (romacs-agent-driver-state session) :waiting-bg))))))

(ert-deftest romacs-agent-agy-interrupted-resume-clears-bg-tools-and-candidates ()
  (require 'romacs-agent-ui)
  (romacs-agent-agy-tests--with
      (:harness-session "21212121-2121-4212-8212-212121212121"
       :interrupted t :input-seq 4
       :driver-state '(:prompt "session/prompt:4" :waiting-bg t
                       :open-tools ("fg-stale") :bg-candidates ("cand-stale") :bg-tools ("bg-stale")))
    (let ((romacs-agent-ui--children-timer 'coalesced)
          (resume (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" resume)
           "result" (romacs-agent-agy-tests--session-result "21212121-2121-4212-8212-212121212121"))
      (let ((st (romacs-agent-driver-state session)))
        (should-not (plist-get st :prompt))
        (should-not (plist-get st :waiting-bg))
        (should-not (plist-get st :open-tools))
        (should-not (plist-get st :bg-candidates))
        (should-not (plist-get st :bg-tools))))))

(ert-deftest romacs-agent-agy-session-info-title-upgrades-prompt-and-respects-rename ()
  (romacs-agent-agy-tests--with (:title "proj a1b2c3d4" :title-auto t)
    (let ((romacs-agent--sessions (make-hash-table :test #'equal))
          (start (romacs-agent-agy-tests--handshake session #'last-written #'echo #'out)))
      (puthash (romacs-agent-id session) session romacs-agent--sessions)
      (romacs-agent--manifest session nil)
      (echo)
      (out "jsonrpc" "2.0" "id" (gethash "id" start)
           "result" (romacs-agent-agy-tests--session-result "31313131-3131-4313-8313-313131313131"))
      (let ((p1 (romacs-agent--agy-input session "First prompt fallback" 1)))
        (romacs-agent--line session p1)
        (echo)
        (should (equal (romacs-agent-title session) "First prompt fallback"))
        (should (eq (romacs-agent-title-auto session) 'prompt))
        (should (equal (gethash "titleAuto" (romacs-agent--manifest-of session)) "prompt"))
        (out "jsonrpc" "2.0" "id" (gethash "id" p1) "result" (romacs-mcp--object "stopReason" "end_turn")))
      (let ((p2 (romacs-agent--agy-input session "Second prompt must not overwrite" 2)))
        (romacs-agent--line session p2)
        (echo)
        (should (equal (romacs-agent-title session) "First prompt fallback"))
        (update "sessionUpdate" "session_info_update" "title" :null)
        (should (equal (romacs-agent-title session) "First prompt fallback"))
        (update "sessionUpdate" "session_info_update" "title" "Child Threads As Sessions")
        (should (equal (romacs-agent-title session) "Child Threads As Sessions"))
        (should (eq (romacs-agent-title-auto session) 'harness))
        (should (equal (gethash "titleAuto" (romacs-agent--manifest-of session)) "harness"))
        (let ((reloaded (romacs-agent--of-manifest (romacs-agent-dir session) (romacs-agent--manifest-of session))))
          (should (eq (romacs-agent-title-auto reloaded) 'harness)))
        (update "sessionUpdate" "session_info_update" "title" "Refined Harness Title")
        (should (equal (romacs-agent-title session) "Refined Harness Title"))
        (romacs-agent-rename (romacs-agent-id session) "User Owned Title")
        (should-not (romacs-agent-title-auto session))
        (should-not (gethash "titleAuto" (romacs-agent--manifest-of session) :absent))
        (update "sessionUpdate" "session_info_update" "title" "Must Not Clobber")
        (should (equal (romacs-agent-title session) "User Owned Title"))))))

(provide 'romacs-agent-agy-tests)
;;; romacs-agent-agy-tests.el ends here
