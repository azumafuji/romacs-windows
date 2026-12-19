;;; romacs-agent-agy.el --- Antigravity CLI, as Romacs runs it  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Antigravity CLI's driver (`romacs-agent-define-harness'): one `agy acp'
;; process per session, JSON-RPC 2.0 lines both ways (ACP stdio transport).
;; It starts up by `initialize', then `session/new', or `session/resume'
;; going on with its conversation, and applies any requested model, effort
;; (`thought_level') or plan mode via `session/set_config_option'.
;; A message is a `session/prompt'; an interrupt is `session/cancel'.
;; `romacs-agent-agy-approvals' handles permission requests and elicitation
;; forms.  `romacs-agent-agy-decode' translates the journal into events,
;; using `romacs-agent-agy-tools' for tool calls and background tasks.
;;
;; A request's id names its method ("session/prompt:12"): an answer says
;; what it answers with no table kept.

;;; Code:

(require 'cl-lib)
(require 'json)
(require 'seq)
(require 'subr-x)
(require 'romacs-agent-state)
(require 'romacs-agent-agy-brain)
(require 'romacs-agent-agy-usage)
(require 'romacs-agent-agy-tools)
(require 'romacs-agent-agy-approvals)
(require 'romacs-agent-agy-decode)
(require 'romacs-agent-driver)
(require 'romacs-agent-glyphs)
(require 'romacs-agent-record)
(require 'romacs-mcp)

(defcustom romacs-agent-agy-arguments nil
  "Further arguments for `agy acp', passed through untouched, as
`romacs-agent-claude-arguments' are for Claude Code."
  :type '(repeat string) :group 'romacs-agent)

;;; Wire helpers

(defun romacs-agent--agy-request (method number params)
  "The JSON-RPC 2.0 request METHOD with PARAMS, its id NUMBER under METHOD's name."
  (romacs-agent-driver-rpc-request method number params "2.0"))

;;; Command line and MCP servers

(defconst romacs-agent--agy-modes
  '(("bypass" :kind bypass :label "Bypass" :description "Auto-approve all tools (--dangerously-skip-permissions)")
    ("auto" :kind auto :label "Auto" :description "Approve edits and safe commands; ask before irreversible actions")
    ("accept-edits" :kind edits :label "Accept edits" :description "Approve file edits in the workspace without asking")
    ("default" :kind ask :label "Ask" :description "Ask before edits and commands")
    ("plan" :kind plan :label "Plan" :description "Plan carefully before executing a task"))
  "Permission modes Antigravity offers.")

(defun romacs-agent--agy-bypass-p (session)
  "Whether SESSION runs with `--dangerously-skip-permissions' (bypass mode)."
  (let* ((options (romacs-agent-options session))
         (explicit (plist-get options :mode)))
    (cond ((equal explicit "bypass") t)
          ((and (stringp explicit) (not (equal explicit "plan"))) nil)
          (t (let ((instance (romacs-agent--instance (romacs-agent-provider session) 'agy)))
               (and (member "--dangerously-skip-permissions" (plist-get instance :arguments)) t))))))

(defun romacs-agent--agy-acp-command (instance config-dir arguments)
  "Build INSTANCE's ACP command for CONFIG-DIR with extra ARGUMENTS."
  (append (list "AGY_CLI_DISABLE_AUTO_UPDATE=true"
                (plist-get instance :program) "acp" "--stdio")
          (when config-dir (list "--gemini-dir" config-dir))
          arguments))

(defun romacs-agent--agy-argv (session _resume)
  "`agy acp''s command line for SESSION; its startup says if it resumes."
  (let* ((instance (romacs-agent--instance (romacs-agent-provider session) 'agy))
         (config-dir (romacs-agent-config-dir session))
         (bypass (romacs-agent--agy-bypass-p session))
         (extra (cl-remove "--dangerously-skip-permissions" (plist-get instance :arguments) :test #'equal)))
    (append (romacs-agent--environment-words session)
            (romacs-agent--agy-acp-command
             instance config-dir (if bypass (cons "--dangerously-skip-permissions" extra) extra)))))

(defun romacs-agent--agy-mcp-servers (session)
  "ACP mcpServers vector for SESSION: Romacs's relay, where it runs
\(`romacs-agent--local-sockets-p'), then `romacs-agent-extra-mcp-servers'."
  (vconcat
   (and (romacs-agent--local-sockets-p)
        (list (romacs-mcp--object
               "name" "romacs"
               "command" (romacs-agent--program "romacs-mcp")
               "args" (vconcat (romacs-agent--relay-args session))
               "env" [])))
   (mapcar (pcase-lambda (`(,name ,command ,args ,env))
             (romacs-mcp--object
              "name" name "command" command "args" (vconcat args)
              "env" (vconcat (mapcar (pcase-lambda (`(,variable . ,value))
                                       (romacs-mcp--object "name" variable "value" value))
                                     env))))
           (romacs-agent--extra-mcp-servers session))))

;;; Models and config options

(defun romacs-agent--agy-initialize (number)
  "Romacs's ACP `initialize' request with id NUMBER."
  (romacs-agent--agy-request
   "initialize" number
   (romacs-mcp--object "protocolVersion" 1
                       "clientCapabilities" (romacs-mcp--object "elicitation" (romacs-mcp--object "form" (romacs-mcp--object)))
                       "clientInfo" (romacs-mcp--object "name" "romacs" "title" "Romacs" "version" emacs-version))))

(defun romacs-agent--agy-probed-models (line)
  "What LINE says to the models probe, or nil."
  (let ((err (romacs-agent-driver-rpc-error line)))
    (pcase (gethash "id" line)
      ("initialize:1" (and err (list :error err)))
      ("session/new:2" (if err (list :error err)
                         (list :models (romacs-agent--agy-models (gethash "result" line))))))))

(defun romacs-agent--agy-models-probe (instance)
  "How INSTANCE's Antigravity CLI is asked for its models with no session."
  (let ((config-dir (romacs-agent--config-dir instance)))
    (list :argv (cons "env" (romacs-agent--agy-acp-command instance config-dir (plist-get instance :arguments)))
          :input (mapconcat (lambda (object) (concat (json-serialize object) "\n"))
                            (list (romacs-agent--agy-initialize 1)
                                  (romacs-agent--agy-request
                                   "session/new" 2
                                   (romacs-mcp--object "cwd" (expand-file-name "~/") "mcpServers" [])))
                            "")
          :read #'romacs-agent--agy-probed-models)))

;;; Writing to it

(defun romacs-agent--agy-session-request (session number)
  "Start or resume SESSION's ACP conversation with request id NUMBER."
  (let* ((native (romacs-agent-harness-session session))
         (params (romacs-mcp--object
                  "cwd" (romacs-agent-cwd session)
                  "mcpServers" (romacs-agent--agy-mcp-servers session)
                  "_meta" (romacs-mcp--object
                           "antigravity" (romacs-mcp--object
                                          "systemPrompt" (romacs-mcp--object
                                                          "append" (romacs-agent--instructions session)))))))
    (when native (puthash "sessionId" native params))
    (romacs-agent--agy-request (if native "session/resume" "session/new") number params)))

(defun romacs-agent--agy-config-request (session number config-id value)
  "Build a `session/set_config_option' request for SESSION."
  (romacs-agent--agy-request
   "session/set_config_option" number
   (romacs-mcp--object "sessionId" (romacs-agent-harness-session session)
                       "configId" config-id "value" value)))

(defun romacs-agent--agy-select (session model effort)
  "Requests moving SESSION's idle Antigravity session to MODEL and EFFORT.
Clearing either to nil restarts the session.  Before `session/new' or
`session/resume' has answered, return nil so startup applies the
committed options."
  (let ((now (romacs-agent--selection session)))
    (cond
     ((or (and (plist-get now :model) (not model)) (and (plist-get now :effort) (not effort)))
      'restart)
     ((not (plist-get (romacs-agent-driver-state session) :session)) nil)
     (t
      (cl-flet ((req (config-id value)
                  (let* ((num (romacs-agent-request-id session))
                         (obj (romacs-agent--agy-config-request session num config-id value)))
                    (cons (gethash "id" obj) obj))))
        (append (when (and model (not (equal model (plist-get now :model))))
                  (list (req "model" model)))
                (when (and effort (not (equal effort (plist-get now :effort))))
                  (list (req "thought_level" effort)))))))))

(defun romacs-agent--agy-plan (session on from)
  "The request putting SESSION in plan mode when ON, else back in FROM."
  (when (romacs-agent-harness-session session)
    (let ((wire-mode (if on "plan" (if (or (null from) (equal from "bypass")) "default" from))))
      (romacs-agent--agy-config-request session (romacs-agent-request-id session) "mode" wire-mode))))

(defun romacs-agent--agy-set-mode (session mode)
  "Apply permission MODE to SESSION: live via ACP, or `restart' when
toggling `--dangerously-skip-permissions' is required."
  (let ((running-bypass (plist-get (romacs-agent-driver-state session) :bypass)))
    (cond
     ((equal mode "plan") (romacs-agent--agy-plan session t nil))
     ((equal mode "bypass")
      (if running-bypass (romacs-agent--agy-plan session nil "default") 'restart))
     (running-bypass 'restart)
     ((romacs-agent-harness-session session)
      (romacs-agent--agy-config-request session (romacs-agent-request-id session) "mode" mode)))))

(defun romacs-agent--agy-mode-kind (mode)
  "Antigravity's MODE among every harness's (`romacs-agent-mode-kind')."
  (or (romacs-agent-driver-mode-kind romacs-agent--agy-modes mode)
      (and (equal mode "always-proceed") 'bypass)))

(defun romacs-agent--agy-image (file)
  "FILE as an ACP image content block."
  (romacs-mcp--object
   "type" "image"
   "mimeType" (romacs-agent-driver-image-mime file)
   "data" (romacs-agent-driver-image-base64 file)))

(defun romacs-agent--agy-prompt-blocks (text)
  "ACP prompt content vector for TEXT and attached images."
  (vconcat (list (romacs-mcp--object "type" "text" "text" text))
           (mapcan (lambda (file)
                     (list (romacs-mcp--object "type" "text" "text" (romacs-agent--image-caption file))
                           (romacs-agent--agy-image file)))
                   (seq-filter #'romacs-agent-image-file-p romacs-agent--message-images))))

(defun romacs-agent--agy-input (session text id)
  "ACP `session/prompt' request for TEXT under request ID."
  (let* ((req (romacs-agent--agy-request
               "session/prompt" id
               (romacs-mcp--object "sessionId" (romacs-agent-harness-session session)
                                   "prompt" (romacs-agent--agy-prompt-blocks text))))
         (req-id (gethash "id" req))
         (state (romacs-agent-driver-state session))
         (baselines (plist-get state :step-baselines)))
    (when (and (romacs-agent--live-p session)
               (null (plist-get state :prompt))
               (not (assoc req-id baselines)))
      (romacs-agent--apply-driver-state
       session
       (list :step-baselines (seq-take (cons (cons req-id (romacs-agent--agy-last-step-index session))
                                             baselines)
                                       8))))
    req))

(defun romacs-agent--agy-interrupt (session)
  "ACP `session/cancel' notification for SESSION's active prompt, or nil."
  (when (and (plist-get (romacs-agent-driver-state session) :prompt)
             (romacs-agent-harness-session session))
    (romacs-agent-driver-rpc-notification
     "session/cancel"
     (romacs-mcp--object "sessionId" (romacs-agent-harness-session session))
     "2.0")))

(defun romacs-agent--agy-steerable-p (session)
  "Whether SESSION's open ACP prompt accepts a steering `session/prompt'."
  (and (plist-get (romacs-agent-driver-state session) :prompt)
       (zerop (hash-table-count (romacs-agent-approvals session)))))

(defun romacs-agent--agy-background-waiting-p (session)
  "Whether SESSION's open ACP prompt is parked waiting on background work."
  (let ((state (romacs-agent-driver-state session)))
    (and (plist-get state :waiting-bg)
         (plist-get state :prompt)
         (or (plist-get state :subagents) (plist-get state :bg-tools))
         (zerop (hash-table-count (romacs-agent-approvals session))))))

(defun romacs-agent--agy-clear-background-waiting (session)
  "Clear SESSION's parked background-waiting flag."
  (romacs-agent--apply-driver-state session '(:waiting-bg nil)))

;;; Startup and owed lines

(defun romacs-agent--agy-owed-line (session owed)
  "The JSON-RPC object OWED asks to write."
  (pcase owed
    (`(:reply ,id ,method) (romacs-agent-driver-rpc-refuse id method "2.0"))
    (`(:config ,config-id ,value)
     (romacs-agent--agy-config-request session (romacs-agent-request-id session) config-id value))))

(defun romacs-agent--agy-next (session)
  "Return the next line owed to `agy acp', or SESSION's next startup step."
  (let* ((state (romacs-agent-driver-state session))
         (owed (plist-get state :owed))
         (inflight (plist-get state :config-inflight))
         (sent (plist-get state :sent)))
    (cond
     ((when-let* ((reply (cl-find :reply owed :key #'car)))
        (romacs-agent--agy-owed-line session reply)))
     ((and (null inflight) (car owed))
      (romacs-agent--agy-owed-line session (car owed)))
     (inflight nil)
     ((plist-get state :session) :ready)
     ((null sent) (romacs-agent--agy-initialize (romacs-agent-request-id session)))
     ((and (equal sent "initialize") (plist-get state :initialized))
      (romacs-agent--agy-session-request session (romacs-agent-request-id session))))))

;;; Reading session state for the decoder

(defun romacs-agent--agy-plan-marks ()
  "Glyph alist for formatting ACP plan and `update_steps' checklists."
  (list (cons "completed" (romacs-agent-glyph 'ok))
        (cons "in_progress" (romacs-agent-glyph 'step-doing))
        (cons 'default (romacs-agent-glyph 'step-todo))))

(defun romacs-agent--agy-update-context (session state update)
  "Read decode context for ACP `session/update' payload UPDATE."
  (let* ((kind (and (hash-table-p update) (gethash "sessionUpdate" update)))
         (live (romacs-agent--live-p session))
         (tool-kind (member kind '("tool_call" "tool_call_update")))
         (tid (and tool-kind (gethash "toolCallId" update)))
         (shown (and (stringp tid) (gethash tid (romacs-agent-tools session))))
         (raw-name (and tool-kind
                        (or (romacs-agent--agy-update-tool-name update)
                            (and (stringp tid) (cadr (assoc tid (plist-get state :pending-tools))))))))
    (append (list :state state :reply (romacs-agent-reply session))
            (when tool-kind (list :shown shown))
            (when (or (equal kind "plan") (equal raw-name "update_steps"))
              (list :marks (romacs-agent--agy-plan-marks)))
            (when (and live (plist-get state :subagents) (equal kind "usage_update"))
              (when-let* ((scan (romacs-agent--agy-settled-subagents session state)))
                (list :brain-scan scan))))))

(defun romacs-agent--agy-answer-context (session state id line)
  "Read decode context for Antigravity JSON-RPC response LINE with ID."
  (let* ((rpc-method (romacs-agent-driver-rpc-method id))
         (result (romacs-agent--value (gethash "result" line)))
         (stop (and (hash-table-p result) (romacs-agent--value (gethash "stopReason" result))))
         (sid (or (and (hash-table-p result) (romacs-agent--value (gethash "sessionId" result)))
                  (romacs-agent-harness-session session)))
         (live (romacs-agent--live-p session))
         (session-resp (and live (null (plist-get state :subagents))
                            (hash-table-p result)
                            (member rpc-method '("session/new" "session/resume"))))
         (prompt-resp (and live (equal rpc-method "session/prompt")))
         (step-idx (plist-get state :step-idx)))
    (append (list :state state
                  :harness-session (romacs-agent-harness-session session)
                  :options (romacs-agent-options session)
                  :bypass (romacs-agent--agy-bypass-p session)
                  :reply (romacs-agent-reply session)
                  :interrupted (romacs-agent-interrupted session))
            (when session-resp (list :snapshot-seen t))
            (when (or session-resp (and prompt-resp (plist-get state :subagents)))
              (when-let* ((ids (romacs-agent--agy-existing-subagent-ids session sid)))
                (list :existing-subagent-ids ids)))
            (when (and session-resp (equal rpc-method "session/resume")
                       (not (romacs-agent-interrupted session)))
              (when-let* ((resumable (romacs-agent--agy-resumable-subagents session sid)))
                (list :resumable-subagents resumable)))
            (when (and prompt-resp (integerp step-idx) (member stop '("end_turn" "refusal")))
              (when-let* ((err-step (romacs-agent--agy-error-step-after session step-idx sid)))
                (list :error-step err-step))))))

(defun romacs-agent--agy-decode-context (session direction line)
  "Read the values needed to decode Antigravity LINE in DIRECTION."
  (let ((state (romacs-agent-driver-state session))
        (method (gethash "method" line))
        (id (gethash "id" line)))
    (cond
     ((eq direction 'in)
      (let* ((live (romacs-agent--live-p session))
             (new-turn (and live (equal method "session/prompt") (null (plist-get state :prompt))))
             (fresh-prompt (and new-turn (null (plist-get state :subagents)))))
        (append (list :state state
                      :request (unless method
                                 (gethash (romacs-agent-driver-approval-id (plist-get state :run) id)
                                          (romacs-agent-approvals session))))
                (when new-turn
                  (let ((saved (assoc id (plist-get state :step-baselines))))
                    (list :step-idx (if saved (cdr saved) (romacs-agent--agy-last-step-index session)))))
                (when fresh-prompt (list :snapshot-seen t))
                (when fresh-prompt
                  (when-let* ((ids (romacs-agent--agy-existing-subagent-ids session)))
                    (list :existing-subagent-ids ids))))))
     ((and method id) (list :state state))
     ((not method) (romacs-agent--agy-answer-context session state id line))
     ((equal method "session/update")
      (let ((params (gethash "params" line)))
        (romacs-agent--agy-update-context
         session state (and (hash-table-p params) (gethash "update" params)))))
     (t (list :state state)))))

(romacs-agent-define-harness 'agy
  :display "Antigravity" :icon 'agy
  :config-variable "GEMINI_HOME" :config-default "~/.gemini"
  :program-option 'romacs-agent-agy-program :arguments-option 'romacs-agent-agy-arguments
  :mode-kind #'romacs-agent--agy-mode-kind
  :modes romacs-agent--agy-modes
  :set-mode #'romacs-agent--agy-set-mode
  ;; What Antigravity sets for the commands it runs (a parent session's).
  :scrub '("ANTIGRAVITY_AGENT" "ANTIGRAVITY_AGENTAPI_EXE" "ANTIGRAVITY_APP_DATA_DIR"
           "ANTIGRAVITY_CONVERSATION_ID" "ANTIGRAVITY_CSRF_TOKEN" "ANTIGRAVITY_LS_ADDRESS"
           "ANTIGRAVITY_LS_VERSION" "ANTIGRAVITY_PROJECT_ID" "ANTIGRAVITY_SOURCE_METADATA"
           "ANTIGRAVITY_TRAJECTORY_ID")
  :lifetime 'persistent
  ;; A renewed conversation is a new ACP session, named once Antigravity starts it.
  :renew #'ignore
  :manual-renew-only t
  :select #'romacs-agent--agy-select
  :plan #'romacs-agent--agy-plan
  :models-probe #'romacs-agent--agy-models-probe
  :usage #'romacs-agent--agy-usage
  :credentials-stamp #'romacs-agent--agy-credentials-stamp
  :conversation-files #'romacs-agent--agy-conversation-files
  :argv #'romacs-agent--agy-argv
  :next #'romacs-agent--agy-next
  :input #'romacs-agent--agy-input :compact-input 'prompt
  :steerable #'romacs-agent--agy-steerable-p
  :steer-deferred t
  :background-waiting #'romacs-agent--agy-background-waiting-p
  :clear-background-waiting #'romacs-agent--agy-clear-background-waiting
  :interrupt #'romacs-agent--agy-interrupt
  :respond #'romacs-agent--agy-respond
  :request-event #'romacs-agent--agy-request-event
  :decode #'romacs-agent--agy-decode
  :decode-context #'romacs-agent--agy-decode-context
  :subagent-tool #'romacs-agent--agy-subagent-tool
  :native-id-p #'romacs-agent--uuid-p)

(defun romacs-agent--agy-caught-up (session)
  "Snapshot existing AGY subagent ids and resumable entries after replay."
  (when (and (eq (romacs-agent-harness session) 'agy)
             (romacs-agent--live-p session)
             (romacs-agent-harness-session session))
    (let ((state (romacs-agent-driver-state session)))
      (when (and (null (plist-get state :subagents))
                 (or (null (plist-get state :prompt))
                     (not (plist-get state :seen-seeded))))
        (let* ((seen (plist-get state :seen-subagents))
               (next-seen (romacs-agent--agy-keep-seen
                           seen (romacs-agent--agy-existing-subagent-ids session)))
               (retired (plist-get state :retired-subagents))
               (next-retired (if retired retired
                               (romacs-agent--agy-merge-retired
                                nil nil (romacs-agent--agy-resumable-subagents session))))
               (next (plist-put (copy-sequence state) :seen-seeded t)))
          (unless (equal next-seen seen)
            (setq next (plist-put next :seen-subagents next-seen)))
          (unless (equal next-retired retired)
            (setq next (plist-put next :retired-subagents next-retired)))
          (setf (romacs-agent-driver-state session) next))))))

(add-hook 'romacs-agent-caught-up-functions #'romacs-agent--agy-caught-up)

(provide 'romacs-agent-agy)
;;; romacs-agent-agy.el ends here
