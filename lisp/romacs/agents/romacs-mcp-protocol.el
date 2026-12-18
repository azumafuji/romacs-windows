;;; romacs-mcp-protocol.el --- Tool registration and request dispatch  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; The registry supplies both the tools clients can discover and the
;; handlers that run their requests.  See romacs-mcp-peer.el for replies.

;;; Code:

(require 'cl-lib)
(require 'romacs-mcp-peer)
(require 'romacs-mcp-arguments)

(defcustom romacs-mcp-full-access t
  "Non-nil means MCP clients may evaluate arbitrary Lisp in this editor.
When non-nil, the `romacs_eval' tool is listed and callable.  It runs
code with the same privileges as the user running the editor, without
a sandbox or confirmation prompt.  When nil, that tool is neither
listed nor callable.  The same applies to the tools named by
`romacs-mcp--full-access-tools'."
  :type 'boolean :group 'romacs-mcp)

(defconst romacs-mcp--modern "2026-07-28")
(defconst romacs-mcp--full-access-tools '("romacs_eval" "romacs_option_set" "romacs_option_save" "romacs_live_update"
                                           "romacs_live_test" "term_open" "term_send" "term_run")
  "Tools available only while `romacs-mcp-full-access' is non-nil.
Setting an option, loading source Lisp, or running shells is evaluation.")
(defconst romacs-mcp--legacy-versions '("2025-11-25" "2025-06-18")
  "Supported handshake versions, newest first; both use legacy envelopes.")

(defvar romacs-mcp-tools nil
  "Plain alist of NAME and tool plist.
Each plist has :description, :schema, :handler and optional :annotations.
Use `romacs-mcp-register-tool' to replace an entry.  Handlers receive a JSON
object hash table and return a JSON value.  Clients are told when the list
changes (`romacs-mcp--tools-changed'), as the listChanged capability says.")

(defvar romacs-mcp-methods (make-hash-table :test #'equal)
  "JSON-RPC methods beyond MCP's, by name: each a function of the peer and
the params object returning the result, or `romacs-mcp-hold''s handle's
promise to answer later.  They need no MCP initialization: clients of the
native endpoint (`romacs-server') call them directly.")
(defvar romacs-mcp-call-function (lambda (_peer _id _name run) (funcall run))
  "How a tool call runs: a function of the peer, the request id, the tool's
name and a function of no arguments that runs it and returns its value.
romacs-agent-tools.el records each session's calls through it.")

(define-error 'romacs-mcp-protocol-error "MCP protocol error")

(defun romacs-mcp-register-method (name handler)
  "Answer JSON-RPC method NAME with HANDLER, a function of peer and params."
  (puthash name handler romacs-mcp-methods))

(defun romacs-mcp--fail (code message &optional data)
  "Signal protocol CODE with MESSAGE and optional DATA."
  (signal 'romacs-mcp-protocol-error (list code message data)))

(defun romacs-mcp-register-tool (name description schema handler &optional annotations)
  "Register a named tool with a JSON schema and handler.
NAME identifies the tool; DESCRIPTION documents it (a string, or a function
of no arguments giving it as things are when the tools are listed); SCHEMA
describes inputs.
HANDLER receives a JSON object and returns a JSON value.  Optional ANNOTATIONS
are descriptive hints, not permissions.  Registering NAME again
replaces the old entry."
  (unless (and (stringp name) (string-match-p "\\`[A-Za-z0-9_.-]+\\'" name)
               (<= (length name) 128) (or (stringp description) (functionp description))
               (hash-table-p schema) (equal (gethash "type" schema) "object")
               (functionp handler))
    (error "Invalid MCP tool registration"))
  (setf (alist-get name romacs-mcp-tools nil nil #'equal)
        (list :description description :schema schema :handler handler
              :annotations annotations))
  (romacs-mcp--tools-changed))

;;; Subscriptions

(defvar romacs-mcp--tools-telling nil
  "Whether clients are to be told the tools changed, once this command ends.")

(defvar romacs-mcp--subscriptions nil
  "The held subscriptions/listen requests that asked for toolsListChanged.")

(defun romacs-mcp--tools-changed (&rest _)
  "Tell clients that the tools changed, once the running command ends: a
file's load registers many.  None connected: one that connects lists them."
  (when (and romacs-mcp--peers (not romacs-mcp--tools-telling))
    (setq romacs-mcp--tools-telling t)
    (run-at-time 0 nil #'romacs-mcp--tell-tools-changed)))

(defun romacs-mcp--tell-tools-changed ()
  "Send notifications/tools/list_changed on each live subscription
\(stateless clients), tagged with its id, and to each initialized peer
\(clients of the 2025 protocol); forget subscriptions that ended."
  (setq romacs-mcp--tools-telling nil)
  (setq romacs-mcp--subscriptions
        (cl-remove-if-not (lambda (listen) (and (not (plist-get listen :cancelled))
                                                (romacs-mcp--live-p (plist-get listen :peer)
                                                                    (plist-get listen :generation))))
                          romacs-mcp--subscriptions))
  (dolist (listen romacs-mcp--subscriptions)
    (romacs-mcp--send listen (romacs-mcp--subscription-message
                              listen "notifications/tools/list_changed" (romacs-mcp--object))))
  (dolist (peer romacs-mcp--peers)
    (when (eq (process-get peer 'legacy) 'ready)
      (romacs-mcp--send (list :peer peer :generation romacs-mcp--generation)
                        (romacs-mcp--object "jsonrpc" "2.0" "method" "notifications/tools/list_changed")))))

(defun romacs-mcp--subscription-message (listen method params)
  "Notification METHOD with PARAMS on the subscription LISTEN opened."
  (puthash "_meta" (romacs-mcp--object "io.modelcontextprotocol/subscriptionId"
                                       (gethash "id" (plist-get listen :message)))
           params)
  (romacs-mcp--object "jsonrpc" "2.0" "method" method "params" params))

(defun romacs-mcp--listen (params)
  "Open a subscriptions/listen stream: held, never answered while it
lasts, acknowledged with the part of PARAMS' filter served (the tool
list's changes)."
  (let* ((listen (romacs-mcp-hold))
         (wanted (gethash "notifications" params))
         (tools (and (hash-table-p wanted) (eq (gethash "toolsListChanged" wanted) t))))
    (when tools (push listen romacs-mcp--subscriptions))
    (romacs-mcp--send listen (romacs-mcp--subscription-message
                              listen "notifications/subscriptions/acknowledged"
                              (romacs-mcp--object "notifications"
                                                  (if tools (romacs-mcp--object "toolsListChanged" t)
                                                    (romacs-mcp--object)))))
    nil))

;; What may be listed changes with it.
(add-variable-watcher 'romacs-mcp-full-access #'romacs-mcp--tools-changed)

;;; Tool schemas and discovery

(defun romacs-mcp--schema (properties required)
  "Return a closed object schema from PROPERTIES and REQUIRED field names."
  (romacs-mcp--object
   "type" "object" "properties"
   (apply #'romacs-mcp--object
          (cl-loop for (name . type) in properties
                   append (list name (romacs-mcp--object "type" type))))
   "required" (vconcat required) "additionalProperties" :false))

(defun romacs-mcp--server-text ()
  "This server as a refused argument names it: its instance, its build's directory."
  (format "instance %s, build at %s" (gethash "instance" (romacs-mcp-identity))
          (abbreviate-file-name (or (getenv "ROMACS_RUNTIME_ROOT") invocation-directory))))

(defun romacs-mcp--arguments (schema arguments)
  "Validate ARGUMENTS against the supported object subset of SCHEMA.
Require fields, primitive types and closed properties; return ARGUMENTS.
Custom handlers own additional constraints, including nested JSON Schema."
  (unless (hash-table-p arguments) (romacs-mcp--fail -32602 "Arguments must be an object"))
  (mapc (lambda (key)
          (when (eq (gethash key arguments :absent) :absent)
            (romacs-mcp--fail -32602 (concat "Missing argument: " key))))
        (gethash "required" schema))
  (maphash
   (lambda (key value)
     (let* ((properties (gethash "properties" schema))
            (property (gethash key properties))
            (type (and property (gethash "type" property))))
       (when (and (not property) (eq (gethash "additionalProperties" schema) :false))
         (romacs-mcp--fail -32602 (romacs-mcp--unknown-argument key properties (romacs-mcp--server-text))))
       (unless (pcase type
                 ("string" (stringp value)) ("integer" (integerp value))
                 ("number" (numberp value)) ("object" (hash-table-p value))
                 ("array" (vectorp value))
                 ("boolean" (memq value '(t :false))) (_ t))
         (romacs-mcp--fail -32602 (concat "Wrong argument type: " key)))))
   arguments)
  arguments)

(defconst romacs-mcp-instructions
  "Romacs, a running Emacs-compatible editor. Start with romacs_identity \
(the instance a fenced call names), romacs_observe (what the frame shows) and \
romacs_eval (Emacs Lisp in the editor). Others: buffers and files \
(romacs_buffer_list/read/edit, romacs_file_write, romacs_visit); input \
(romacs_send_keys, romacs_wait_idle); options (romacs_option_*); agents \
(romacs_delegate_task, romacs_task_*, romacs_orchestrator_capabilities); restart \
(romacs_restart*, romacs_call_outcome); development (romacs_dev_*, romacs_live_*); \
gnosis (gnosis_*); mail (mail_*); terminals (term_*). romacs_help lists them all, one line each."
  "What an MCP client is told at initialization: the entry points and the
tools' groups, short, since every session pays for it.")

(defconst romacs-mcp--tool-groups
  '(("core" "romacs_identity" "romacs_observe" "romacs_eval" "romacs_help")
    ("buffers and files" "romacs_buffer_list" "romacs_buffer_read" "romacs_buffer_edit" "romacs_file_write"
     "romacs_visit")
    ("input" "romacs_send_keys" "romacs_wait_idle")
    ("options" . "romacs_option_")
    ("agents" "romacs_settle" "romacs_delegate_task" "romacs_task_status" "romacs_task_read" "romacs_task_send" "romacs_task_list"
     "romacs_task_watch" "romacs_task_schedule" "romacs_task_switch" "romacs_task_cancel" "romacs_task_adopt" "romacs_task_answer"
     "romacs_orchestrator_capabilities")
    ("restart" "romacs_restart" "romacs_restart_status" "romacs_restart_request" "romacs_call_outcome")
    ("development" "romacs_dev_check" "romacs_dev_guide" "romacs_live_update" "romacs_live_test" "romacs_usage_query")
    ("documents" . "document_") ("browser" . "browser_") ("terminals" . "term_")
    ("gnosis" . "gnosis_") ("mail" . "mail_"))
  "The tools' groups for `romacs_help': names, or a prefix; the rest are other.")

(defun romacs-mcp--description (tool)
  "TOOL's description: a string, or a function giving it as things are now."
  (let ((description (plist-get tool :description)))
    (if (functionp description) (funcall description) description)))

(defun romacs-mcp--help (_arguments)
  "The tools offered, by group, each with its description's first sentence."
  (let ((groups (mapcar (lambda (g) (cons (car g) nil)) romacs-mcp--tool-groups))
        (other nil))
    (dolist (entry (romacs-mcp--available-tools))
      (let* ((name (car entry))
             (line (car (split-string (romacs-mcp--description (cdr entry)) "\\.\\( \\|$\\)\\|\n")))
             (group (car (cl-find-if (lambda (g) (if (stringp (cdr g)) (string-prefix-p (cdr g) name)
                                                    (member name (cdr g))))
                                     romacs-mcp--tool-groups))))
        (if group (push (cons name line) (alist-get group groups nil nil #'equal))
          (push (cons name line) other))))
    (mapconcat (lambda (g)
                 (concat (car g) ":\n"
                         (mapconcat (lambda (tool) (format "  %s  %s" (car tool) (cdr tool)))
                                    (sort (cdr g) (lambda (a b) (string< (car a) (car b)))) "\n")))
               (cl-remove-if-not #'cdr (append groups (and other (list (cons "other" other)))))
               "\n")))

(defun romacs-mcp--available-tools ()
  "Return the registered tools that clients may currently list and call."
  (if romacs-mcp-full-access
      romacs-mcp-tools
    (cl-remove-if (lambda (entry) (member (car entry) romacs-mcp--full-access-tools))
                  romacs-mcp-tools)))

(defun romacs-mcp--normalize-schema (schema)
  "Return SCHEMA with every array node carrying an `items' schema.
OpenAPI-based MCP clients (Gemini / Antigravity) reject array properties
without `items'."
  (if (not (hash-table-p schema))
      schema
    (let ((copy (make-hash-table :test #'equal)))
      (maphash (lambda (key value)
                 (puthash key
                          (cond ((and (equal key "properties") (hash-table-p value))
                                 (let ((props (make-hash-table :test #'equal)))
                                   (maphash (lambda (k v) (puthash k (romacs-mcp--normalize-schema v) props)) value)
                                   props))
                                ((member key '("items" "additionalProperties"))
                                 (romacs-mcp--normalize-schema value))
                                ((and (member key '("anyOf" "oneOf" "allOf")) (vectorp value))
                                 (vconcat (mapcar #'romacs-mcp--normalize-schema value)))
                                (t value))
                          copy))
               schema)
      (when (and (equal (gethash "type" copy) "array") (not (gethash "items" copy)))
        (puthash "items" (romacs-mcp--object) copy))
      copy)))

(defun romacs-mcp--tool-list ()
  "Return deterministic descriptors for the registered tools."
  (vconcat
   (mapcar (lambda (entry)
             (let* ((tool (cdr entry))
                    (object (romacs-mcp--object
                             "name" (car entry) "description" (romacs-mcp--description tool)
                             "inputSchema" (romacs-mcp--normalize-schema (plist-get tool :schema)))))
               (when (plist-get tool :annotations)
                 (puthash "annotations" (plist-get tool :annotations) object))
               object))
           (sort (copy-sequence (romacs-mcp--available-tools))
                 (lambda (a b) (string-lessp (car a) (car b)))))))

;;; Calls and protocol negotiation

(defun romacs-mcp--quitted (failure)
  "Mark the request being admitted as quit when FAILURE is a quit: its
answer is the call's error, and the drain's pass stops after it."
  (when (and (eq (car failure) 'quit) romacs-mcp--active)
    (setf (plist-get romacs-mcp--active :quit) t)))

(defun romacs-mcp--call (params modern)
  "Call the tool named by PARAMS and return the MODERN or legacy envelope.
A deferred result carries MODERN before its optional cleanup."
  (let* ((tool (alist-get (gethash "name" params) (romacs-mcp--available-tools)
                          nil nil #'equal))
         (arguments (gethash "arguments" params (romacs-mcp--object))))
    (unless tool
      (romacs-mcp--failed (plist-get romacs-mcp--active :peer) (gethash "name" params) arguments "Unknown tool" t)
      (romacs-mcp--fail -32602 "Unknown tool"))
    (condition-case failure
        (romacs-mcp--arguments (plist-get tool :schema) arguments)
      (romacs-mcp-protocol-error
       (romacs-mcp--failed (plist-get romacs-mcp--active :peer) (gethash "name" params) arguments (nth 2 failure) t)
       (signal (car failure) (cdr failure))))
    (let* ((failed nil)
           (value (condition-case failure
                      ;; Quit is the call's error (`with-local-quit' would
                      ;; return nil for it): C-g or a deadline tells the caller.
                      (let ((inhibit-quit nil))
                        ;; With no request active (a call made from Lisp), no peer and no id.
                        (funcall romacs-mcp-call-function
                                 (plist-get romacs-mcp--active :peer)
                                 (when-let* ((message (plist-get romacs-mcp--active :message)))
                                   (gethash "id" message nil))
                                 (gethash "name" params)
                                 (lambda () (funcall (plist-get tool :handler) arguments))))
                    ((error quit)
                     (setq failed t)
                     (romacs-mcp--quitted failure)
                     (romacs-mcp--failed (plist-get romacs-mcp--active :peer) (gethash "name" params) arguments
                                         (error-message-string failure) (eq (car failure) 'user-error))
                     (error-message-string failure)))))
      (if (eq (car-safe value) 'romacs-mcp--deferred)
          (list (car value) (nth 1 value) (nth 2 value) modern (nth 3 value))
        (romacs-mcp--result value failed modern)))))

(defun romacs-mcp--modern-p (params)
  "Validate per-request modern metadata in PARAMS and return non-nil."
  (let* ((meta (gethash "_meta" params))
         (version (and (hash-table-p meta) (gethash "io.modelcontextprotocol/protocolVersion" meta))))
    (unless (and (stringp version)
                 (hash-table-p (gethash "io.modelcontextprotocol/clientCapabilities" meta)))
      (romacs-mcp--fail -32602 "Required protocol metadata is missing"))
    (unless (equal version romacs-mcp--modern)
      (romacs-mcp--fail -32022 "Unsupported protocol version"
                         (romacs-mcp--object
                          "supported" (vconcat (list romacs-mcp--modern)
                                              romacs-mcp--legacy-versions)
                          "requested" version)))
    t))

(defun romacs-mcp--method (handler peer params)
  "Answer PEER's JSON-RPC method call with HANDLER's value for PARAMS.
A method's error is its reply: the client prints it."
  (condition-case failure
      (funcall handler peer params)
    (romacs-mcp-protocol-error (signal (car failure) (cdr failure)))
    ((error quit)
     (romacs-mcp--quitted failure)
     (romacs-mcp--fail -32000 (error-message-string failure)))))

(defun romacs-mcp--initialize (peer params)
  "Negotiate PEER's first legacy handshake from PARAMS."
  (let ((version (gethash "protocolVersion" params)))
    (unless (and (stringp version) (> (length version) 0)
                 (hash-table-p (gethash "capabilities" params))
                 (hash-table-p (gethash "clientInfo" params))
                 (not (process-get peer 'legacy)))
      (romacs-mcp--fail -32602 "Expected fresh legacy initialization"))
    (process-put peer 'legacy 'initializing)
    (romacs-mcp--object
     "protocolVersion" (if (member version romacs-mcp--legacy-versions)
                           version (car romacs-mcp--legacy-versions))
     "capabilities" (romacs-mcp--object "tools" (romacs-mcp--object "listChanged" t))
     "serverInfo" (romacs-mcp--object "name" "Romacs" "version" "1")
     "instructions" romacs-mcp-instructions)))

(defun romacs-mcp--request (method params modern)
  "Answer MCP METHOD with PARAMS after validating the MODERN or legacy protocol."
  (pcase method
    ("ping" (if modern (romacs-mcp--object "resultType" "complete")
              (romacs-mcp--object)))
    ("server/discover"
     (unless modern (romacs-mcp--fail -32601 "Method not found"))
     (romacs-mcp--object
      "resultType" "complete" "supportedVersions"
      (vconcat (list romacs-mcp--modern) romacs-mcp--legacy-versions)
      "capabilities" (romacs-mcp--object "tools" (romacs-mcp--object "listChanged" t))
      "_meta" (romacs-mcp--object "io.modelcontextprotocol/serverInfo"
                                  (romacs-mcp--object "name" "Romacs" "version" "1"))
      "instructions" romacs-mcp-instructions
      "ttlMs" 0 "cacheScope" "private"))
    ("tools/list"
     (when (gethash "cursor" params) (romacs-mcp--fail -32602 "No pagination cursor is supported"))
     (let ((result (romacs-mcp--object "tools" (romacs-mcp--tool-list))))
       (when modern
         (puthash "resultType" "complete" result)
         (puthash "ttlMs" 0 result) (puthash "cacheScope" "private" result))
       result))
    ("tools/call" (romacs-mcp--call params modern))
    ("subscriptions/listen"
     (unless modern (romacs-mcp--fail -32601 "Method not found"))
     (romacs-mcp--listen params))
    (_ (romacs-mcp--fail -32601 "Method not found"))))

(defun romacs-mcp--stateless-p (peer params)
  "Check protocol metadata in PARAMS when PEER makes a stateless call.
Legacy progress and extension metadata do not change the protocol."
  (let ((meta (gethash "_meta" params)))
    (and (or (and (hash-table-p meta)
                  (cl-some (lambda (key) (not (eq (gethash key meta :absent) :absent)))
                           '("io.modelcontextprotocol/protocolVersion"
                             "io.modelcontextprotocol/clientCapabilities"
                             "io.modelcontextprotocol/clientInfo")))
             (not (process-get peer 'legacy)))
         (romacs-mcp--modern-p params))))

(defun romacs-mcp--dispatch (peer message)
  "Dispatch validated MESSAGE from PEER outside process filters."
  (let* ((method (gethash "method" message))
         (params (gethash "params" message (romacs-mcp--object)))
         (handler (gethash method romacs-mcp-methods)))
    (cond
     (handler (romacs-mcp--method handler peer params))
     ((equal method "initialize") (romacs-mcp--initialize peer params))
     (t
      (let ((modern (romacs-mcp--stateless-p peer params)))
        (cond
         ((equal method "notifications/initialized")
          (unless (eq (process-get peer 'legacy) 'initializing)
            (romacs-mcp--fail -32600 "Unexpected initialized notification"))
          (process-put peer 'legacy 'ready) nil)
         ((or modern (eq (process-get peer 'legacy) 'ready))
          (romacs-mcp--request method params modern))
         (t (romacs-mcp--fail -32600 "Legacy initialization is incomplete"))))))))

(provide 'romacs-mcp-protocol)
;;; romacs-mcp-protocol.el ends here
