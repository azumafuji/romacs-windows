;;; romacs-agent-codex.el --- Codex, as Romacs runs it  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Codex's driver (`romacs-agent-define-harness'): one `codex app-server'
;; process per session, JSON-RPC lines both ways (codex-cli 0.164).  It
;; starts up by `initialize', `initialized', then `thread/start', or
;; `thread/resume' going on with its thread (one `codex exec' made too),
;; or for a fork's first run `thread/fork' of its source's (Codex writes
;; the new thread's rollout then).
;; A message is a `turn/start', or a `turn/steer' into the turn running;
;; an interrupt is `turn/interrupt'.  Its approval requests come to the
;; user; any other request it makes is refused.
;;
;; A request's id names its method ("turn/start:12").  The decoder in
;; `romacs-agent-codex-decode' reads both app-server and older exec journals.

;;; Code:

(require 'romacs-agent-delivery)
(require 'romacs-agent-launch)
(require 'romacs-agent-driver)
(require 'romacs-agent-codex-history)
(require 'romacs-agent-codex-models)
(require 'romacs-agent-codex-title)
(require 'romacs-agent-codex-decode)
(require 'romacs-agent-codex-tools)
(require 'romacs-agent-glyphs)

(defcustom romacs-agent-codex-service-tier nil
  "The service tier Codex's turns run on, or nil to leave it to Codex.
A string is sent with every turn, as `turn/start's serviceTier, and the
thread keeps it: \"default\" is the standard tier, and a thread resumed
on another one moves to it at its next turn.  A thread otherwise keeps
the tier it was made on."
  :type '(choice (const :tag "Codex's own" nil) (string :tag "Tier")) :group 'romacs-agent)

;;; Command line

(defun romacs-agent--codex-mcp-words (session)
  "Codex's -c words for SESSION's MCP servers: Romacs's relay, then the
`romacs-agent-extra-mcp-servers'."
  (cl-flet ((server (name command args)
              (list "-c" (format "mcp_servers.%s.command=%S" name command)
                    "-c" (format "mcp_servers.%s.args=[%s]" name
                                 (mapconcat (lambda (word) (format "%S" word)) args ",")))))
    (append (and (romacs-agent--local-sockets-p)
                 (append (server "romacs" (romacs-agent--program "romacs-mcp") (romacs-agent--relay-args session))
                         (list "-c" (format "mcp_servers.romacs.tool_timeout_sec=%d" (+ (truncate romacs-agent-reply-timeout) 15)))))
            (cl-loop for (name command args env) in (romacs-agent--extra-mcp-servers session)
                     append (server name command args)
                     append (cl-loop for (variable . value) in env
                                     append (list "-c" (format "mcp_servers.%s.env.%s=%S" name variable value)))))))

(defun romacs-agent--codex-argv (session _resume)
  "`codex app-server''s command line for SESSION: whether it goes on with
a thread is its startup's to say."
  (let ((instance (romacs-agent--instance (romacs-agent-provider session) 'codex)))
    (append (romacs-agent--environment-words session)
            (list (romacs-agent--codex-program instance) "app-server")
            ;; Romacs's tools, through the reconnecting relay.
            (romacs-agent--codex-mcp-words session)
            (list "-c" (if romacs-agent-codex-background-compaction
                           "features.async_compaction=true"
                         "features.async_compaction=false"))
            (plist-get instance :arguments))))

;;; Threads and turns

(defun romacs-agent--codex-forking (session)
  "Whether SESSION, a fork, forks its source's thread again on its next
run: its own is not named yet (Codex writes it when it forks)."
  (and (plist-get (romacs-agent-options session) :fork) (not (romacs-agent-harness-session session))))

(defun romacs-agent--codex-rollback (session records request)
  "The `thread/revert' taking SESSION's live thread back to before prompt
REQUEST: the turn it started, by the id its `turn/start' was answered
with, goes with every later one."
  (unless (and (romacs-agent--harness-live-p session) (romacs-agent--ready-p session))
    (user-error "Codex rolls back a thread it has loaded: resume the session first"))
  (let* ((input (gethash "in" (or (cl-find request records :key #'romacs-agent--record-request :test #'equal)
                                  (user-error "No such prompt in this session's conversation"))))
         (method (gethash "method" input))
         (answer (and (equal method "turn/start")
                      (cl-some (lambda (record)
                                 (let ((out (gethash "out" record)))
                                   (and (hash-table-p out) (not (gethash "method" out))
                                        (equal (gethash "id" out) (gethash "id" input)) out)))
                               records)))
         (result (and answer (gethash "result" answer)))
         (turn (and (hash-table-p result)
                    (when-let* ((started (gethash "turn" result)))
                      (gethash "id" started)))))
    (unless turn
      (user-error (if (equal method "turn/steer")
                      "That message steered a turn: roll back to the turn's own prompt"
                    "Codex never started a turn for that prompt")))
    (romacs-agent-driver-rpc-request
     "thread/revert" (romacs-agent-request-id session)
     (romacs-mcp--object "threadId" (romacs-agent-harness-session session) "beforeTurnId" turn))))

(defun romacs-agent-codex-maintenance (session method params purpose)
  "Send Codex METHOD with PARAMS to SESSION and return its unique RPC id.
PURPOSE identifies the renewal phase in both directions of the journal."
  (unless (memq purpose romacs-agent--codex-maintenance-phases)
    (error "Unknown Codex maintenance purpose: %S" purpose))
  (let* ((id (format "renew:%s:%s:%s" purpose method (romacs-agent--uuid)))
         (line (romacs-mcp--object "id" id "method" method "params" params)))
    (romacs-agent--line session line line)
    id))

(defun romacs-agent--codex-thread-params (session)
  "Build fresh Codex thread parameters from SESSION's configuration."
  (let ((params (romacs-mcp--object "cwd" (romacs-agent-cwd session)
                                    "developerInstructions" (romacs-agent--codex-instructions session))))
    (when-let* ((model (plist-get (romacs-agent-options session) :model))) (puthash "model" model params))
    params))

(defun romacs-agent--codex-thread (session number)
  "The request starting SESSION's thread: going on with the one it has, a
fork of the one its options' :fork names, else a new one."
  (let ((thread (romacs-agent-harness-session session))
        (fork (plist-get (romacs-agent-options session) :fork))
        (params (romacs-agent--codex-thread-params session)))
    (when (or thread fork)
      (puthash "threadId" (or thread fork) params)
      (puthash "excludeTurns" t params))
    (romacs-agent-driver-rpc-request
     (cond (thread "thread/resume") (fork "thread/fork") (t "thread/start")) number params)))

(defun romacs-agent--codex-text (text)
  (romacs-mcp--object "type" "text" "text" text "text_elements" []))

(defun romacs-agent--codex-items (text)
  "The input items of a message of TEXT, with the images attached to it,
each by its path, named in a caption before it."
  (vconcat (list (romacs-agent--codex-text text))
           (mapcan (lambda (file)
                     (list (romacs-agent--codex-text (romacs-agent--image-caption file))
                           (romacs-mcp--object "type" "localImage" "path" file)))
                   (seq-filter #'romacs-agent-image-file-p romacs-agent--message-images))))

(defconst romacs-agent--codex-modes
  '(("never dangerFullAccess user" :kind bypass :label "Bypass" :description "Full access, never ask")
    ("on-request workspaceWrite auto_review" :kind auto :label "Auto"
     :description "Workspace edits with auto reviewer")
    ("on-request workspaceWrite user" :kind edits :label "Accept edits"
     :description "Workspace writes, ask outside")
    ("untrusted readOnly user" :kind ask :label "Ask" :description "Read-only sandbox, ask for changes")
    ("plan" :kind plan :label "Plan" :description "Research and plan before making changes"))
  "Permission modes Codex offers.")

(defun romacs-agent--codex-mode-kind (mode)
  "Codex's permission MODE (`romacs-agent--codex-mode') among every
harness's (`romacs-agent-mode-kind')."
  (pcase-let ((`(,approval ,sandbox ,reviewer) (split-string mode " ")))
    (cond ((and (equal approval "never") (member sandbox '("dangerFullAccess" "externalSandbox"))) 'bypass)
          ((equal reviewer "auto_review") 'auto)
          ((equal sandbox "workspaceWrite") 'edits)
          ((member approval '("untrusted" "on-request" "granular")) 'ask))))

(defun romacs-agent--codex-apply-mode (mode params)
  "Apply a 3-word Codex permission MODE string to `turn/start' PARAMS."
  (pcase (split-string mode " ")
    (`(,approval ,sandbox ,reviewer)
     (puthash "approvalPolicy" approval params)
     (puthash "sandboxPolicy" (romacs-mcp--object "type" sandbox) params)
     (puthash "approvalsReviewer" reviewer params))))

(defun romacs-agent--codex-turn (session number items)
  "The `turn/start' of ITEMS, on SESSION's model and effort, its reasoning
summarized in detail."
  (let* ((params (romacs-mcp--object "threadId" (romacs-agent-harness-session session) "input" items
                                     "summary" "detailed"))
         (options (romacs-agent-options session))
         (model (plist-get options :model))
         (effort (plist-get options :effort)))
    (when model (puthash "model" model params))
    (when effort (puthash "effort" effort params))
    (when-let* ((mode (plist-get options :mode)))
      (romacs-agent--codex-apply-mode mode params))
    (when romacs-agent-codex-service-tier
      (puthash "serviceTier" romacs-agent-codex-service-tier params))
    (when-let* (((plist-get (romacs-agent-driver-state session) :experimental))
                (selected (or model (romacs-agent-model session)))
                (settings (romacs-mcp--object "model" selected))
                (mode (if (plist-get options :plan) "plan" "default")))
      (when effort (puthash "reasoning_effort" effort settings))
      (puthash "collaborationMode" (romacs-mcp--object "mode" mode "settings" settings) params))
    (romacs-agent-driver-rpc-request "turn/start" number params)))

(defun romacs-agent--codex-compact (record)
  "Compact the thread, keeping RECORD's turn/start id for replies and replay."
  (romacs-mcp--object "id" (gethash "id" record) "method" "thread/compact/start"
                      "params" (romacs-mcp--object "threadId" (gethash "threadId" (gethash "params" record)))))

(defun romacs-agent--codex-input (session text id)
  "The message of TEXT: steering the turn running, else a new turn."
  (let ((items (romacs-agent--codex-items text))
        (turn (plist-get (romacs-agent-driver-state session) :turn)))
    (if turn
        (romacs-agent-driver-rpc-request
         "turn/steer" id (romacs-mcp--object "threadId" (romacs-agent-harness-session session)
                                            "expectedTurnId" turn "input" items))
      (romacs-agent--codex-turn session id items))))

(defun romacs-agent--codex-interrupt (session)
  (when-let* ((turn (plist-get (romacs-agent-driver-state session) :turn)))
    (romacs-agent-driver-rpc-request
     "turn/interrupt" (romacs-agent-request-id session)
     (romacs-mcp--object "threadId" (romacs-agent-harness-session session) "turnId" turn))))

(defun romacs-agent--codex-answers (params answers)
  "ANSWERS ((QUESTION . ANSWER) ...) as `requestUserInput''s answers, by
question id: an option by its label, other words as Codex's own client
gives them, a user_note."
  (let ((object (romacs-mcp--object)))
    (cl-loop for q across (gethash "questions" params)
             for answer = (string-trim (or (cdr (assoc (gethash "question" q) answers)) ""))
             for labels = (cl-loop for o across (or (romacs-agent--value (gethash "options" q)) [])
                                   collect (gethash "label" o))
             unless (string-empty-p answer)
             do (puthash (gethash "id" q)
                         (romacs-mcp--object "answers" (vector (if (member answer labels) answer
                                                                 (concat "user_note: " answer))))
                         object))
    object))

(defun romacs-agent--codex-respond (session request-id allow _message)
  "The answer to approval REQUEST-ID: what it asked when ALLOW, for the
rest of the session when ALLOW is (:always t), with the user's answers
when it asked questions; else declined (Codex takes no reason), a
question by no answers."
  (pcase-let ((`(,wire ,method ,params) (gethash request-id (romacs-agent-approvals session)))
              (always (and (consp allow) (plist-get allow :always))))
    (romacs-mcp--object
     "id" wire
     "result" (pcase method
                ("item/permissions/requestApproval"
                 (romacs-mcp--object "permissions" (if allow (gethash "permissions" params) (romacs-mcp--object))
                                     "scope" (if always "session" "turn")))
                ("item/tool/requestUserInput"
                 (romacs-mcp--object "answers" (romacs-agent--codex-answers
                                                params (and (consp allow) (plist-get allow :answers)))))
                (_ (romacs-mcp--object "decision" (cond (always "acceptForSession") (allow "accept") (t "decline"))))))))

(defun romacs-agent--codex-select (session model effort)
  "Nothing to write: each turn names its model and effort.  Neither can be
cleared in a live thread: `restart' then."
  (let ((now (romacs-agent--selection session)))
    (when (or (and (plist-get now :model) (not model)) (and (plist-get now :effort) (not effort)))
      'restart)))

;;; Startup and outstanding replies

(defun romacs-agent--codex-owed-line (session owed)
  "The line OWED stands for: a refusal of a request Romacs does not
answer, or a message a steer missed its turn with, as a new turn."
  (pcase owed
    (`(:reply ,id ,method)
     (romacs-agent-driver-rpc-refuse id method))
    (`(:turn ,steer ,text ,images . ,rest)
     (let* ((id (romacs-agent-request-id session))
            (messages (car rest))
            (items (let ((romacs-agent--message-images images))
                     (romacs-agent--codex-items (if messages (romacs-agent--messages-text messages text session) text))))
            (line (romacs-agent--codex-turn session id items)))
       (puthash "clientUserMessageId" steer (gethash "params" line))
       line))))

(defun romacs-agent--codex-owed-now (session)
  "The line SESSION's harness is owed first now: a refusal always; a
missed steer's turn not while something holds the session (a renewal's
note, a rollback): that one waits, and goes with the conversation it is
left to (`romacs-agent--codex-owed-turns')."
  (let ((owed (plist-get (romacs-agent-driver-state session) :owed)))
    (if (romacs-agent--held-p session)
        (cl-find :reply owed :key #'car)
      (car owed))))

(defun romacs-agent--codex-owed-turns (session)
  "The messages SESSION's harness is owed as turns of their own (missed
steers): each (TEXT IMAGES), oldest first."
  (cl-loop for owed in (plist-get (romacs-agent-driver-state session) :owed)
           when (eq (car owed) :turn) collect (list (nth 2 owed) (nth 3 owed))))

(defun romacs-agent--codex-startup-action (state)
  "Return the next Codex startup action from the echoed driver STATE."
  (let ((sent (plist-get state :sent)))
    (cond ((plist-get state :thread) :ready)
          ((null sent) :initialize)
          ((and (equal sent "initialize") (plist-get state :initialized)) :initialized)
          ((equal sent "initialized") :thread))))

(defun romacs-agent--codex-next (session)
  "Return the next line owed to Codex, or SESSION's next startup step."
  (let ((state (romacs-agent-driver-state session)))
    (or (when-let* ((owed (romacs-agent--codex-owed-now session)))
          (romacs-agent--codex-owed-line session owed))
        (pcase (romacs-agent--codex-startup-action state)
          (:ready (or (romacs-agent--codex-title-next session state) :ready))
          (:initialize (romacs-agent--codex-initialize (romacs-agent-request-id session)))
          (:initialized (romacs-mcp--object "method" "initialized"))
          (:thread (romacs-agent--codex-thread session (romacs-agent-request-id session)))))))

;;; Session context for journal records

(defun romacs-agent--codex-item (session item completed &optional id)
  "The events of ITEM, started or COMPLETED; ID, when given, names it."
  (let ((id (or id (gethash "id" item))) (type (gethash "type" item)))
    (romacs-agent--codex-decode-item type id item completed
                                    (romacs-agent--codex-shown session type id))))

(defun romacs-agent--codex-shown (session type id)
  "What SESSION has already shown for the item of TYPE under ID."
  (pcase type
    ("reasoning" (let ((stream (romacs-agent-message session)))
                   (and (consp stream) (equal (car stream) id) stream)))
    ("agentMessage" (gethash id (romacs-agent-streamed session)))
    (_ (gethash id (romacs-agent-tools session)))))

(defun romacs-agent--codex-notification-context (session method params)
  "Read the values needed for Codex notification METHOD with PARAMS."
  (pcase method
    ((or "turn/started" "thread/tokenUsage/updated") (list :state (romacs-agent-driver-state session)))
    ("turn/completed" (list :state (romacs-agent-driver-state session) :reply (romacs-agent-reply session)))
    ("item/reasoning/summaryTextDelta"
     (list :shown (romacs-agent--codex-shown session "reasoning" (gethash "itemId" params))))
    ((or "item/started" "item/completed")
     (let ((item (gethash "item" params)))
       (list :state (romacs-agent-driver-state session)
             :shown (romacs-agent--codex-shown session (gethash "type" item) (gethash "id" item)))))
    ("serverRequest/resolved"
     (let ((id (romacs-agent-driver-approval-id (plist-get (romacs-agent-driver-state session) :run)
                                               (gethash "requestId" params))))
       (list :resolved (and (gethash id (romacs-agent-approvals session)) id))))
    ("turn/plan/updated"
     (list :marks (list (cons "completed" (romacs-agent-glyph 'ok))
                        (cons "inProgress" (romacs-agent-glyph 'step-doing))
                        (cons 'default (romacs-agent-glyph 'step-todo)))))))

(defun romacs-agent--codex-exec-context (session line)
  "Read the values needed for an older Codex exec LINE."
  (pcase (gethash "type" line)
    ("thread.started" (list :model (plist-get (romacs-agent-options session) :model)))
    ("turn.completed" (list :reply (romacs-agent-reply session)))
    ((or "item.started" "item.completed")
     ;; Its ids count from item_0 every run.
     (let* ((item (gethash "item" line))
            (id (format "%d:%s" (romacs-agent-turns session) (gethash "id" item))))
       (list :id id :shown (romacs-agent--codex-shown session (romacs-agent--codex-exec-item-type item) id))))))

(defun romacs-agent--codex-decode-context (session direction line)
  "Read the values needed to decode Codex LINE in DIRECTION."
  (let ((state (romacs-agent-driver-state session))
        (method (gethash "method" line))
        (id (gethash "id" line)))
    (cond ((eq direction 'in)
           (list :state state :request (unless method
                                          (gethash (romacs-agent-driver-approval-id (plist-get state :run) id)
                                                   (romacs-agent-approvals session)))))
          ((gethash "type" line) (romacs-agent--codex-exec-context session line))
          ((and method id) (list :state state))
          ((not method)
           (let ((options (romacs-agent-options session)))
             (list :state state :model (plist-get options :model) :mode (plist-get options :mode)
                   :interrupted (romacs-agent-interrupted session))))
          (t (let ((own (romacs-agent-harness-session session)) (params (gethash "params" line)))
               (nconc (list :thread own :candidate (plist-get state :codex-candidate))
                      (unless (romacs-agent--codex-other-thread-p own params)
                        (romacs-agent--codex-notification-context session method params))))))))

;;; Files and registration

(defun romacs-agent--codex-credentials-stamp (home)
  "The stamp of the sign-in kept at HOME (`:credentials-stamp' of
`romacs-agent-define-harness'), its auth.json's (`romacs-agent--file-stamp'):
Codex rewrites that file as its user signs in or it renews the sign-in.
Nil with none."
  (romacs-agent--file-stamp (expand-file-name "auth.json" home)))

(defun romacs-agent--codex-conversation-files (home session)
  "The files under HOME, relative to it, that hold SESSION's Codex
thread: its rollout, wherever its day put it."
  (when-let* ((thread (romacs-agent-harness-session session)))
    (mapcar (lambda (rollout) (file-relative-name rollout home))
            (romacs-agent-codex-history--rollouts home thread))))

(defun romacs-agent--codex-log-path (session)
  "Existing Codex rollout JSONL path for SESSION, or nil for a fresh thread."
  (when-let* ((thread (romacs-agent-harness-session session))
              (home (romacs-agent--home 'codex (romacs-agent-config-dir session))))
    (romacs-agent-codex-history--find home thread)))

(romacs-agent-define-harness 'codex
  :display "Codex" :icon 'codex :t3-driver "codex"
  :config-variable "CODEX_HOME" :config-default "~/.codex"
  :program-option 'romacs-agent-codex-program :arguments-option 'romacs-agent-codex-arguments
  :program #'romacs-agent--codex-program
  :effort-option "reasoningEffort"
  :mode-kind #'romacs-agent--codex-mode-kind
  :modes romacs-agent--codex-modes
  :set-mode #'ignore
  ;; What Codex sets for the commands it runs (codex-cli 0.164, read from
  ;; a child's environment).
  :scrub '("CODEX_APPLY_PATCH_PRESERVE_LINE_ENDINGS" "CODEX_CI" "CODEX_SANDBOX_NETWORK_DISABLED"
           "CODEX_SESSION_ID" "CODEX_THREAD_ID" "CODEX_TOOL_CALL_ID" "CODEX_VERSION")
  :lifetime 'persistent :forks #'romacs-agent--codex-forking
  :conversation-files #'romacs-agent--codex-conversation-files
  :rollback #'romacs-agent--codex-rollback
  :owed-turns #'romacs-agent--codex-owed-turns
  ;; A renewed conversation is a new thread, named once Codex starts it
  ;; (`romacs-agent--codex-thread').
  :renew #'ignore
  :manual-renew-only t
  :credentials-stamp #'romacs-agent--codex-credentials-stamp
  :select #'romacs-agent--codex-select
  :models-probe #'romacs-agent--codex-models-probe
  :argv #'romacs-agent--codex-argv
  :next #'romacs-agent--codex-next
  :input #'romacs-agent--codex-input :compact-input #'romacs-agent--codex-compact
  ;; A message steers the turn once Codex has named it, else waits for its end.
  :steerable (lambda (session) (plist-get (romacs-agent-driver-state session) :turn))
  :interrupt #'romacs-agent--codex-interrupt
  :respond #'romacs-agent--codex-respond
  :request-event #'romacs-agent--codex-request-event
  :decode #'romacs-agent--codex-decode
  :decode-context #'romacs-agent--codex-decode-context
  :native-id-p #'romacs-agent--uuid-p
  :ring t
  :log-path #'romacs-agent--codex-log-path
  :history '(:find romacs-agent-codex-history--find
             :keep romacs-agent-codex-history--keep
             :events romacs-agent-codex-history--events
             :page-events romacs-agent-codex-history--page-events
             :unavailable-note "Codex history unavailable"))

(provide 'romacs-agent-codex)
;;; romacs-agent-codex.el ends here
