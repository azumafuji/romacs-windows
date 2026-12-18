;;; romacs-agent-rows.el --- How a chat draws a tool's call -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; A chat (romacs-agent-log.el) draws each tool call as one row: what
;; the agent does, in the user's words, and once it ends what came of
;; it, never the payload.  A tool with a renderer here gets a designed
;; row; any other, its name, a brief of its input and a generic outcome
;; (`romacs-agent-rows-outcome': a status, a title or an error picked
;; out of a JSON answer, else how many lines).  Romacs's own tools all
;; read as what they did, behind Romacs's icon.  A new tool adds a
;; renderer, never a case in the chat.
;;
;; A renderer is a plist (`romacs-agent-rows-define'):
;;   :row FN       (INPUT): the row's text as the call starts.
;;   :ended FN     (INPUT OUTPUT): its text once the call ended well, or
;;                 nil for the row and the generic outcome.
;;   :body FN      (INPUT OUTPUT): the details RET on the row shows above
;;                 the raw answer (a table, a list), or nil.
;; A call that ended well is its row alone: what it answered is one key
;; away.
;; INPUT is the call's arguments, a hash table; OUTPUT its result's text.
;; The functions are pure: they read the session table at most, and the
;; chat draws what they return.

;;; Code:

(require 'cl-lib)
(require 'seq)
(require 'romacs-agent-core)
(require 'romacs-agent-ui-marks)
(require 'romacs-agent-rows-output)
(require 'romacs-agent-glyphs)
(require 'romacs-agent-shell)
(require 'romacs-icons-roles)
(require 'romacs-lexical)

(defvar romacs-agent-rows (make-hash-table :test #'equal)
  "Each tool's renderer, by the tool's name (`romacs-agent-rows-define').")

(defun romacs-agent-rows-define (name &rest renderer)
  "Draw tool NAME's calls by RENDERER, a plist of :row :ended :body
\(this file's Commentary)."
  (puthash name renderer romacs-agent-rows))

(defun romacs-agent-rows-name (name)
  "A tool's NAME as a row shows it and its renderer is known by: an MCP
tool by its own name."
  (if (and (stringp name) (string-match "\\`mcp__[^_]+\\(?:_[^_]+\\)*__\\(.+\\)\\'" name))
      (match-string 1 name)
    (or name "tool")))

(defun romacs-agent-rows-get (name)
  "Tool NAME's renderer: its own, Romacs's generic one for any other
romacs_ tool, or nil, the chat's generic row.  A Romacs tool's answer
reads as words where its renderer says nothing of it, never as JSON."
  (let ((romacs (and (stringp name) (string-prefix-p "romacs_" name)))
        (renderer (gethash name romacs-agent-rows)))
    (cond ((not romacs) renderer)
          ((not renderer) (romacs-agent-rows--romacs-generic name))
          ;; Its body when it says something, else the answer as words.
          ((plist-get renderer :body)
           (let ((body (plist-get renderer :body)))
             (append (list :body (lambda (input output) (or (funcall body input output) (romacs-agent-rows-words output))))
                     renderer)))
          (t (append renderer (list :body (lambda (_input output) (romacs-agent-rows-words output))))))))

(defun romacs-agent-rows-ended (name input row output)
  "The row of tool NAME's call with INPUT, first drawn as ROW, once it
ended well with OUTPUT: its renderer's :ended, else ROW and the generic
outcome (`romacs-agent-rows-outcome')."
  (or (when-let* (((romacs-agent-rows-readable-p output))
                  (renderer (romacs-agent-rows-get (romacs-agent-rows-name name)))
                  (ended (plist-get renderer :ended)))
        (funcall ended (if (hash-table-p input) input (make-hash-table :test #'equal)) output))
      (concat row (romacs-agent-rows-outcome output))))

(defun romacs-agent-rows-details (name input output)
  "The details RET on tool NAME's row shows above its raw answer: its
renderer's :body for INPUT and OUTPUT, or nil."
  (when-let* ((renderer (romacs-agent-rows-get (romacs-agent-rows-name name)))
              (body (plist-get renderer :body)))
    (let ((details (funcall body (if (hash-table-p input) input (make-hash-table :test #'equal)) output)))
      (and (stringp details) (not (string-empty-p details)) details))))

(defun romacs-agent-rows-texts (name input output)
  "What a call of tool NAME with INPUT (a table) shows on its row, as a
turn's row keeps it: a plist of :row, its text as it starts, and :ended,
its text once it ended with OUTPUT (nil when its renderer says none, or
OUTPUT is nil).  Pure: what a chat drawn from rows shows without the
call's whole input or output."
  (when-let* ((renderer (romacs-agent-rows-get (romacs-agent-rows-name name))))
    (let ((input (if (hash-table-p input) input (make-hash-table :test #'equal))))
      (list :row (funcall (plist-get renderer :row) input)
            :ended (and output (romacs-agent-rows-readable-p output) (plist-get renderer :ended)
                        (funcall (plist-get renderer :ended) input output))))))

;;; Pieces

(defface romacs-agent-romacs-tool '((t :inherit romacs-working-running))
  "The mark of a call of Romacs's own tools, which tells them from a
harness's: it keeps its colour as the row settles and dims.")

(defun romacs-agent-rows--romacs (text)
  "TEXT behind Romacs's mark: its icon where it can be drawn, else its glyph."
  (concat (propertize (or (romacs-icon 'romacs) (romacs-agent-glyph 'romacs)) 'face 'romacs-agent-romacs-tool) " " text))

(defun romacs-agent-rows--title (id)
  "Task ID's title, while the session is known."
  (or (and (stringp id) (and-let* ((session (romacs-agent-loaded id))) (romacs-agent-title session))) "a task"))

(defun romacs-agent-rows-quoted (text &optional face)
  "TEXT quoted, in FACE when given: a bar before each of its lines, which
is decoration (`romacs-agent-decor'), never part of the text one copies,
and before each line a long one wraps onto (`wrap-prefix')."
  (let ((bar (propertize (concat (romacs-agent-glyph 'message-bar) " ") 'face 'romacs-agent-message-bar)))
    (mapconcat (lambda (line)
                 (concat (propertize bar 'romacs-agent-decor t 'wrap-prefix bar)
                         (propertize (if face (propertize line 'face face) line) 'wrap-prefix bar)))
               (split-string (string-trim-right (or text "")) "\n")
               (propertize "\n" 'wrap-prefix bar))))

(defun romacs-agent-rows--instance (model harness provider)
  "MODEL@PROVIDER, the model without its HARNESS's prefix; what of it is
known."
  (let ((model (and model harness (string-remove-prefix (concat harness "-") model))))
    (cond ((and model provider) (format "%s@%s" model provider)) (model) (provider))))

;;; Messages and delegations

(defconst romacs-agent-rows--failures '("failed" "error" "cancelled" "unstarted")
  "Task states and statuses marked as failures.")

(defun romacs-agent-rows--said-state (state)
  "STATE, a task's, after a dot: dim, but a failure's in the error face
behind its mark, seen before it is read."
  (if (member state romacs-agent-rows--failures)
      (concat (romacs-agent-rows--dim " · ")
              (propertize (concat (romacs-agent-glyph 'failed) " " state) 'face '(bold romacs-agent-error)))
    (romacs-agent-rows--dim (concat " · " state))))

(defun romacs-agent-rows--state (record)
  "RECORD's state, or its status, after a dot (`romacs-agent-rows--said-state'),
or nothing."
  (let* ((state (romacs-agent-rows--field record "state"))
         (status (romacs-agent-rows--field record "status"))
         (said (if (member status romacs-agent-rows--failures) status (or state status))))
    (if said (romacs-agent-rows--said-state said) "")))

(defun romacs-agent-rows--started (record)
  "What a delegation came to: \"started\" for a task now running, else its
state, dim after a dot; a history read later shows the call's moment."
  (let ((state (or (romacs-agent-rows--field record "state") (romacs-agent-rows--field record "status"))))
    (if (member state '("running" "starting")) (romacs-agent-rows--dim " · started")
      (romacs-agent-rows--state record))))

(defun romacs-agent-rows--message-body (input _output)
  "A message this chat sent another thread, quoted and dim
\(`romacs-agent-ui-sent'): not words for the user."
  (romacs-agent-rows-quoted (or (romacs-agent-rows--field input "message")
                                (romacs-agent-rows--field input "text")
                                (romacs-agent-rows--field input "prompt"))
                            'romacs-agent-ui-sent))

(defun romacs-agent-rows--message-to (title)
  "Draw the recipient TITLE of a message to another session or subagent."
  (concat (romacs-agent-glyph-styled 'message) " → " (propertize title 'face 'romacs-agent-message)))

(defun romacs-agent-rows--sent (title)
  "Draw a sent message once its recipient TITLE is known."
  (when title
    (romacs-agent-rows--romacs (concat (romacs-agent-rows--message-to title) (romacs-agent-rows--dim " · sent")))))

(romacs-agent-rows-define
 "romacs_task_send"
 :row (lambda (input)
        (let ((title (romacs-agent-rows--title (romacs-agent-rows--field input "taskId"))))
          (romacs-agent-rows--romacs (romacs-agent-rows--message-to title))))
 :ended (lambda (input output)
          (romacs-agent-rows--sent
           (or (romacs-agent-rows--field (romacs-agent-rows--json output) "title")
               (romacs-agent-rows--title (romacs-agent-rows--field input "taskId")))))
 :body #'romacs-agent-rows--message-body)

(romacs-agent-rows-define
 "romacs_task_reply"
 :row (lambda (_input)
        (romacs-agent-rows--romacs
         (concat (romacs-agent-glyph-styled 'message) " " (propertize "reply" 'face 'romacs-agent-message))))
 :ended (lambda (_input output)
          (romacs-agent-rows--sent (romacs-agent-rows--field (romacs-agent-rows--json output) "title")))
 :body #'romacs-agent-rows--message-body)

(defun romacs-agent-rows--delegated (title instance)
  (concat (romacs-agent-glyph-styled 'delegate) " " (propertize title 'face 'romacs-agent-delegate)
          (if instance (romacs-agent-rows--dim (concat " · " instance)) "")))

(defun romacs-agent-rows--delegate-task (input &optional record)
  "Draw a delegation as RECORD reports it, falling back to the requested INPUT."
  (let* ((target (gethash "target" input))
         (title (or (romacs-agent-rows--field record "title") (romacs-agent-rows--field input "title") "task"))
         (model (or (romacs-agent-rows--field record "model") (romacs-agent-rows--field target "model")))
         (provider (or (romacs-agent-rows--field record "provider") (romacs-agent-rows--field target "provider")))
         (instance (romacs-agent-rows--instance model (romacs-agent-rows--field record "harness") provider)))
    (romacs-agent-rows--romacs
     (concat (romacs-agent-rows--delegated title instance) (and record (romacs-agent-rows--started record))))))

(romacs-agent-rows-define
 "romacs_delegate_task"
 :row #'romacs-agent-rows--delegate-task
 :ended (lambda (input output)
          (when-let* ((record (romacs-agent-rows--json output)))
            (romacs-agent-rows--delegate-task input record)))
 :body (lambda (_input output) (romacs-agent-rows--field (romacs-agent-rows--json output) "result")))

;;; Harness subagents

(defun romacs-agent-rows-report (output)
  "A subagent's OUTPUT as its report: without the frame Claude Code puts
around it for its model (the hand-back notice before it, the agent's id
and its usage after it).  RET still shows all of it."
  (let ((report (string-trim-right
                 (if (string-match "\\`\\[Subagent hand-back\\]\\(?:.\\|\n\\)*?The report follows:[ \t]*\n" output)
                     (substring output (match-end 0))
                   output))))
    ;; Its last usage block, then its id line, at its end only.
    (when (string-suffix-p "</usage>" report)
      ;; A usage block is a few lines: looked for in the report's end.
      (let ((open nil) (from (max 0 (- (length report) 2048))))
        (while (setq from (string-search "<usage>" report from))
          (setq open from from (1+ from)))
        ;; A block, closed by the report's last tag: none quoted inside it.
        (when (and open (= (string-search "</usage>" report open) (- (length report) (length "</usage>"))))
          (setq report (string-trim-right (substring report 0 open))))))
    (when (string-match "\n[ \t]*agentId: [^\n]*\\'" report)
      (setq report (substring report 0 (match-beginning 0))))
    (string-trim report)))


(defun romacs-agent-rows--agent-ended (input output)
  "Row text for an Agent or Task call with INPUT that ended with OUTPUT."
  (let* ((base (romacs-agent-rows--delegated (or (romacs-agent-rows--field input "description") "task")
                                             (romacs-agent-rows--field input "subagent_type")))
         (report (romacs-agent-rows-report (or output "")))
         (record (romacs-agent-rows--json report))
         (line (and (not record) (romacs-agent-rows--line report))))
    (cond ((and record (or (romacs-agent-rows--field record "state") (romacs-agent-rows--field record "status")))
           (concat base (romacs-agent-rows--started record)))
          ((and record (or (romacs-agent-rows--field record "conversationId")
                           (romacs-agent-rows--field record "conversation_id")))
           (concat base (romacs-agent-rows--dim " · started")))
          ((and (stringp line) (not (string-empty-p line)))
           (concat base (romacs-agent-rows--dim " · ")
                   (truncate-string-to-width line 60 nil nil "…")))
          (t base))))

(dolist (name '("Agent" "Task"))
  (romacs-agent-rows-define
   name
   :row (lambda (input) (romacs-agent-rows--delegated (or (romacs-agent-rows--field input "description") "task")
                                                       (romacs-agent-rows--field input "subagent_type")))
   ;; Its report's first line: the whole report is RET away.
   :ended #'romacs-agent-rows--agent-ended))

(defun romacs-agent-rows--subagent-target (input)
  "Recipient label for a harness subagent message INPUT."
  (or (romacs-agent-rows--field input "recipient_title")
      (when-let* ((id (or (romacs-agent-rows--field input "recipient")
                          (when-let* ((recs (romacs-agent-rows--get input "receivers"))
                                      ((vectorp recs)) ((> (length recs) 0))
                                      ((stringp (aref recs 0))))
                            (aref recs 0))))
                  ((not (string-empty-p id))))
        (if (string-match-p "\\`[0-9a-fA-F]\\{8\\}-[0-9a-fA-F]\\{4\\}-" id)
            (substring id 0 8)
          (truncate-string-to-width (romacs-agent-rows--line id) 36 nil nil "…")))
      "subagent"))

(romacs-agent-rows-define
 "Message subagent"
 :row (lambda (input) (romacs-agent-rows--message-to (romacs-agent-rows--subagent-target input)))
 :ended (lambda (input output)
          (let ((outcome (romacs-agent-rows-outcome output)))
            (concat (romacs-agent-rows--message-to (romacs-agent-rows--subagent-target input))
                    (if (string-empty-p outcome) (romacs-agent-rows--dim " · sent") outcome))))
 :body #'romacs-agent-rows--message-body)

(defun romacs-agent-rows--manage-subagents (input past)
  "Row text for a `Manage subagents' call with INPUT; PAST uses past tense."
  (let* ((action (or (romacs-agent-rows--field input "action") "list"))
         (ids (romacs-agent-rows--get input "conversation_ids"))
         (count (and (vectorp ids) (length ids)))
         (verb (pcase action
                 ("kill_all" (if past "stopped all subagents" "stop all subagents"))
                 ("kill" (format "%s %s" (if past "stopped" "stop")
                                 (if (and count (> count 1))
                                     (romacs-agent-rows--plural count "subagent")
                                   "subagent")))
                 ("list" "list subagents")
                 (_ (format "%s subagents" action)))))
    (concat (romacs-agent-glyph-styled 'tasks) " " verb)))

(romacs-agent-rows-define
 "Manage subagents"
 :row (lambda (input) (romacs-agent-rows--manage-subagents input nil))
 :ended (lambda (input output)
          (concat (romacs-agent-rows--manage-subagents input t)
                  (romacs-agent-rows-outcome output))))

(romacs-agent-rows-define
 "Define subagent"
 :row (lambda (input)
        (let ((name (or (romacs-agent-rows--field input "name") "subagent"))
              (desc (romacs-agent-rows--field input "description")))
          (concat (romacs-agent-glyph-styled 'delegate) " define "
                  (propertize name 'face 'romacs-agent-delegate)
                  (if (and desc (not (string-empty-p (string-trim desc))))
                      (romacs-agent-rows--dim
                       (concat " · " (truncate-string-to-width (romacs-agent-rows--line desc) 48 nil nil "…")))
                    ""))))
 :ended (lambda (input output)
          (let ((name (or (romacs-agent-rows--field input "name") "subagent")))
            (concat (romacs-agent-glyph-styled 'delegate) " defined "
                    (propertize name 'face 'romacs-agent-delegate)
                    (romacs-agent-rows-outcome output)))))

;;; Tasks: one line each

(defconst romacs-agent-rows--status-glyphs
  '(("running" . chip-working) ("you" . chip-you) ("waiting" . watching) ("completed" . ok) ("failed" . task-failed)
    ("cancelled" . task-cancelled) ("idle" . task-idle) ("limited" . limited))
  "Each task status's mark in a list of tasks, by its role
\(`romacs-agent-glyph-alist'): \"you\" for one waiting on its user.")

(defun romacs-agent-rows--task-status (input &optional record)
  "Draw the task named by INPUT with the latest status in RECORD."
  (let ((title (or (romacs-agent-rows--field record "title")
                   (romacs-agent-rows--title (romacs-agent-rows--field input "taskId"))))
        (status (romacs-agent-rows--field record "status")))
    (romacs-agent-rows--romacs
     (concat (romacs-agent-glyph-styled 'tasks) " " title (and status (romacs-agent-rows--said-state status))))))

(romacs-agent-rows-define
 "romacs_task_status"
 :row #'romacs-agent-rows--task-status
 :ended (lambda (input output) (romacs-agent-rows--task-status input (romacs-agent-rows--json output)))
 :body (lambda (_input output) (romacs-agent-rows--field (romacs-agent-rows--json output) "result")))

(defun romacs-agent-rows--task-line (task)
  "Draw TASK in the list, marking a wait for the user ahead of its status."
  (let* ((status (if (romacs-agent-rows--field (gethash "waitingOn" task) "user") "you" (gethash "status" task)))
         (glyph (or (cdr (assoc status romacs-agent-rows--status-glyphs)) 'task-idle))
         (title (or (romacs-agent-rows--field task "title") (romacs-agent-rows--field task "taskId") "task")))
    (format "%s %s" (romacs-agent-glyph-styled glyph) title)))

(romacs-agent-rows-define
 "romacs_task_list"
 :row (lambda (input)
        (romacs-agent-rows--romacs
         (concat (romacs-agent-glyph-styled 'tasks) (if (eq (gethash "all" input) t) " every session's tasks" " tasks"))))
 :ended (lambda (_input output)
          (let* ((tasks (romacs-agent-rows--records output "tasks"))
                 (counts (cl-loop for status in '("running" "waiting" "failed")
                                  for n = (cl-count status tasks :key (lambda (task) (gethash "status" task)) :test #'equal)
                                  when (> n 0) concat (format " · %d %s" n status))))
            (romacs-agent-rows--romacs
             (concat (romacs-agent-glyph-styled 'tasks) " " (romacs-agent-rows--plural (length tasks) "task")
                     (romacs-agent-rows--dim counts)))))
 :body (lambda (_input output)
         (mapconcat #'romacs-agent-rows--task-line (romacs-agent-rows--records output "tasks") "\n")))

(defun romacs-agent-rows--watched (input)
  "What a watch call names: its unit, its file and section, or its interval."
  (or (romacs-agent-rows--field input "unit")
      (and-let* ((file (romacs-agent-rows--field input "file")))
        (if-let* ((section (romacs-agent-rows--field input "section"))) (format "%s § %s" file section) file))
      (if-let* ((name (romacs-agent-rows--field input "interval"))) (concat "interval:" name) "its watches")))

(romacs-agent-rows-define
 "romacs_task_watch"
 :row (lambda (input)
        (romacs-agent-rows--romacs (concat (concat (romacs-agent-glyph-styled 'tasks) (if (eq (gethash "stop" input) t) " stop watching " " watch "))
                                           (romacs-agent-rows--watched input))))
 :ended (lambda (input output)
          (let ((watching (romacs-agent-rows--get (romacs-agent-rows--json output) "watching")))
            (romacs-agent-rows--romacs
             (concat (concat (romacs-agent-glyph-styled 'tasks) (if (eq (gethash "stop" input) t) " stopped watching " " watching ")) (romacs-agent-rows--watched input)
                     (if (and (vectorp watching) (> (length watching) 1))
                         (romacs-agent-rows--dim (format " · %d watches" (length watching)))
                       "")))))
 :body (lambda (_input output)
         (let ((watching (romacs-agent-rows--get (romacs-agent-rows--json output) "watching")))
           (and (vectorp watching) (mapconcat (lambda (w) (format "%s" w)) watching "\n")))))

;;; Lisp

(defun romacs-agent-rows-lisp (code)
  "CODE coloured by its lexical classes, as Emacs Lisp (romacs-lexical.el)."
  (romacs-lexical-string 'emacs-lisp code))

(romacs-agent-rows-define
 "romacs_eval"
 :row (lambda (input)
        (romacs-agent-rows--romacs
         (concat (romacs-agent-glyph-styled 'eval) " " (romacs-agent-rows-lisp
                       (replace-regexp-in-string "[ \t\n]+" " " (string-trim (or (romacs-agent-rows--field input "code") "")))))))
 ;; What it gave, after the form: the form whole, and the answer, RET.
 :ended (lambda (input output)
          (let ((code (replace-regexp-in-string "[ \t\n]+" " " (string-trim (or (romacs-agent-rows--field input "code") "")))))
            (romacs-agent-rows--romacs
             (concat (romacs-agent-glyph-styled 'eval) " " (romacs-agent-rows-lisp (truncate-string-to-width code 60 nil nil "…"))
                     (romacs-agent-rows--dim (concat " " (romacs-agent-glyph 'result) " "))
                     (truncate-string-to-width (romacs-agent-rows--line output) 60 nil nil "…")))))
 :body (lambda (input _output) (romacs-agent-rows-lisp (string-trim (or (romacs-agent-rows--field input "code") "")))))

;;; Tables

(defun romacs-agent-rows--table (rows)
  "ROWS, lists of cells, as lines whose columns line up; none, nothing."
  (when rows
    (let ((widths (apply #'cl-mapcar (lambda (&rest cells) (apply #'max (mapcar #'string-width cells)))
                         (mapcar (lambda (row) (mapcar (lambda (cell) (format "%s" cell)) row)) rows))))
      (mapconcat (lambda (row)
                   (string-trim-right
                    (cl-loop for cell in row for width in widths
                             concat (let ((cell (format "%s" cell)))
                                      (concat cell (make-string (- (+ 2 width) (string-width cell)) ?\s))))))
                 rows "\n"))))

(romacs-agent-rows-define
 "romacs_orchestrator_capabilities"
 :row (lambda (_input) (romacs-agent-rows--romacs (concat (romacs-agent-glyph-styled 'listing) " instances")))
 :ended (lambda (_input output)
          (let* ((providers (romacs-agent-rows--records output "providers"))
                 (enabled (cl-count-if (lambda (p) (eq (gethash "enabled" p) t)) providers))
                 (models (apply #'+ (mapcar (lambda (p) (let ((models (gethash "models" p))) (if (vectorp models) (length models) 0)))
                                            providers))))
            ;; How many instances and models; how many are on, when not all.
            (romacs-agent-rows--romacs
             (concat (concat (romacs-agent-glyph-styled 'listing) " " (romacs-agent-rows--plural (length providers) "instance"))
                     (romacs-agent-rows--dim
                      (concat (format " · %s" (romacs-agent-rows--plural models "model"))
                              (if (= enabled (length providers)) "" (format " · %d enabled" enabled))))))))
 :body (lambda (_input output)
         (romacs-agent-rows--table
          (mapcar (lambda (p)
                    (let ((models (gethash "models" p)))
                      (list (romacs-agent-glyph-styled (if (eq (gethash "enabled" p) t) 'ok 'off))
                            (or (romacs-agent-rows--field p "providerInstanceId") "?")
                            (or (romacs-agent-rows--field p "harness") "")
                            (format "%d models" (if (vectorp models) (length models) 0)))))
                  (romacs-agent-rows--records output "providers")))))

(defun romacs-agent-rows--windows (account)
  "ACCOUNT's limit windows as \"5h 58%\" cells, as far as they say."
  (let ((windows (gethash "windows" account)))
    (mapconcat (lambda (w)
                 (if (hash-table-p w)
                     (string-trim (format "%s %s" (or (gethash "window" w) "")
                                          (if (numberp (gethash "used" w)) (format "%d%%" (gethash "used" w)) "")))
                   ""))
               (if (vectorp windows) windows nil) "  ")))

(romacs-agent-rows-define
 "romacs_limits"
 :row (lambda (_input) (romacs-agent-rows--romacs (concat (romacs-agent-glyph-styled 'listing) " limits")))
 :ended (lambda (_input output)
          (romacs-agent-rows--romacs
           (concat (romacs-agent-glyph-styled 'listing) " limits"
                   (if-let* ((suggestion (romacs-agent-rows--field (car (romacs-agent-rows--records output "harnesses")) "suggestion")))
                       (romacs-agent-rows--dim (concat " · " suggestion))
                     ""))))
 ;; No account, no table: nothing to say.
 :body (lambda (_input output)
         (or (romacs-agent-rows--table
          (cl-loop for harness in (romacs-agent-rows--records output "harnesses")
                   append (cl-loop for account across (or (gethash "accounts" harness) [])
                                   when (hash-table-p account)
                                   collect (list (romacs-agent-glyph (if (eq (gethash "pick" account) t) 'chip-working 'off))
                                                 (or (romacs-agent-rows--field account "account") "?")
                                                 (romacs-agent-rows--windows account)
                                                 (format "%s sessions" (or (gethash "sessions" account) 0))))))
             "")))

;;; Romacs itself

(romacs-agent-rows-define
 "romacs_restart_request"
 :row (lambda (input)
        (romacs-agent-rows--romacs
         (if-let* ((target (romacs-agent-rows--field input "target")))
             (format "%s restart into %s after this turn" (romacs-agent-glyph-styled 'restart) (abbreviate-file-name target))
           (concat (romacs-agent-glyph-styled 'restart) " restart after this turn"))))
)

(romacs-agent-rows-define
 "romacs_dev_check"
 :row (lambda (input)
        (romacs-agent-rows--romacs
         (concat (romacs-agent-glyph-styled 'dev-check) " dev-check" (if-let* ((tree (romacs-agent-rows--field input "worktree")))
                                   (romacs-agent-rows--dim (concat " · " (file-name-nondirectory (directory-file-name tree))))
                                 ""))))
 ;; The check runs on as a unit: the call answers its start, and the
 ;; task is told its end, or reads the report it names.
 :ended (lambda (_input output)
          (let ((answer (romacs-agent-rows--json output)))
            (romacs-agent-rows--romacs
             (concat (romacs-agent-glyph-styled 'dev-check) " dev-check " (propertize "started" 'face 'romacs-agent-done)
                     (romacs-agent-rows--dim
                      (if (eq (romacs-agent-rows--get answer "watched") t) " · told at its end"
                        (concat " · report " (abbreviate-file-name (or (romacs-agent-rows--field answer "report") "?")))))))))
 :body (lambda (_input output) (romacs-agent-rows--field (romacs-agent-rows--json output) "next")))

;;; The harnesses' own tools
;;
;; One line each, a glyph and what it touched: a command, a file and its
;; place, a pattern and how much it found.  Codex's calls arrive under the
;; same names (romacs-agent-codex.el).

(defun romacs-agent-rows--directory (path)
  "PATH's directory as a row names it after the file, dim, or nothing."
  (if-let* (((stringp path)) (directory (file-name-directory path)))
      (romacs-agent-rows--dim (concat "  " (abbreviate-file-name (directory-file-name directory))))
    ""))

(defun romacs-agent-rows--path (path &optional span)
  "Keep short relative PATHs intact, otherwise lead with the file and SPAN."
  (cond ((not (stringp path)) "")
        ((and (not (file-name-absolute-p path)) (<= (string-width path) 48))
         (concat path span))
        (t (concat (file-name-nondirectory (directory-file-name path)) span
                   (romacs-agent-rows--directory path)))))

(defun romacs-agent-rows--count (text)
  "How many lines TEXT has that say something: none when it says it
found none."
  (if (or (not (stringp text)) (string-match-p "\\`[ \t\n]*No \\(?:matches\\|files\\) found" text)) 0
    (with-temp-buffer (insert text) (how-many "^[ \t]*[^ \t\n]" (point-min) (point-max)))))

(defun romacs-agent-rows--shell (input)
  "Draw shell INPUT with syntax highlighting on literal commands."
  (cond ((or (gethash "file_path" input) (gethash "read_paths" input)) (romacs-agent-rows--read input))
        ((gethash "pattern" input) (romacs-agent-rows--searched input))
        ((gethash "directory" input) (concat (romacs-agent-glyph-styled 'listing) " " (romacs-agent-rows--path (gethash "directory" input))))
        (t (concat (romacs-agent-glyph-styled 'shell) " "
                   (romacs-agent-shell-title input (lambda (text) (romacs-lexical-string 'shell text)))))))

(defcustom romacs-agent-rows-command-outcomes
  '(("\\_<git\\(?: -C [^ ]+\\)? commit\\_>" "^\\[[^] ]+ \\([0-9a-f]\\{7,\\}\\)\\] \\(.*\\)$" ok "committed %s %s")
    ("\\_<git\\(?: -C [^ ]+\\)? merge\\_>" "^Merge made by\\|^Fast-forward" ok "merged"))
  "What a shell command's row says it came to: each (COMMAND OUTPUT MARK
FORMAT), COMMAND a regexp its command matches, OUTPUT one its output
matches, MARK the role of the glyph before it (`romacs-agent-glyph-alist'),
FORMAT given OUTPUT's groups.  The first that matches says it.  An entry
of three, (COMMAND OUTPUT FORMAT), says FORMAT alone, its mark in it."
  :type '(repeat (choice (list regexp regexp symbol string) (list regexp regexp string)))
  :group 'romacs-agent)

(defun romacs-agent-rows--command-outcome (command output)
  "What COMMAND came to, its OUTPUT read by
`romacs-agent-rows-command-outcomes', or nil."
  (and (stringp output)
       (seq-some (pcase-lambda (`(,command-re ,output-re . ,said))
                   (when (and (string-match-p command-re command) (string-match output-re output))
                     (pcase-let ((groups (cl-loop for n from 1 while (match-beginning n) collect (match-string n output)))
                                 (`(,mark ,format) (if (cdr said) said (cons nil said))))
                       (propertize (concat (and mark (concat (romacs-agent-glyph mark) " ")) (apply #'format format groups))
                                   'face 'romacs-agent-done))))
                 romacs-agent-rows-command-outcomes)))

(romacs-agent-rows-define
 "Bash"
 :row #'romacs-agent-rows--shell
 :ended (lambda (input output)
          (let* ((command (romacs-agent-shell-command (gethash "command" input)))
                 (said (romacs-agent-rows--command-outcome command output))
                 (kind (cond ((gethash "file_path" input) "Read") ((gethash "pattern" input) "Grep"))))
            (cond (said (concat (romacs-agent-rows--shell input) (romacs-agent-rows--dim " · ") said))
                  (kind (romacs-agent-rows-ended kind input (romacs-agent-rows--shell input) output))))))

(defun romacs-agent-rows--read-span (input)
  "Which of a file's lines a Read call took, as words, or nil for all."
  (let ((offset (romacs-agent-rows--get input "offset")) (limit (romacs-agent-rows--get input "limit")))
    (cond ((and (numberp offset) (numberp limit)) (format ":%d-%d" offset (+ offset limit -1)))
          ((numberp offset) (format ":%d-" offset))
          ((numberp limit) (format ":1-%d" limit)))))

(defun romacs-agent-rows--skill-name (path)
  "Skill name when PATH points to a `.../NAME/SKILL.md' file, else nil."
  (let ((case-fold-search nil))
    (when (and (stringp path) (string-match "\\(?:\\`\\|/\\)\\([^/]+\\)/SKILL\\.md\\'" path))
      (match-string 1 path))))

(defun romacs-agent-rows--skill (name &optional detail)
  "A skill row: scroll glyph, styled skill NAME, and optional dim DETAIL."
  (let ((label (if (and (stringp name) (not (string-blank-p name))) name "skill")))
    (concat (romacs-agent-glyph-styled 'skill) " "
            (propertize label 'face 'romacs-agent-glyph-skill)
            (if (and (stringp detail) (not (string-empty-p detail)))
                (romacs-agent-rows--dim detail) ""))))

(defun romacs-agent-rows--skill-call (input)
  "A Skill tool call's row from INPUT."
  (let* ((name (or (romacs-agent-rows--field input "skill")
                   (romacs-agent-rows--field input "name")))
         (args (romacs-agent-rows--field input "args"))
         (tail (and (stringp args) (not (string-blank-p args))
                    (concat "  " (truncate-string-to-width (romacs-agent-rows--line args) 48 nil nil "…")))))
    (romacs-agent-rows--skill name tail)))

(romacs-agent-rows-define
 "Skill"
 :row #'romacs-agent-rows--skill-call
 :ended (lambda (input _output)
          (concat (romacs-agent-rows--skill-call input) (romacs-agent-rows--dim " · loaded"))))

(defun romacs-agent-rows--read (input)
  "Draw file reads from INPUT, recognizing individual skills."
  (let ((path (romacs-agent-rows--field input "file_path")) (span (romacs-agent-rows--read-span input)))
    (if-let* ((skill (romacs-agent-rows--skill-name path))) (romacs-agent-rows--skill skill span)
      (concat (romacs-agent-glyph-styled 'read) " "
              (if-let* ((paths (gethash "read_paths" input))) (mapconcat #'romacs-agent-rows--path paths ", ")
                (romacs-agent-rows--path path span))))))

(romacs-agent-rows-define
 "Read"
 :row #'romacs-agent-rows--read
 ;; How much it read, never what: RET shows that.
 :ended (lambda (input output)
          (concat (romacs-agent-rows--read input)
                  (romacs-agent-rows--dim (concat " · " (romacs-agent-rows-extent output))))))

(defun romacs-agent-rows--change (edits)
  "EDITS, (OLD . NEW) pairs, as the lines they add and take: \"+A −R\"."
  (let ((added (apply #'+ (mapcar (lambda (edit) (romacs-agent-rows--lines (cdr edit))) edits)))
        (removed (apply #'+ (mapcar (lambda (edit) (romacs-agent-rows--lines (car edit))) edits))))
    (concat (propertize (format "+%d" added) 'face 'romacs-agent-done) " "
            (propertize (format "−%d" removed) 'face 'romacs-agent-error))))

(defun romacs-agent-rows--pair (edit)
  "An edit's (OLD . NEW)."
  (cons (romacs-agent-rows--field edit "old_string") (romacs-agent-rows--field edit "new_string")))

(defun romacs-agent-rows--edit (input)
  "An Edit, MultiEdit or Codex file change's row."
  (let ((changes (romacs-agent-rows--get input "changes"))
        (edits (romacs-agent-rows--get input "edits")))
    (concat (romacs-agent-glyph-styled 'edit) " "
            (if (and (vectorp changes) (> (length changes) 0))
                (concat (romacs-agent-rows--path (romacs-agent-rows--get (aref changes 0) "path"))
                        (when (> (length changes) 1)
                          (romacs-agent-rows--dim (format "  +%d more" (1- (length changes))))))
              (concat (romacs-agent-rows--path (romacs-agent-rows--field input "file_path")) "  "
                      (romacs-agent-rows--change
                       (mapcar #'romacs-agent-rows--pair (if (vectorp edits) edits (list input)))))))))

(romacs-agent-rows-define "Edit" :row #'romacs-agent-rows--edit)
(romacs-agent-rows-define "MultiEdit" :row #'romacs-agent-rows--edit)

(romacs-agent-rows-define
 "Write"
 :row (lambda (input)
        (concat (romacs-agent-glyph-styled 'edit) " " (romacs-agent-rows--path (romacs-agent-rows--field input "file_path"))
                (romacs-agent-rows--dim
                 (format "  written · %s" (romacs-agent-rows-extent (or (romacs-agent-rows--field input "content") "")))))))

(defun romacs-agent-rows--where (input)
  "Where a search looked: its path or glob, dim, or nothing."
  (let ((where (or (romacs-agent-rows--field input "path") (romacs-agent-rows--field input "glob"))))
    (if (stringp where) (romacs-agent-rows--dim (concat " in " (abbreviate-file-name where))) "")))

(defun romacs-agent-rows--found (unit)
  "Show a single short grep match, otherwise count UNITs."
  (lambda (input output)
    (let* ((count (romacs-agent-rows--count output))
           (line (and (= count 1) (equal unit "line") (romacs-agent-rows--field input "pattern")
                      (romacs-agent-rows--line output)))
           (hit (and line (string-match (rx string-start (+ (not ":")) ":" (? (+ digit) ":") (group (+ nonl))) line)
                     (string-trim (match-string 1 line)))))
      (concat (romacs-agent-rows--searched input)
              (romacs-agent-rows--dim
               (concat " · " (if (and hit (<= 1 (string-width hit) 40)) hit (romacs-agent-rows--plural count unit))))))))

(defun romacs-agent-rows--searched (input)
  (let ((query (romacs-agent-rows--line (or (romacs-agent-rows--field input "pattern") ""))))
    (concat (romacs-agent-glyph-styled 'search) " " (propertize query 'face 'bold) (romacs-agent-rows--where input))))

(romacs-agent-rows-define "Grep" :row #'romacs-agent-rows--searched :ended (romacs-agent-rows--found "line"))
(romacs-agent-rows-define "Glob" :row #'romacs-agent-rows--searched :ended (romacs-agent-rows--found "file"))

(romacs-agent-rows-define
 "WebFetch"
 :row (lambda (input)
        (let ((url (or (romacs-agent-rows--field input "url") "")))
          (concat (romacs-agent-glyph-styled 'fetch) " " (replace-regexp-in-string "\\`https?://\\(www\\.\\)?" "" url)))))

(romacs-agent-rows-define
 "WebSearch"
 :row (lambda (input) (concat (romacs-agent-glyph-styled 'web-search) " " (romacs-agent-rows--line (or (romacs-agent-rows--field input "query") "")))))

(romacs-agent-rows-define
 "TodoWrite"
 :row (lambda (input)
        (let* ((todos (romacs-agent-rows--get input "todos"))
               (todos (if (vectorp todos) (append todos nil) nil))
               (done (cl-count-if (lambda (todo) (equal (romacs-agent-rows--field todo "status") "completed")) todos))
               (now (cl-find-if (lambda (todo) (equal (romacs-agent-rows--field todo "status") "in_progress")) todos)))
          (concat (concat (romacs-agent-glyph-styled 'todos) (format " %d/%d done" done (length todos)))
                  (if now (romacs-agent-rows--dim (concat "  " (or (romacs-agent-rows--field now "activeForm")
                                                                   (romacs-agent-rows--field now "content") "")))
                    "")))))

(defun romacs-agent-rows--asked (input)
  "An AskUserQuestion's row: its first question."
  (let ((questions (romacs-agent-rows--get input "questions")))
    (concat "? " (if (and (vectorp questions) (> (length questions) 0))
                     (romacs-agent-rows--line (or (romacs-agent-rows--field (aref questions 0) "question") ""))
                   "a question"))))

(romacs-agent-rows-define
 "AskUserQuestion"
 :row #'romacs-agent-rows--asked
 ;; Its answers, as the harness took them: the card above asked.
 :ended (lambda (input output)
          (let ((answers (and (stringp output)
                              (let ((found nil) (at 0))
                                (while (string-match "=\"\\([^\"]*\\)\"" output at)
                                  (push (match-string 1 output) found)
                                  (setq at (match-end 0)))
                                (nreverse found)))))
            (and answers
                 (concat (romacs-agent-rows--asked input)
                         (romacs-agent-rows--dim (concat "  → " (string-join answers ", "))))))))

;;; Romacs's other tools

(defun romacs-agent-rows--brief (input)
  "INPUT's values but the instance, as words: what a call was given."
  (let ((values nil))
    (when (hash-table-p input)
      (maphash (lambda (key value)
                 (unless (equal key "instance")
                   (let ((text (cond ((stringp value) value) ((numberp value) (number-to-string value))
                                     ((eq value t) key))))
                     (when text (push (replace-regexp-in-string "[ \t\n]+" " " (string-trim text)) values)))))
               input))
    (string-join (nreverse values) " · ")))

(defun romacs-agent-rows--romacs-generic (name)
  "The renderer of a Romacs tool NAME with none of its own: its name, as
words, and what it was given."
  (list :row (lambda (input)
               (let ((brief (romacs-agent-rows--brief input)))
                 (romacs-agent-rows--romacs
                  (concat (string-replace "_" " " (string-remove-prefix "romacs_" name))
                          (if (string-empty-p brief) "" (romacs-agent-rows--dim (concat "  " brief)))))))
        :body (lambda (_input output) (romacs-agent-rows-words output))))

(provide 'romacs-agent-rows)
;;; romacs-agent-rows.el ends here
