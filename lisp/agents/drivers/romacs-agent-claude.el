;;; romacs-agent-claude.el --- Claude Code, as Romacs runs it  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Claude Code's driver (`romacs-agent-define-harness'): one `claude -p'
;; process per session, stream-json lines both ways.  Its approvals come
;; to Romacs (--permission-prompt-tool stdio) and are answered by
;; control_response; an interrupt is a control_request.

;;; Code:

(require 'romacs-agent-pools)
(require 'romacs-agent-drivers)
(require 'romacs-agent-transport)
(require 'romacs-agent-driver)
(require 'romacs-agent-claude-messages)
(require 'romacs-agent-claude-decode)
(require 'romacs-agent-claude-history)
(require 'romacs-agent-gate)

(defcustom romacs-agent-claude-program "claude"
  "The Claude Code executable."
  :type 'string :group 'romacs-agent)

(defcustom romacs-agent-claude-arguments nil
  "Further arguments for Claude Code, passed through untouched.
Romacs passes no permission mode of its own: the user's configuration
decides, and these arguments may say otherwise."
  :type '(repeat string) :group 'romacs-agent)

(defun romacs-agent--claude-forking (session)
  "Whether SESSION, a fork, still has to be made: Claude Code writes the
fork's transcript with its first message, so until one was sent every
run forks its source again."
  (and (plist-get (romacs-agent-options session) :fork) (not (romacs-agent-input-seq session))))

(defun romacs-agent--claude-message (record)
  "The uuid of RECORD when it is a message of Claude Code's own in its
conversation (a subagent's is not), else nil."
  (let ((out (gethash "out" record)))
    (and (hash-table-p out) (equal (gethash "type" out) "assistant")
         (not (romacs-agent--value (gethash "parent_tool_use_id" out)))
         (stringp (gethash "uuid" out))
         (gethash "uuid" out))))

(defun romacs-agent--claude-cursor (records &optional request)
  "The uuid of the last message of Claude Code's own in RECORDS (a
subagent's are not the conversation's), before prompt REQUEST's when given."
  (let ((last nil))
    (catch 'found
      (dolist (record records last)
        (when (and request (equal (romacs-agent--record-request record) request)) (throw 'found last))
        (setq last (or (romacs-agent--claude-message record) last))))))

(defun romacs-agent--claude-head (session)
  "Where SESSION's conversation was rolled back to, while nothing was said
since: the uuid its harness resumes at, `fresh' when it went back to its
start or was renewed (a new conversation, under its new id); else nil.
Its fold keeps both (`:rolled-back', `:resume-at'), so its records are
not read: only when its kept state, or a rollback's note, comes from an
earlier build that kept neither (`romacs-agent--claude-head-read')."
  (let ((state (romacs-agent-driver-state session)))
    (cond ((not (plist-member state :rolled-back))
           (let ((head (romacs-agent--claude-head-read session)))
             (setf (romacs-agent-driver-state session)
                   (plist-put (romacs-agent-driver-state session) :rolled-back (and head t)))
             head))
          ((not (plist-get state :rolled-back)) nil)
          ((and (plist-member state :resume-at) (not (eq (plist-get state :resume-at) 'unknown)))
           (or (plist-get state :resume-at) 'fresh))
          (t (romacs-agent--claude-head-read session)))))

(defun romacs-agent--claude-head-read (session)
  "`romacs-agent--claude-head', from SESSION's records: its journal's last
prompt, rollback or renewal, read from its end (only as far back as that),
and all of them only after a rollback.  For what an earlier build kept:
its fold keeps the answer now."
  (when-let* ((last (romacs-agent--journal-last
                     session '("romacsRequest" "\"rollback\"" "\"renew\"")
                     (lambda (record) (or (romacs-agent--record-request record) (romacs-agent--rollback-note-p record)
                                          (romacs-agent--note-p record "renew")))))
              ((or (romacs-agent--rollback-note-p last) (romacs-agent--note-p last "renew"))))
    (if (romacs-agent--note-p last "renew")
        ;; Its conversation begins at the note: its last message after it,
        ;; read from the end only as far back as the note.
        (or (romacs-agent--claude-message
             (romacs-agent--journal-last session '("\"renew\"" "\"assistant\"")
                                         (lambda (record) (or (romacs-agent--note-p record "renew")
                                                              (romacs-agent--claude-message record)))))
            'fresh)
      (or (romacs-agent--claude-cursor (romacs-agent--live-records (romacs-agent--journal-records session))) 'fresh))))

(cl-defun romacs-agent--claude-rollback (session records request)
  "SESSION goes back to before prompt REQUEST by its next run: resumed at
the message before it (`romacs-agent--claude-head'), or, with none, as a
conversation anew under a new id."
  (unless (cl-find request records :key #'romacs-agent--record-request :test #'equal)
    (user-error "No such prompt in this session's conversation"))
  (unless (romacs-agent--claude-cursor records request)
    ;; What came before is in its source's transcript, not this journal.
    (when (or (plist-get (romacs-agent-options session) :fork) (romacs-agent-imported session))
      (user-error "This conversation began before its first prompt here: roll back to a later one"))
    ;; Back to its start: a conversation anew under a new id, taken once
    ;; the rollback is journaled.
    (cl-return-from romacs-agent--claude-rollback
      (list 'relaunch (lambda ()
                        (let ((native (romacs-agent--uuid)))
                          ;; Its manifest first: a write that fails leaves
                          ;; the session, and what its views say, as they were.
                          (romacs-agent--put-harness-session session native)
                          (setf (romacs-agent-harness-session session) native)
                          (romacs-agent--changed session))))))
  '(relaunch))

(defun romacs-agent--claude-renew (_session)
  "The id of a renewed conversation: Claude Code begins it under the one
its command line gives (`romacs-agent--claude-head')."
  (romacs-agent--uuid))

(defun romacs-agent--claude-mcp-servers (session)
  "The mcpServers object of SESSION's mcp.json: Romacs's relay, where
`romacs-agent--local-sockets-p', then `romacs-agent-extra-mcp-servers'."
  (let ((servers (if (not (romacs-agent--local-sockets-p)) (romacs-mcp--object)
                   (romacs-mcp--object
                    "romacs" (romacs-mcp--object
                              "command" (romacs-agent--program "romacs-mcp")
                              "args" (vconcat (romacs-agent--relay-args session))
                              ;; Claude Code's own limit on a call, in ms: past
                              ;; the relay's, so the relay's answer is the one.
                              "timeout" (* 1000 (+ (truncate romacs-agent-reply-timeout) 15)))))))
    (pcase-dolist (`(,name ,command ,args ,env) (romacs-agent--extra-mcp-servers session) servers)
      (puthash name (apply #'romacs-mcp--object "command" command "args" (vconcat args)
                           (and env (list "env" (let ((object (make-hash-table :test #'equal)))
                                                  (pcase-dolist (`(,variable . ,value) env object)
                                                    (puthash variable value object))))))
               servers))))

(defun romacs-agent--claude-argv (session resume)
  "Claude Code's command line for SESSION, resuming its conversation when
RESUME is non-nil."
  (let ((dir (romacs-agent-dir session))
        (instance (romacs-agent--instance (romacs-agent-provider session) (romacs-agent-harness session))))
    (romacs-agent--keep-json
     (expand-file-name "mcp.json" dir)
     (romacs-mcp--object "mcpServers" (romacs-agent--claude-mcp-servers session)))
    (append (romacs-agent--environment-words session)
            (list (format "MCP_TOOL_TIMEOUT=%d" (* 1000 (+ (truncate romacs-agent-reply-timeout) 15))))
            (list (plist-get instance :program) "-p" "--output-format" "stream-json"
                  "--input-format" "stream-json" "--verbose" "--include-partial-messages"
                  ;; Without it the stream carries thinking blocks with no text.
                  "--thinking-display" "summarized"
                  ;; The harness's own approvals come to this session's UI.
                  "--permission-prompt-tool" "stdio"
                  "--mcp-config" (expand-file-name "mcp.json" dir)
                  "--append-system-prompt" (romacs-agent--instructions session))
            (let ((head (and resume (romacs-agent--claude-head session))))
              (cond ((romacs-agent--claude-forking session)
                     (list "--resume" (plist-get (romacs-agent-options session) :fork) "--fork-session"
                           "--session-id" (romacs-agent-id session)))
                    ;; Rolled back to its start: a conversation anew.
                    ((eq head 'fresh) (list "--session-id" (romacs-agent--native-id session)))
                    (head (list "--resume" (romacs-agent--native-id session) "--resume-session-at" head))
                    (resume (list "--resume" (romacs-agent--native-id session)))
                    (t (list "--session-id" (romacs-agent--native-id session)))))
            (romacs-agent--option-words session "--model" "--effort")
            (plist-get instance :arguments))))

(defun romacs-agent--claude-image (file)
  "FILE as a message's image content block."
  (romacs-mcp--object
   "type" "image"
   "source" (romacs-mcp--object
             "type" "base64"
             "media_type" (romacs-agent-driver-image-mime file)
             "data" (romacs-agent-driver-image-base64 file))))

(defun romacs-agent--claude-user (_session text _id)
  "The harness's message of TEXT, with the images attached to it as content,
each after a line naming where it is saved: the model can refer to it.
When `romacs-agent--message-uuid' is non-nil, attaches it as `uuid' so
Claude's log preserves the exact turn id."
  (let* ((images (seq-filter #'romacs-agent-image-file-p romacs-agent--message-images))
         (msg (romacs-mcp--object
               "type" "user"
               "message" (romacs-mcp--object
                          "role" "user"
                          "content" (if images
                                        (vconcat (list (romacs-mcp--object "type" "text" "text" text))
                                                 (mapcan (lambda (file)
                                                           (list (romacs-mcp--object
                                                                  "type" "text"
                                                                  "text" (romacs-agent--image-caption file))
                                                                 (romacs-agent--claude-image file)))
                                                         images))
                                      text)))))
    (when (bound-and-true-p romacs-agent--message-uuid)
      (puthash "uuid" romacs-agent--message-uuid msg))
    msg))

(defun romacs-agent--claude-decode-context (session direction line)
  "Read the values needed to decode Claude's LINE in DIRECTION."
  (if (eq direction 'in)
      (list :owed (plist-get (romacs-agent-driver-state session) :owed))
    (append
     (list :compacting (romacs-agent-compacting session))
     (pcase (gethash "type" line)
       ("stream_event" (list :message (romacs-agent-message session)))
       ("result" (let ((state (romacs-agent-driver-state session)))
                   (list :api-error (plist-get state :api-error) :refused (plist-get state :refused))))
       ("assistant"
        (list :streamed (gethash (gethash "id" (gethash "message" line)) (romacs-agent-streamed session))))
       ("control_request" (list :owed (plist-get (romacs-agent-driver-state session) :owed)))
       ("control_response"
        (let ((id (gethash "request_id" (gethash "response" line))))
          (list :state (romacs-agent-driver-state session)
                :selection (and id (member id (plist-get (romacs-agent-pending-selection session) :waiting)) t)
                :approval (and id (gethash id (romacs-agent-approvals session)) t))))))))

(defconst romacs-agent--claude-modes
  '(("bypassPermissions" :kind bypass :label "Bypass" :description "Run tools without asking")
    ("auto" :kind auto :label "Auto" :description "Approve safe actions automatically")
    ("acceptEdits" :kind edits :label "Accept edits" :description "Approve file edits without asking")
    ("default" :kind ask :label "Ask" :description "Ask before edits and commands")
    ("plan" :kind plan :label "Plan" :description "Research and plan before making changes"))
  "Permission modes Claude Code offers.")

(defun romacs-agent--claude-request (id subtype &rest fields)
  "Build a control request with ID and SUBTYPE.  FIELDS alternate keys and values."
  (romacs-mcp--object "type" "control_request" "request_id" id
                      "request" (apply #'romacs-mcp--object "subtype" subtype fields)))

(defun romacs-agent--claude-set-mode (session mode)
  "The control request putting SESSION's Claude Code in permission MODE."
  (romacs-agent--claude-request (format "romacs-mode-%d" (romacs-agent-request-id session))
                                "set_permission_mode" "mode" mode))

(defun romacs-agent--claude-plan (session on from)
  "The line putting SESSION's Claude Code in plan mode when ON, else back
in mode FROM (the default when it had none)."
  (romacs-agent--claude-set-mode session (if on "plan" (or from "default"))))

(defun romacs-agent--claude-presented-plan-p (session id)
  "Whether SESSION's request ID is the plan Claude Code presents: its
ExitPlanMode call, whose allowing its own client follows by setting the
mode it had before plan mode."
  (let ((request (gethash id (romacs-agent-approvals session))))
    (and (hash-table-p request) (equal (gethash "tool_name" request) "ExitPlanMode"))))

;;; An account's usage, asked without a turn

(defconst romacs-agent--claude-usage-url "https://api.anthropic.com/api/oauth/usage?skip_spend=1"
  "Where Claude Code itself reads its account's usage (its /usage view):
every window's, nothing spent asking.")

(defun romacs-agent--claude-usage-request (session)
  "The control request asking SESSION's Claude Code for its account's
usage (`:usage-request'), once it is initialized: its plan limits alone,
not the scan of its transcripts, and answered beside its turns."
  (when (plist-get (romacs-agent-driver-state session) :initialized)
    (romacs-agent--claude-request (format "romacs-usage-%d" (romacs-agent-request-id session))
                                  "get_usage" "skip_behaviors" t "detached" t)))

(defun romacs-agent--claude-token (home)
  "The Claude.ai sign-in kept at HOME: (TOKEN . EXPIRES), EXPIRES in
seconds since the epoch, or nil."
  (when-let* ((object (romacs-agent--read-json (expand-file-name ".credentials.json" home)))
              (oauth (gethash "claudeAiOauth" object))
              ((hash-table-p oauth))
              (token (gethash "accessToken" oauth))
              ((stringp token)))
    (cons token (/ (or (gethash "expiresAt" oauth) 0) 1000.0))))

;; Only Claude Code's own sessions renew a sign-in.  A renewal rotates the
;; refresh token, and a session holding the old one then loses the account's
;; sign-in when it renews in turn: so Romacs reads the sign-in, and runs no
;; Claude Code that would renew it (a models probe, `claude auth status').

(defconst romacs-agent--claude-renew-margin 600
  "Seconds before its expiry by which Claude Code may renew a sign-in: it
renews minutes ahead, so one with less left is not touched.")

(defun romacs-agent--claude-renew-due (sign-in)
  "Why SIGN-IN (`romacs-agent--claude-token') is not to be touched now, its
renewal due (`romacs-agent--claude-renew-margin'), or nil: none, or a
fresh one."
  (when (and sign-in (<= (cdr sign-in) (+ (float-time) romacs-agent--claude-renew-margin)))
    "token lapsed, start a session to refresh"))

(defun romacs-agent--claude-credentials-stamp (home)
  "The stamp of the sign-in kept at HOME (`:credentials-stamp' of
`romacs-agent-define-harness'), its credentials file's
\(`romacs-agent--file-stamp'): Claude Code rewrites that file as its user
signs in or it renews the sign-in.  Nil with none."
  (romacs-agent--file-stamp (expand-file-name ".credentials.json" home)))

(defun romacs-agent--claude-run (name command environment then)
  "Run COMMAND in ENVIRONMENT, its stdout kept; THEN is called with it and
its exit status once it ends.  The process is returned."
  (let ((out (generate-new-buffer (format " *%s*" name) t))
        (process-environment environment))
    (make-process
     :name name :buffer out :command command :connection-type 'pipe :noquery t
     :sentinel (lambda (process _event)
                 (unless (process-live-p process)
                   (let ((text (with-current-buffer out (buffer-string))))
                     (kill-buffer out)
                     (funcall then text (process-exit-status process))))))))

(defun romacs-agent--claude-fetch-usage (token callback)
  "Ask the usage endpoint by TOKEN; CALLBACK with its report, or with nil
and why not, as of when it was asked: a turn's report made meanwhile is
newer.  The token goes to curl on its stdin, never on a command line."
  (let* ((asked (float-time))
         (process
         (romacs-agent--claude-run
          "romacs-agent-usage"
          (list "curl" "--silent" "--max-time" "20" "--header" "@-"
                "--header" "anthropic-beta: oauth-2025-04-20" "--write-out" "\n%{http_code}"
                romacs-agent--claude-usage-url)
          process-environment
          (lambda (text status)
            (let* ((end (and (eql status 0) (string-search "\n" text (max 0 (- (length text) 5)))))
                   (code (and end (substring text (1+ end))))
                   (object (and (equal code "200")
                                (ignore-errors (json-parse-string (substring text 0 end)
                                                                  :object-type 'hash-table
                                                                  :null-object nil :false-object nil))))
                   (report (and (hash-table-p object) (romacs-agent--claude-usage-report object asked))))
              (funcall callback report
                       (unless report
                         (pcase code
                           ('nil "no answer")
                           ("401" "its sign-in was refused")
                           ("429" "asked too often: ask later")
                           ("200" "no limit reported")
                           (_ (format "answered %s" code))))))))))
    (process-send-string process (format "Authorization: Bearer %s\n" token))
    (process-send-eof process)))

(defun romacs-agent--claude-usage (home callback)
  "Ask the usage of the account signed in at HOME (`:usage' of
`romacs-agent-define-harness'); CALLBACK with its report, or with nil and
why not: no sign-in, one due to renew (`romacs-agent--claude-renew-due'),
no answer."
  (if-let* ((sign-in (romacs-agent--claude-token home)))
      (if-let* ((due (romacs-agent--claude-renew-due sign-in)))
          (funcall callback nil due)
        (romacs-agent--claude-fetch-usage (car sign-in) callback))
    (funcall callback nil "not signed in")))

(defun romacs-agent--claude-models-probe (instance)
  "How INSTANCE's Claude Code is asked for its models with no session
\(`:models-probe'): its `initialize' alone, keeping no conversation, under
the user's settings, so its models are a session's, but running none of
their hooks, nor the instance's own arguments, which may name more.  Nil
for an instance whose arguments name settings of their own: its sessions
alone say what it offers.  Not while its sign-in is due to renew
\(`romacs-agent--claude-renew-due'): the probe would renew it."
  (cond
   ((seq-some (lambda (word) (string-match-p "\\`--setting\\(?:s\\|-sources\\)\\(?:=\\|\\'\\)" word))
              (plist-get instance :arguments))
    nil)
   ((romacs-agent--claude-renew-due
     (romacs-agent--claude-token (romacs-agent--home 'claude (plist-get instance :config-dir)))))
   (t
    (list :argv (list (plist-get instance :program) "-p" "--output-format" "stream-json"
                      "--input-format" "stream-json" "--verbose" "--no-session-persistence"
                      "--strict-mcp-config" "--settings" "{\"disableAllHooks\":true}")
          :input (concat (json-serialize (romacs-agent--claude-request "romacs-models" "initialize")) "\n")
          :read #'romacs-agent--claude-probed-models))))

(defun romacs-agent--claude-select (session model effort)
  "The control requests moving SESSION's idle Claude Code to MODEL at
EFFORT.  Neither can be cleared in a live harness: `restart' then."
  (let ((now (romacs-agent--selection session)))
    (if (or (and (plist-get now :model) (not model)) (and (plist-get now :effort) (not effort)))
        'restart
      (cl-flet ((request (subtype key value)
                  (let ((id (format "romacs-select-%d" (romacs-agent-request-id session))))
                    (cons id (romacs-agent--claude-request id subtype key value)))))
        (append (unless (equal model (plist-get now :model))
                  (list (request "set_model" "model" model)))
                (unless (equal effort (plist-get now :effort))
                  (list (request "apply_flag_settings" "settings" (romacs-mcp--object "effortLevel" effort)))))))))

;;; Romacs on Claude Code's own hooks

(defconst romacs-agent--claude-hooks
  (romacs-mcp--object "PreToolUse" (vector (romacs-mcp--object "matcher" "Edit|Write|MultiEdit"
                                                               "hookCallbackIds" ["romacs-gate"])))
  "The hooks Romacs takes on each run: Claude Code tells it of every
edit before writing it (`romacs-agent-gate-check').")

(defun romacs-agent--claude-startup-action (state want-mode mode)
  "Return Claude's next action from STATE, requested WANT-MODE and current MODE."
  (cond ((plist-get state :owed) :reply)
        ((and (plist-get state :initialized) want-mode (not (equal mode want-mode))
              (not (equal (plist-get state :mode-asked) want-mode)))
         :mode)
        ((or (plist-get state :initialized) (plist-get state :spoken)) :ready)
        ((not (plist-get state :initialize)) :initialize)))

(defun romacs-agent--claude-next (session)
  "Return SESSION's next line owed to Claude Code, or its startup step."
  (let* ((state (romacs-agent-driver-state session))
         (options (romacs-agent-options session))
         (want-mode (or (and (plist-get options :plan) "plan") (plist-get options :mode))))
    (pcase (romacs-agent--claude-startup-action state want-mode (romacs-agent-permission-mode session))
      (:reply (romacs-agent--claude-reply session (car (plist-get state :owed))))
      (:mode (romacs-agent--claude-set-mode session want-mode))
      (:ready :ready)
      (:initialize
       (romacs-agent--claude-request (format "romacs-init-%d" (romacs-agent-request-id session))
                                     "initialize" "hooks" romacs-agent--claude-hooks)))))

(defun romacs-agent--claude-hook (request)
  "The answer to hook REQUEST: what the gate tells the model of an edit,
as context, the edit going on under the session's own permission mode;
else nothing to say.  Judged as it is written, on the file as it is then."
  (let* ((input (gethash "input" request))
         (why (and (hash-table-p input) (equal (gethash "hook_event_name" input) "PreToolUse")
                   (romacs-agent-gate-check (gethash "tool_name" input) (gethash "tool_input" input)))))
    (if why
        (romacs-mcp--object "hookSpecificOutput"
                            (romacs-mcp--object "hookEventName" "PreToolUse" "additionalContext" why))
      (romacs-mcp--object))))

(defun romacs-agent--claude-reply (_session owed)
  "The line OWED asks for, written live only: (:hook ID REQUEST), the
answer to a hook; (:line ID MODE), a switch to permission mode MODE."
  (pcase (car owed)
    (:line (romacs-agent--claude-request (cadr owed) "set_permission_mode" "mode" (nth 2 owed)))
    (_ (romacs-mcp--object "type" "control_response"
                           "response" (romacs-mcp--object "subtype" "success" "request_id" (cadr owed)
                                                          "response" (romacs-agent--claude-hook (nth 2 owed)))))))

(defun romacs-agent--claude-interrupt (session)
  "Build the control request interrupting SESSION's current turn."
  (romacs-agent--claude-request (format "romacs-interrupt-%d" (romacs-agent-request-id session)) "interrupt"))

(defconst romacs-agent--claude-stream-end
  "\"type\":\"stream_event\"\\(?:,\"uuid\":\"[^\"]*\"\\)?},\"seq\":[0-9]+,\"t\":[-+.0-9eE]+}"
  "How a `stream_event' record's line ends: keys are written sorted.")

(defconst romacs-agent--claude-assistant-end
  "\"type\":\"assistant\"\\(?:,\"uuid\":\"[^\"]*\"\\)?},\"seq\":[0-9]+,\"t\":[-+.0-9eE]+}$"
  "How an `assistant' record's line ends.")

(defun romacs-agent--claude-streamed-skip ()
  "In a buffer of journal lines, a function of a line's start and end
saying whether it is a `stream_event' of a content block an `assistant'
record among them says whole; nil when none does.  Claude writes an
`assistant' record as each of a message's blocks ends, before the next
begins, under the message's id: a block is whole when a record of its
message follows, wherever the lines begin.  One cut short, or still
streaming, has none: its deltas are read, and every message's own start
and end.  A stream line starts with its message's id (`api_message_id')
and a block's names it by the event's `index'; no string can hold a
quoted key."
  (let ((whole (make-hash-table :test #'equal)))
    (goto-char (point-min))
    (while (re-search-forward romacs-agent--claude-assistant-end nil t)
      (let* ((end (point))
             (record (ignore-errors (json-parse-string (buffer-substring (line-beginning-position) end)
                                                       :object-type 'hash-table)))
             (message (and (hash-table-p record) (hash-table-p (gethash "out" record))
                           (gethash "message" (gethash "out" record))))
             (id (and (hash-table-p message) (gethash "id" message)))
             (content (and id (gethash "content" message))))
        (when (and (stringp id) (vectorp content))
          (puthash id (line-beginning-position) whole))))
    (and (> (hash-table-count whole) 0)
         (lambda (start end)
           (and (eq (char-after (+ start 9)) ?a)
                (save-excursion
                  (goto-char start)
                  (when-let* (((looking-at "{\"out\":{\"api_message_id\":\"\\([^\"]+\\)\""))
                              (last (gethash (match-string 1) whole))
                              ((< start last))
                              ((progn (goto-char end)
                                      (looking-back romacs-agent--claude-stream-end (max start (- end 200))))))
                    (goto-char start)
                    ;; A message's own events (its start, its end) name
                    ;; no block, and are read.
                    (re-search-forward "\"index\":[0-9]+" end t))))))))

(defun romacs-agent--claude-session-rules (request)
  "The permission updates allowing REQUEST's tool for the rest of the
session: what Claude Code suggests, kept to the session, else its tool."
  (let ((suggestions (gethash "permission_suggestions" request)))
    (if (and (vectorp suggestions) (> (length suggestions) 0))
        (vconcat (mapcar (lambda (suggestion)
                           (let ((update (copy-hash-table suggestion)))
                             (puthash "destination" "session" update)
                             update))
                         suggestions))
      (vector (romacs-mcp--object "type" "addRules" "behavior" "allow" "destination" "session"
                                  "rules" (vector (romacs-mcp--object "toolName" (gethash "tool_name" request))))))))

(defun romacs-agent--claude-respond (session request-id allow message)
  "The control_response answering approval REQUEST-ID: denied with MESSAGE
when ALLOW is nil, else allowed (`romacs-agent-respond'): with the user's
answers in its input, and for the session when asked."
  (let* ((request (gethash request-id (romacs-agent-approvals session)))
         (input (copy-hash-table (or (gethash "input" request) (romacs-mcp--object))))
         (answers (and (consp allow) (plist-get allow :answers))))
    (when answers
      (puthash "answers" (let ((object (romacs-mcp--object)))
                           (dolist (answer answers object) (puthash (car answer) (cdr answer) object)))
               input))
    (romacs-mcp--object
     "type" "control_response"
     "response" (romacs-mcp--object
                 "subtype" "success" "request_id" request-id
                 "response" (cond ((null allow)
                                   (romacs-mcp--object "behavior" "deny" "message" (or message "Denied by the user")))
                                  ((and (consp allow) (plist-get allow :always))
                                   (romacs-mcp--object "behavior" "allow" "updatedInput" input
                                                       "updatedPermissions" (romacs-agent--claude-session-rules request)))
                                  (t (romacs-mcp--object "behavior" "allow" "updatedInput" input)))))))

(defun romacs-agent--claude-conversation-files (home session)
  "The files under HOME, relative to it, that hold SESSION's Claude Code
conversation: its transcript and the directory beside it (tool results,
subagents), its file history (what a rewind restores) and its shell
environment."
  (let ((id (romacs-agent--native-id session)))
    (cl-remove-if-not (lambda (file) (file-exists-p (expand-file-name file home)))
                (append (mapcar (lambda (transcript) (file-relative-name transcript home))
                                (file-expand-wildcards (expand-file-name (format "projects/*/%s.jsonl" id) home)))
                        (mapcar (lambda (dir) (file-relative-name dir home))
                                (cl-remove-if-not #'file-directory-p
                                                  (file-expand-wildcards (expand-file-name (format "projects/*/%s" id) home))))
                        (list (concat "file-history/" id) (concat "session-env/" id))))))

(defconst romacs-agent--claude-project-max 200
  "The longest project name Claude Code files under projects/ as it is:
a longer one is cut there and given a hash this cannot make.")

(defun romacs-agent--claude-project (directory)
  "The directory under projects/ where Claude Code files the
conversations run in DIRECTORY: its path, each character but an ASCII
letter or digit a hyphen."
  (replace-regexp-in-string "[^A-Za-z0-9]" "-" (directory-file-name (expand-file-name directory))))

(defun romacs-agent--claude-cwd-copies (home session froms to)
  "The copies, (SOURCE . TARGET) under HOME, that let SESSION's Claude
Code conversation resume from TO, where Claude Code looks: its transcript
and the directory beside it, from the project of the first of the names
FROMS that holds it to TO's.  `lost' when none does, or TO's project's
name is longer than Claude Code keeps."
  (let* ((projects (expand-file-name "projects" home)) (id (romacs-agent--native-id session))
         (new (romacs-agent--claude-project to))
         (old (cl-loop for from in froms
                       for project = (romacs-agent--claude-project from)
                       when (and (<= (length project) romacs-agent--claude-project-max)
                                 (file-exists-p (expand-file-name (concat project "/" id ".jsonl") projects)))
                       return project)))
    (if (or (null old) (> (length new) romacs-agent--claude-project-max)) 'lost
      (cl-loop for name in (list (concat id ".jsonl") id)
               for source = (expand-file-name name (expand-file-name old projects))
               when (file-exists-p source)
               collect (cons source (expand-file-name name (expand-file-name new projects)))))))

(defun romacs-agent--claude-log-path (session)
  "Path to SESSION's active Claude Code harness log, or nil."
  (when-let* ((home (romacs-agent--home 'claude (romacs-agent-config-dir session)))
              (id (romacs-agent--native-id session)))
    (or (romacs-agent-claude-history--find home id)
        (when-let* ((cwd (romacs-agent-cwd session))
                    (proj (romacs-agent--claude-project cwd))
                    ((<= (length proj) romacs-agent--claude-project-max)))
          (expand-file-name (format "projects/%s/%s.jsonl" proj id) home)))))

(defun romacs-agent--claude-mode-kind (mode)
  "Claude Code's permission MODE among every harness's (`romacs-agent-mode-kind')."
  (romacs-agent-driver-mode-kind romacs-agent--claude-modes mode))

(romacs-agent-define-harness 'claude
  :display "Claude Code" :icon 'claude :t3-driver "claudeAgent"
  :config-variable "CLAUDE_CONFIG_DIR" :config-default "~/.claude"
  :program-option 'romacs-agent-claude-program :arguments-option 'romacs-agent-claude-arguments
  :idle-compact-prompt "/compact"
  :mode-kind #'romacs-agent--claude-mode-kind
  :modes romacs-agent--claude-modes
  :set-mode #'romacs-agent--claude-set-mode
  ;; What Claude Code sets for the commands it runs (a parent session's).
  :scrub '("CLAUDECODE" "CLAUDE_AGENT_SDK_VERSION" "CLAUDE_CODE_CHILD_SESSION" "CLAUDE_CODE_ENTRYPOINT"
           "CLAUDE_CODE_EXECPATH" "CLAUDE_CODE_MESSAGING_SOCKET" "CLAUDE_CODE_MESSAGING_TOKEN"
           "CLAUDE_CODE_SESSION_ATTENDED" "CLAUDE_CODE_SESSION_ID" "CLAUDE_EFFORT" "CLAUDE_PID")
  :lifetime 'persistent :forks #'romacs-agent--claude-forking
  :streamed-skip #'romacs-agent--claude-streamed-skip
  :conversation-files #'romacs-agent--claude-conversation-files
  :cwd-copies #'romacs-agent--claude-cwd-copies
  :rollback #'romacs-agent--claude-rollback
  :resume-at #'romacs-agent--claude-cursor
  ;; A renewed conversation is named by Romacs, as a first one is.
  :renew #'romacs-agent--claude-renew
  :next #'romacs-agent--claude-next
  :plan #'romacs-agent--claude-plan
  :presented-plan-p #'romacs-agent--claude-presented-plan-p
  :select #'romacs-agent--claude-select
  :models-probe #'romacs-agent--claude-models-probe
  :argv #'romacs-agent--claude-argv
  :input #'romacs-agent--claude-user :compact-input 'prompt
  :interrupt #'romacs-agent--claude-interrupt
  :respond #'romacs-agent--claude-respond
  :request-event #'romacs-agent--claude-request-event
  :decode #'romacs-agent--claude-decode
  :decode-context #'romacs-agent--claude-decode-context
  :tool-error #'romacs-agent--claude-tool-error
  :subagent-tool #'romacs-agent--claude-subagent-tool
  :sender-fields '((:claude-session . "claudeSession"))
  :external-reply-line #'romacs-agent--claude-reply-line
  :usage #'romacs-agent--claude-usage
  :usage-request #'romacs-agent--claude-usage-request
  :credentials-stamp #'romacs-agent--claude-credentials-stamp
  ;; A turn the harness's end cut short goes on (Claude Code's own switch).
  :resume-environment '("CLAUDE_CODE_RESUME_INTERRUPTED_TURN=1")
  :native-id-p #'romacs-agent--uuid-p
  :log-path #'romacs-agent--claude-log-path
  :history '(:find romacs-agent-claude-history--find
             :keep romacs-agent-claude-history--keep
             :events romacs-agent-claude-history--events
             :page-events romacs-agent-claude-history--page-events))

(provide 'romacs-agent-claude)
;;; romacs-agent-claude.el ends here
