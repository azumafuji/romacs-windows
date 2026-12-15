;;; romacs-agent-claude-messages.el --- Claude Code message blocks -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; The journal and the native transcript share user and assistant messages.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'romacs-agent-incoming)
(require 'romacs-agent-record)
(require 'romacs-agent-transcript)
(require 'romacs-agent-transport)

(defconst romacs-agent--claude-peer-open
  "\\`[ \t\n]*<cross-session-message\\(\\(?: [^>\n]*\\)?\\)>\n?"
  "The head of a message another Claude Code session sent this one, its
attributes in group 1.")

(defun romacs-agent--claude-attribute (attributes name)
  "The value of attribute NAME in ATTRIBUTES, an envelope's, or nil."
  (and (string-match (format "\\(?:\\`\\| \\)%s=\"\\([^\"]*\\)\"" (regexp-quote name)) attributes)
       (match-string 1 attributes)))

(defun romacs-agent--claude-peer (line text)
  "The `input' event of TEXT, LINE's, when another Claude Code session sent
it (its own channel's <cross-session-message> envelope), else nil.  Its
record is an external sender's, addressed by the envelope's from: what
the model's SendMessage answers it by.  Its id is LINE's own, the same on
every replay."
  (when (string-match romacs-agent--claude-peer-open text)
    (let* ((attributes (match-string 1 text))
           (body (string-trim-right (substring text (match-end 0)) "\n?</cross-session-message>[ \t\n]*"))
           (address (romacs-agent--claude-attribute attributes "from"))
           (from (list :name (or (romacs-agent--claude-attribute attributes "from-name") address)
                       :address address
                       :claude-session (romacs-agent--claude-attribute attributes "from-session")))
           (uuid (romacs-agent--value (gethash "uuid" line)))
           (id (concat "m-" (or uuid (secure-hash 'md5 text))))
           (message (romacs-agent-make-message id "external" from nil body))
           (time (romacs-agent-transcript--time (gethash "timestamp" line))))
      (list (list :type 'input :text body :messages (list (append message (list :time time))))))))

(defun romacs-agent--claude-reply-line (address)
  "Claude Code's reply instruction for an external peer at ADDRESS."
  (format "Reply to this message with SendMessage(to=\"%s\", message=...)."
          (romacs-agent--attribute address)))

(defun romacs-agent--claude-notification (text)
  "TEXT, a user's turn Claude Code wrote itself, read as its notification
of a background task (<task-notification>): (:from :state :text), or nil."
  (when (and (stringp text) (string-match-p "\\`[ \t\n]*<task-notification>" text))
    (let ((tag (lambda (name) (and (string-match (format "<%s>\\(\\(?:.\\|\n\\)*?\\)</%s>" name name) text)
                                   (string-trim (match-string 1 text))))))
      (list :from "background task" :state (funcall tag "status")
            :text (or (funcall tag "summary") (funcall tag "result") "")
            ;; RET shows all of it, its result too.
            :full text))))

(defun romacs-agent--claude-incoming (text)
  "TEXT, a user's turn nobody typed, as what came from elsewhere: Claude
Code's notification, another session's message or a task's wakes
\(`romacs-agent-incoming-of'), each a plist; nil for none."
  (if-let* ((notification (romacs-agent--claude-notification text)))
      (list notification)
    (romacs-agent-incoming-of text)))

(defun romacs-agent--claude-arrivals (text parent)
  "Decode notifications and messages in TEXT from PARENT as arrivals."
  (mapcar (lambda (incoming) (append (list :type 'arrival :parent parent) incoming))
          (romacs-agent--claude-incoming text)))

(defun romacs-agent--claude-injected (text parent)
  "The events of TEXT, a turn nobody typed: what came from elsewhere, as
`arrival' events, else a local command's output.  The compaction's own
\"Compacted\" is already said by its row."
  (or (romacs-agent--claude-arrivals text parent)
      (let ((output (string-trim (replace-regexp-in-string "</?local-command-\\(?:stdout\\|stderr\\)>" "" text))))
        (unless (member output '("" "Compacted"))
          (list (list :type 'status :text output :parent parent))))))

(defconst romacs-agent--claude-subagent-tools '("Agent" "Task")
  "Claude Code tool names that spawn an internal subagent.")

(defun romacs-agent--claude-subagent-tool (name input)
  "Return (:title TITLE :type TYPE) when Claude tool NAME with INPUT spawns
a subagent, else nil."
  (when (member name romacs-agent--claude-subagent-tools)
    (list :title (and (hash-table-p input) (or (gethash "description" input) "task"))
          :type (and (hash-table-p input) (gethash "subagent_type" input)))))

(defun romacs-agent--claude-tool-error (output)
  "Strip Claude Code's `<tool_use_error>' wrapper tags from OUTPUT."
  (string-trim (replace-regexp-in-string "</?tool_use_error>" "" (or output ""))))

(defun romacs-agent--claude-message-events (message parent streamed)
  "Decode a Claude assistant MESSAGE from PARENT, already STREAMED when non-nil."
  (let* ((id (gethash "id" message)) (text nil)
         (usage (and (not parent) (gethash "usage" message)))
         (speed (and (hash-table-p usage) (gethash "speed" usage))))
    (append
     (when (hash-table-p usage)
       (list (list :type 'handshake :state (list :speed (and (member speed '("standard" "fast" "ultrafast")) speed)))
             (list :type 'usage :context-used (+ (or (gethash "input_tokens" usage) 0)
                                                 (or (gethash "cache_read_input_tokens" usage) 0)
                                                 (or (gethash "cache_creation_input_tokens" usage) 0)))))
     (cl-loop for block across (gethash "content" message)
              for btype = (gethash "type" block)
              when (equal btype "text") do (setq text t)
              when (and (equal btype "thinking") (not streamed))
              collect (list :type 'thinking :text (gethash "thinking" block) :parent parent)
              when (and (equal btype "text") (not streamed))
              collect (list :type 'delta :text (gethash "text" block) :parent parent :message id)
              when (equal btype "tool_use")
              collect (let* ((tname (gethash "name" block))
                             (tinput (gethash "input" block))
                             (sub (romacs-agent--claude-subagent-tool tname tinput)))
                        (append (list :type 'tool :state 'started :id (gethash "id" block)
                                      :name tname :input tinput :parent parent)
                                (when sub (list :subagent sub)))))
     ;; The message's text is whole: its view may render it once.
     (when text (list (list :type 'message-end :message id :parent parent))))))

(defun romacs-agent--claude-tool-result-p (blocks)
  "Return non-nil if BLOCKS include a tool result, even among text blocks."
  (cl-some (lambda (block)
             (and (hash-table-p block) (equal (gethash "type" block) "tool_result")))
           blocks))

(defun romacs-agent--claude-user-events (line parent compacting)
  "Decode a Claude Code user LINE from PARENT, with its prior COMPACTING state."
  (let ((content (gethash "content" (gethash "message" line))))
    (cond
     ;; The synthetic line right after a boundary is its summary: a
     ;; string from /compact, text blocks from an automatic compaction.
     ((and compacting (eq (gethash "isSynthetic" line) t))
      (list (list :type 'compacted :text (romacs-agent--text-of content))))
     ;; Another Claude Code session's message, to this session's own
     ;; conversation: an input, said to be theirs.
     ((and (not parent)
           ;; Text, never a tool's result: those are most of these lines.
           (or (stringp content)
               (and (> (length content) 0) (equal (gethash "type" (aref content 0)) "text")))
           (romacs-agent--claude-peer line (romacs-agent--text-of content))))
     ((stringp content) (romacs-agent--claude-injected content parent))
     ;; Text blocks of what came from elsewhere (no tool's result).
     ((and (not (romacs-agent--claude-tool-result-p content))
           (romacs-agent--claude-arrivals (romacs-agent--text-of content) parent)))
     (t
      (cl-loop for block across content
               for btype = (gethash "type" block)
               when (equal btype "tool_result")
               collect (let* ((failed (eq (gethash "is_error" block) t))
                              (raw (romacs-agent--text-of (gethash "content" block))))
                         (list :type 'tool :state (if failed 'failed 'completed)
                               :id (gethash "tool_use_id" block)
                               :output (if failed (romacs-agent--claude-tool-error raw) raw)
                               :parent parent))
               when (equal btype "text")
               collect (list :type 'status :text (gethash "text" block) :parent parent))))))

(provide 'romacs-agent-claude-messages)
;;; romacs-agent-claude-messages.el ends here
