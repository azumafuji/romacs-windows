;;; romacs-agent-codex-tools.el --- Codex tool and worker events -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Code:

(require 'cl-lib)
(require 'romacs-agent-record)
(require 'romacs-agent-shell)
(require 'romacs-agent-transport)

(defun romacs-agent--codex-action (actions)
  "A short title for one known command in ACTIONS, or nil for a script."
  (when-let* (((vectorp actions)) ((= 1 (length actions)))
              (action (aref actions 0)) ((hash-table-p action)))
    (let ((path (romacs-agent--value (gethash "path" action)))
          (query (gethash "query" action))
          (name (gethash "name" action)))
      (pcase (gethash "type" action)
        ("read" (and (stringp name) (concat "Read " name)))
        ("listFiles" (if (stringp path) (concat "List " path) "List files"))
        ("search" (and (stringp query)
                       (concat "Search " query (when (stringp path) (concat " in " path)))))))))

(defun romacs-agent--codex-shell-input (item)
  "Keep ITEM's command intact, with its single action as a title when known."
  (let ((input (romacs-mcp--object "command" (gethash "command" item))))
    (when-let* ((title (romacs-agent--codex-action (gethash "commandActions" item))))
      (puthash "summary" title input))
    input))

(defun romacs-agent--codex-tool (item)
  "An item's tool name and input, for the tool block."
  (pcase (gethash "type" item)
    ("commandExecution" (list "Bash" (romacs-agent--codex-shell-input item)))
    ("mcpToolCall" (list (format "mcp__%s__%s" (gethash "server" item) (gethash "tool" item))
                         (gethash "arguments" item)))
    ("dynamicToolCall" (list (gethash "tool" item) (gethash "arguments" item)))
    ("fileChange" (list "Edit" (romacs-mcp--object "changes" (gethash "changes" item))))
    ("webSearch" (list "WebSearch" (romacs-mcp--object "query" (gethash "query" item))))
    ("collabAgentToolCall"
     (list (pcase (gethash "tool" item)
             ("spawnAgent" "Start subagent") ("sendInput" "Message subagent")
             ("resumeAgent" "Resume subagent") ("wait" "Wait for subagents")
             ("closeAgent" "Close subagent") (_ "Subagent action"))
           (romacs-mcp--object "prompt" (gethash "prompt" item :null)
                               "receivers" (gethash "receiverThreadIds" item []))))
    (type (list type nil))))

(defun romacs-agent--codex-output (item)
  (let ((output (or (romacs-agent--value (gethash "aggregatedOutput" item))
                    (romacs-agent--value (gethash "result" item))
                    (romacs-agent--value (gethash "contentItems" item))
                    (romacs-agent--value (gethash "error" item)) "")))
    (cond ((stringp output) output)
          ((vectorp output) (romacs-agent--text-of output))
          ((and (hash-table-p output) (gethash "content" output)) (romacs-agent--text-of (gethash "content" output)))
          ((and (hash-table-p output) (gethash "message" output)) (gethash "message" output))
          (t (romacs-agent--json output)))))

(defun romacs-agent--codex-tool-events (id item completed shown)
  "Decode tool ITEM by ID, whose start is already SHOWN and whose end is COMPLETED."
  (let ((started (unless shown
                   (pcase-let ((`(,name ,input) (romacs-agent--codex-tool item)))
                     (list (list :type 'tool :state 'started :id id :name name :input input)))))
        (failed (or (member (gethash "status" item) '("failed" "declined"))
                    (eq (gethash "success" item) :false)
                    (let ((exit (gethash "exitCode" item))) (and (integerp exit) (/= 0 exit))))))
    (append started
            (when completed
              (list (list :type 'tool :state (if failed 'failed 'completed) :id id
                          ;; Its input as it ended: some items fill theirs in
                          ;; only then (a web search's query).
                          :input (cadr (romacs-agent--codex-tool item))
                          :output (romacs-agent--codex-output item)))))))

(defun romacs-agent--codex-agent-event (id state &optional title activity)
  "A worker with ID in STATE, with TITLE and ACTIVITY when supplied."
  (when (and (stringp id) state)
    (list :type 'task :id id :task id :state state :subagent t :background t
          :title title :activity activity)))

(defun romacs-agent--codex-collab-events (item)
  "Worker state snapshots from a completed collaboration ITEM."
  (let ((states (gethash "agentsStates" item))
        (tool (gethash "tool" item))
        (title (and (equal (gethash "tool" item) "spawnAgent")
                    (romacs-agent--value (gethash "prompt" item)))))
    (when (hash-table-p states)
      (cl-loop for id in (sort (hash-table-keys states) #'string<)
               for snapshot = (gethash id states)
               for state = (and (hash-table-p snapshot)
                                (pcase (gethash "status" snapshot)
                                  ((or "pendingInit" "running")
                                   (when (member tool '("spawnAgent" "resumeAgent" "sendInput")) 'started))
                                  ("completed" 'completed)
                                  ((or "errored" "notFound") 'failed)
                                  ((or "interrupted" "shutdown") 'stopped)))
               for event = (romacs-agent--codex-agent-event id state title)
               when event collect event))))

(defun romacs-agent--codex-activity-event (item)
  "The worker lifecycle event of an app-server activity ITEM, if known."
  (let* ((kind (gethash "kind" item))
         (title (romacs-agent--value (gethash "agentPath" item)))
         (state (pcase kind ("started" 'started) ("interacted" 'progress)
                            ("interrupted" 'stopped) ("completed" 'completed)))
         (event (romacs-agent--codex-agent-event (gethash "agentThreadId" item) state
                                                 (and (stringp title) (file-name-nondirectory title))
                                                 (and (eq state 'progress) "Message sent"))))
    (if (and event (memq state '(completed stopped))) (plist-put event :summary title) event)))

(defun romacs-agent--codex-child-progress (thread method params)
  "A progress event for worker THREAD's app-server METHOD and PARAMS."
  (when-let* (((equal method "item/started"))
              (item (gethash "item" params))
              ((hash-table-p item))
              (activity (pcase (gethash "type" item)
                          ("commandExecution" (romacs-agent-shell-title (romacs-agent--codex-shell-input item)))
                          ("reasoning" "Thinking")
                          ("agentMessage" "Writing a reply")
                          ((or "fileChange" "webSearch" "mcpToolCall" "dynamicToolCall")
                           (car (romacs-agent--codex-tool item))))))
    (list (romacs-agent--codex-agent-event thread 'progress nil activity))))

(provide 'romacs-agent-codex-tools)
;;; romacs-agent-codex-tools.el ends here
