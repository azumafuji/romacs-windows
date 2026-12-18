;;; romacs-agent-agy-tools.el --- Antigravity tool calls and background tasks  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Track tool updates across records and connect background work to the
;; subagent that owns it.  The record decoder calls these helpers.

;;; Code:

(require 'cl-lib)
(require 'json)
(require 'subr-x)
(require 'romacs-agent-agy-brain)
(require 'romacs-agent-core)
(require 'romacs-agent-record)
(require 'romacs-agent-shell)
(require 'romacs-mcp)

;;; Tool names, inputs and output

(defun romacs-agent--agy-first-line (text)
  "First non-blank trimmed line of TEXT, or nil."
  (when (and (stringp text) (string-match "\\`[ \t\n\r]*\\([^\n\r]+\\)" text))
    (romacs-agent--agy-non-blank (match-string 1 text))))

(defun romacs-agent--agy-tool-name (raw-name)
  "Normalize Antigravity tool RAW-NAME."
  (let ((raw (and (stringp raw-name) (string-trim raw-name))))
    (cond
     ((not (stringp raw)) "tool")
     ((string-match "\\`\\(?:Run\\|Running\\) \\([A-Za-z0-9_:-]+\\)\\??\\'" raw)
      (romacs-agent--agy-tool-name (match-string 1 raw)))
     ((string-match "\\`default_api:\\(.+\\)\\'" raw) (match-string 1 raw))
     ((string-match "\\`[^:]+:\\(romacs_.+\\)\\'" raw) (match-string 1 raw))
     (t raw))))

(defun romacs-agent--agy-update-tool-name (update)
  "Normalize the tool name or title supplied by UPDATE, nil if omitted."
  (when-let* ((name (or (romacs-agent--value (gethash "name" update))
                       (romacs-agent--value (gethash "title" update)))))
    (romacs-agent--agy-tool-name name)))

(defun romacs-agent--agy-tool-read-input (args)
  "Convert `read_file' ARGS into a Read row's input object."
  (let* ((start (romacs-agent--value (gethash "StartLine" args)))
         (end (romacs-agent--value (gethash "EndLine" args)))
         (input (romacs-mcp--object "file_path" (or (romacs-agent--value (gethash "Path" args)) ""))))
    (when (integerp start) (puthash "offset" start input))
    (when (and (integerp start) (integerp end) (>= end start))
      (puthash "limit" (1+ (- end start)) input))
    input))

(defun romacs-agent--agy-subagent-title (args)
  "Display title for an `invoke_subagent' call from ARGS."
  (or (romacs-agent--agy-non-blank (gethash "Role" args))
      (when-let* ((line (romacs-agent--agy-first-line (gethash "Prompt" args))))
        (truncate-string-to-width line 60 nil nil "…"))
      (romacs-agent--agy-non-blank (gethash "TypeName" args))
      "subagent"))

(defun romacs-agent--agy-subagent-override (args key)
  "Return KEY in subagent ARGS when explicitly set instead of inherited."
  (let ((value (romacs-agent--agy-non-blank (gethash key args))))
    (unless (equal value "inherit") value)))

(defun romacs-agent--agy-subagent-type (args)
  "Subtitle string (type, model, workspace) for `invoke_subagent' ARGS, or nil."
  (let ((parts (delq nil (list (romacs-agent--agy-non-blank (gethash "TypeName" args))
                               (romacs-agent--agy-subagent-override args "Model")
                               (romacs-agent--agy-subagent-override args "Workspace")))))
    (when parts (string-join parts " · "))))

(defun romacs-agent--agy-subagent-tool (name input)
  "Return (:title TITLE :type TYPE) if tool NAME with INPUT is a subagent."
  (when (equal name "Agent")
    (list :title (and (hash-table-p input) (or (gethash "description" input) "subagent"))
          :type (and (hash-table-p input) (gethash "subagent_type" input)))))

(defun romacs-agent--agy-tool-subagent-input (args)
  "Convert `invoke_subagent' ARGS into an Agent row's input object."
  (let ((input (romacs-mcp--object "description" (romacs-agent--agy-subagent-title args)))
        (sub-type (romacs-agent--agy-subagent-type args))
        (prompt (gethash "Prompt" args)))
    (when sub-type (puthash "subagent_type" sub-type input))
    (when (and (stringp prompt) (not (string-empty-p prompt))) (puthash "prompt" prompt input))
    (when-let* ((model (romacs-agent--agy-subagent-override args "Model"))) (puthash "model" model input))
    (when-let* ((workspace (romacs-agent--agy-subagent-override args "Workspace"))) (puthash "workspace" workspace input))
    input))

(defun romacs-agent--agy-subagent-conv-id (update)
  "Extract subagent `conversationId' from ACP UPDATE output, or nil."
  (let* ((raw (romacs-agent--value (gethash "rawOutput" update)))
         (obj (cond ((hash-table-p raw) raw)
                    ((and (stringp raw) (string-match-p "\\`[ \t\n]*{" raw))
                     (ignore-errors (json-parse-string raw :object-type 'hash-table :null-object nil :false-object nil)))
                    ((when-let* ((text (romacs-agent--agy-content-text (gethash "content" update)))
                                 ((string-match-p "\\`[ \t\n]*{" text)))
                       (ignore-errors (json-parse-string text :object-type 'hash-table :null-object nil :false-object nil)))))))
    (when (hash-table-p obj)
      (romacs-agent--agy-non-blank (or (romacs-agent--value (gethash "conversationId" obj))
                                       (romacs-agent--value (gethash "conversation_id" obj)))))))

(defun romacs-agent--agy-tool-message-input (args subagents &optional retired)
  "Convert `send_message' ARGS into a `Message subagent' input object."
  (let* ((recipient (romacs-agent--value (gethash "Recipient" args)))
         (entry (or (romacs-agent--agy-subagent-entry subagents recipient)
                    (romacs-agent--agy-subagent-entry retired recipient)))
         (input (romacs-mcp--object "recipient" (or recipient "")
                                    "message" (or (romacs-agent--value (gethash "Message" args)) ""))))
    (when (nth 2 entry) (puthash "recipient_title" (nth 2 entry) input))
    input))

(defun romacs-agent--agy-tool-manage-input (args)
  "Convert `manage_subagents' ARGS into a `Manage subagents' input object."
  (let ((input (romacs-mcp--object "action" (or (romacs-agent--value (gethash "Action" args)) "list")))
        (ids (romacs-agent--value (gethash "ConversationIds" args))))
    (when (vectorp ids) (puthash "conversation_ids" ids input))
    input))

(defun romacs-agent--agy-tool-define-input (args)
  "Convert `define_subagent' ARGS into a `Define subagent' input object."
  (let ((input (romacs-mcp--object "name" (or (romacs-agent--value (gethash "Name" args)) "subagent")))
        (desc (romacs-agent--value (gethash "Description" args))))
    (when (stringp desc) (puthash "description" desc input))
    input))

(defun romacs-agent--agy-tool (update &optional subagents retired resolved-name)
  "Return (NAME INPUT) for ACP tool_call/tool_call_update UPDATE.
SUBAGENTS and RETIRED are the driver state's active and completed subagent
lists, when available.  RESOLVED-NAME overrides name/title extraction."
  (let ((name (or resolved-name (romacs-agent--agy-update-tool-name update) "tool"))
        (args (or (and (hash-table-p (gethash "args" update)) (gethash "args" update))
                  (and (hash-table-p (gethash "rawInput" update)) (gethash "rawInput" update))
                  (romacs-mcp--object))))
    (pcase name
      ("run_command"
       (list "Bash" (romacs-mcp--object "command" (or (romacs-agent--value (gethash "CommandLine" args))
                                                      (romacs-agent--value (gethash "title" update)) "")
                                        "description" (romacs-agent--value (gethash "toolSummary" args)))))
      ("read_file" (list "Read" (romacs-agent--agy-tool-read-input args)))
      ("edit_file"
       (list "Edit" (romacs-mcp--object "file_path" (or (romacs-agent--value (gethash "Path" args)) "")
                                        "old_string" (or (romacs-agent--value (gethash "Target" args)) "")
                                        "new_string" (or (romacs-agent--value (gethash "Replacement" args)) ""))))
      ("write_file"
       (list "Write" (romacs-mcp--object "file_path" (or (romacs-agent--value (gethash "Path" args)) "")
                                         "content" (or (romacs-agent--value (gethash "Content" args)) ""))))
      ("grep_search"
       (list "Grep" (romacs-mcp--object "pattern" (or (romacs-agent--value (gethash "Query" args)) "")
                                        "path" (romacs-agent--value (gethash "SearchPath" args)))))
      ("find_by_name"
       (list "Glob" (romacs-mcp--object "pattern" (or (romacs-agent--value (gethash "Pattern" args)) "")
                                        "path" (romacs-agent--value (gethash "SearchDirectory" args)))))
      ("search_web" (list "WebSearch" (romacs-mcp--object "query" (or (romacs-agent--value (gethash "query" args)) ""))))
      ("read_url" (list "WebFetch" (romacs-mcp--object "url" (or (romacs-agent--value (gethash "Url" args))
                                                                 (romacs-agent--value (gethash "url" args)) ""))))
      ("invoke_subagent" (list "Agent" (romacs-agent--agy-tool-subagent-input args)))
      ("send_message" (list "Message subagent" (romacs-agent--agy-tool-message-input args subagents retired)))
      ("manage_subagents" (list "Manage subagents" (romacs-agent--agy-tool-manage-input args)))
      ("define_subagent" (list "Define subagent" (romacs-agent--agy-tool-define-input args)))
      (_ (list name args)))))

(defun romacs-agent--agy-content-text (content)
  "Extract text from an ACP content vector or object."
  (cond
   ((stringp content) content)
   ((hash-table-p content)
    (or (romacs-agent--value (gethash "text" content))
        (when-let* ((inner (romacs-agent--value (gethash "content" content))))
          (romacs-agent--agy-content-text inner))
        ""))
   ((vectorp content)
    (mapconcat #'romacs-agent--agy-content-text content ""))
   (t "")))

(defun romacs-agent--agy-output (update)
  "Extract tool output string from ACP tool_call_update UPDATE."
  (let ((raw (romacs-agent--value (gethash "rawOutput" update)))
        (content (romacs-agent--value (gethash "content" update))))
    (cond
     ((stringp raw) raw)
     ((hash-table-p raw)
      (or (and (stringp (gethash "output" raw)) (gethash "output" raw))
          (and (stringp (gethash "text" raw)) (gethash "text" raw))
          (and (stringp (gethash "error" raw)) (gethash "error" raw))
          (and (hash-table-p (gethash "error" raw)) (romacs-agent--value (gethash "message" (gethash "error" raw))))
          (romacs-agent--json raw)))
     (content (romacs-agent--agy-content-text content))
     (t ""))))

(defun romacs-agent--agy-update-steps-entries (args)
  "Convert `update_steps' ARGS into an ACP plan entries vector, or nil."
  (when-let* ((steps (and (hash-table-p args) (romacs-agent--value (gethash "steps" args))))
              ((vectorp steps))
              ((> (length steps) 0)))
    (let ((entries
           (cl-loop for step across steps
                    when (and (hash-table-p step) (stringp (romacs-agent--value (gethash "title" step))))
                    collect (let ((st (romacs-agent--value (gethash "status" step))))
                              (romacs-mcp--object
                               "content" (romacs-agent--value (gethash "title" step))
                               "status" (cond ((equal st "done") "completed")
                                              ((stringp st) st)
                                              (t "pending")))))))
      (when entries (vconcat entries)))))

(defun romacs-agent--agy-tool-has-input-p (update)
  "Whether ACP tool_call/tool_call_update UPDATE carries input arguments."
  (or (hash-table-p (gethash "args" update))
      (not (null (romacs-agent--value (gethash "rawInput" update))))))

(defun romacs-agent--agy-tool-failed-p (status update)
  "Whether ACP tool UPDATE with STATUS failed, including non-zero shell exit."
  (or (member status '("failed" "cancelled" "error"))
      (when (equal status "completed")
        (let* ((raw (romacs-agent--value (gethash "rawOutput" update)))
               (code (and (hash-table-p raw)
                          (or (romacs-agent--value (gethash "exitCode" raw))
                              (romacs-agent--value (gethash "exit_code" raw))))))
          (and (integerp code) (/= code 0))))))

;;; Background tools

(defconst romacs-agent--agy-bg-tool-names '("run_command" "schedule" "run_workflow")
  "Antigravity tool names that may continue running in the background.")

(defun romacs-agent--agy-bg-title (raw-name input)
  "What the row of tool RAW-NAME, run in the background with INPUT, says:
its description, else its command's first line, else RAW-NAME."
  (let ((input (and (hash-table-p input) input)))
    (or (romacs-agent--agy-non-blank (and input (gethash "description" input)))
        (and input (romacs-agent--agy-non-blank (romacs-agent-shell-command (gethash "command" input) t)))
        raw-name)))

(defun romacs-agent--agy-promote-bg-tools (state)
  "Promote `:bg-candidates' in STATE out of `:open-tools' into `:bg-tools'.
Return a handshake state patch plist when any candidate moved, or nil."
  (when-let* ((cands (plist-get state :bg-candidates)))
    (let ((open (cl-remove-if (lambda (id) (assoc id cands)) (plist-get state :open-tools)))
          (bg (romacs-agent--agy-keep-seen (plist-get state :bg-tools) (mapcar #'car cands))))
      (list :open-tools open :bg-candidates nil :bg-tools bg))))

(defun romacs-agent--agy-bg-started (state)
  "The worker `task' events of the `:bg-candidates' in STATE that move to
the background (`romacs-agent--agy-promote-bg-tools'): a command running
there is a worker of its session, its row in the chat, until it ends."
  (mapcar (lambda (cand)
            (list :type 'task :id (car cand) :state 'started :background t :title (cdr cand)))
          (reverse (plist-get state :bg-candidates))))

(defun romacs-agent--agy-tool-bg-patch (state id raw-name ended &optional title)
  "Build `:open-tools', `:bg-candidates', and `:bg-tools' patch for tool ID.
RAW-NAME is the normalized tool name; ENDED is non-nil when the call ended.
A candidate is (ID . TITLE), TITLE what its row says once in the background."
  (let* ((open (plist-get state :open-tools))
         (cands (plist-get state :bg-candidates))
         (bg (plist-get state :bg-tools))
         (in-bg (member id bg))
         (next-open (cond (ended (remove id open))
                          ((or in-bg (member id open)) open)
                          (t (cons id open))))
         (next-cands (cond (ended (cl-remove id cands :key #'car :test #'equal))
                           ((and (not in-bg)
                                 (member raw-name romacs-agent--agy-bg-tool-names)
                                 (not (assoc id cands)))
                            (cons (cons id (or title raw-name)) cands))
                           (t cands)))
         (next-bg (if ended (remove id bg) bg)))
    (append (unless (equal next-open open) (list :open-tools next-open))
            (unless (equal next-cands cands) (list :bg-candidates next-cands))
            (unless (equal next-bg bg) (list :bg-tools next-bg)))))

(defun romacs-agent--agy-pending-tools-next (pending id raw-name input ended)
  "Update PENDING tool alist for ID with RAW-NAME and INPUT when ENDED."
  (let ((rest (cl-remove id pending :key #'car :test #'equal)))
    (if (and (not ended)
             (member raw-name '("invoke_subagent" "send_message" "manage_subagents" "update_steps")))
        (cons (cons id (cons raw-name input)) rest)
      rest)))

(defun romacs-agent--agy-tool-patch (state id raw-name input shown ended)
  "Build handshake state patch for tool ID under STATE."
  (let* ((pending (plist-get state :pending-tools))
         (next-pending (romacs-agent--agy-pending-tools-next pending id raw-name input ended)))
    (append (when (and (not shown) (plist-get state :limit-notice)) '(:limit-notice nil))
            (romacs-agent--agy-tool-bg-patch state id raw-name ended
                                             (romacs-agent--agy-bg-title raw-name input))
            (unless (equal next-pending pending) (list :pending-tools next-pending))
            (when (plist-get state :waiting-bg) '(:waiting-bg nil)))))

;;; Subagent tasks

(defun romacs-agent--agy-end-subagents (state end-state &optional prompt-id existing-ids)
  "Task and state events ending active subagents in STATE with END-STATE.
When PROMPT-ID is non-nil, only entries launched in PROMPT-ID (or with no
recorded prompt id) are ended.  EXISTING-IDS are recorded into
`:seen-subagents' when no active entries remain."
  (when-let* ((subagents (plist-get state :subagents)))
    (let ((ending nil)
          (remaining nil))
      (dolist (entry subagents)
        (if (or (null prompt-id) (null (nth 3 entry)) (equal (nth 3 entry) prompt-id))
            (push entry ending)
          (push entry remaining)))
      (when ending
        (let* ((ending (nreverse ending))
               (remaining (nreverse remaining))
               (ended-ids (delq nil (mapcar #'cadr ending)))
               (seen (romacs-agent--agy-keep-seen
                      (plist-get state :seen-subagents)
                      (if remaining ended-ids (append existing-ids ended-ids))))
               (retired (if (eq end-state 'completed)
                            (romacs-agent--agy-keep-retired (plist-get state :retired-subagents) ending)
                          (plist-get state :retired-subagents))))
          (cons (list :type 'handshake
                      :state (list :subagents remaining :seen-subagents seen
                                   :retired-subagents retired :brain-stamp nil))
                (mapcar (lambda (entry)
                          (list :type 'task :id (car entry) :state end-state :subagent t))
                        ending)))))))

(defun romacs-agent--agy-subagent-start (raw-name id input update shown failed state)
  "Task and state events starting a subagent for RAW-NAME call ID."
  (when (and (equal raw-name "invoke_subagent") (not shown) (not failed))
    (let* ((title (or (and (hash-table-p input) (gethash "description" input)) "subagent"))
           (conv-id (romacs-agent--agy-subagent-conv-id update))
           (entry (list id conv-id title (plist-get state :prompt)))
           (next (append (cl-remove id (plist-get state :subagents) :key #'car :test #'equal)
                         (list entry)))
           (seen (plist-get state :seen-subagents))
           (patch (append (list :subagents next :brain-stamp nil)
                          (when (and conv-id (member conv-id seen))
                            (list :seen-subagents (remove conv-id seen))))))
      (list (list :type 'handshake :state patch)
            (list :type 'task :id id :task id :state 'started :subagent t :background t :title title)))))

(defun romacs-agent--agy-subagent-kill (subagents ids &optional seen retired)
  "Task and state events stopping SUBAGENTS or dropping RETIRED matched by IDS."
  (when (vectorp ids)
    (let* ((targets (append ids nil))
           (stopped nil) (remaining nil)
           (next-retired (cl-remove-if (lambda (e)
                                         (or (member (car e) targets)
                                             (and (nth 1 e) (member (nth 1 e) targets))))
                                       retired)))
      (dolist (entry subagents)
        (if (or (member (car entry) targets) (and (nth 1 entry) (member (nth 1 entry) targets)))
            (push entry stopped)
          (push entry remaining)))
      (cond
       (stopped
        (let* ((stopped (nreverse stopped))
               (next-seen (romacs-agent--agy-keep-seen seen (delq nil (mapcar #'cadr stopped)))))
          (cons (list :type 'handshake
                      :state (list :subagents (nreverse remaining) :seen-subagents next-seen
                                   :retired-subagents next-retired :brain-stamp nil))
                (mapcar (lambda (entry) (list :type 'task :id (car entry) :state 'stopped :subagent t))
                        stopped))))
       ((not (equal next-retired retired))
        (list (list :type 'handshake :state (list :retired-subagents next-retired))))))))

(defun romacs-agent--agy-subagent-send-message (state input)
  "Task and state events after `send_message' with INPUT under STATE.
Updates an active subagent's activity, or revives a previously completed
subagent back into `:subagents'."
  (let* ((subagents (plist-get state :subagents))
         (retired (plist-get state :retired-subagents))
         (recipient (and (hash-table-p input) (romacs-agent--agy-non-blank (gethash "recipient" input))))
         (active (romacs-agent--agy-subagent-entry subagents recipient))
         (old (unless active (romacs-agent--agy-subagent-entry retired recipient))))
    (cond
     (active
      (list (list :type 'handshake :state '(:brain-stamp nil))
            (list :type 'task :id (car active) :state 'progress :subagent t :activity "Message sent")))
     (old
      (let* ((tid (car old)) (cid (nth 1 old)) (title (nth 2 old))
             (entry (list tid cid title (plist-get state :prompt)))
             (next (append subagents (list entry)))
             (seen (remove cid (plist-get state :seen-subagents))))
        (list (list :type 'handshake :state (list :subagents next :seen-subagents seen :brain-stamp nil))
              (list :type 'task :id tid :task tid :state 'started :subagent t :background t :title title)
              (list :type 'task :id tid :state 'progress :subagent t :activity "Message sent")))))))

(defun romacs-agent--agy-subagent-ended (raw-name id input update shown ended failed state)
  "Task and state events after RAW-NAME call ID ends with ENDED and FAILED."
  (let ((subagents (plist-get state :subagents))
        (seen (plist-get state :seen-subagents)))
    (when ended
      (pcase raw-name
        ("invoke_subagent"
         (when-let* ((shown) (existing (assoc id subagents)))
           (cond
            (failed
             (let ((next-seen (romacs-agent--agy-keep-seen seen (delq nil (list (nth 1 existing))))))
               (list (list :type 'handshake
                           :state (list :subagents (cl-remove id subagents :key #'car :test #'equal)
                                        :seen-subagents next-seen :brain-stamp nil))
                     (list :type 'task :id id :state 'failed :subagent t))))
            ((when-let* ((conv-id (romacs-agent--agy-subagent-conv-id update))
                         ((not (equal conv-id (nth 1 existing)))))
               (let ((next (mapcar (lambda (e)
                                     (if (equal (car e) id)
                                         (list id conv-id (nth 2 e) (nth 3 e))
                                       e))
                                   subagents)))
                 (list (list :type 'handshake
                             :state (list :subagents next :seen-subagents (remove conv-id seen) :brain-stamp nil)))))))))
        ("send_message" (unless failed (romacs-agent--agy-subagent-send-message state input)))
        ("manage_subagents"
         (when (and (not failed) (hash-table-p input))
           (pcase (gethash "action" input)
             ("kill_all"
              (append (romacs-agent--agy-end-subagents state 'stopped)
                      (when (plist-get state :retired-subagents)
                        (list (list :type 'handshake :state '(:retired-subagents nil))))))
             ("kill" (romacs-agent--agy-subagent-kill
                      subagents (gethash "conversation_ids" input) seen
                      (plist-get state :retired-subagents))))))))))

(provide 'romacs-agent-agy-tools)
;;; romacs-agent-agy-tools.el ends here
