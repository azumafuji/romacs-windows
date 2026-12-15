;;; romacs-agent-claude-decode.el --- Decode Claude Code records -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Read journal lines with the context supplied by the session driver.

;;; Code:

(require 'cl-lib)
(require 'parse-time)
(require 'seq)
(require 'subr-x)
(require 'romacs-agent-core)
(require 'romacs-agent-drivers)
(require 'romacs-agent-pools)
(require 'romacs-agent-record)
(require 'romacs-agent-transport)
(require 'romacs-agent-usage)
(require 'romacs-agent-claude-messages)

(defun romacs-agent--claude-decode (direction line context)
  "Decode Claude's LINE in DIRECTION using CONTEXT."
  (if (eq direction 'in)
      (romacs-agent--claude-decode-input line (plist-get context :owed))
    (romacs-agent--claude-decode-output line context)))

;; A record's image files are trusted as what the user attached: the journal
;; is this user's private state, whoever can rewrite it can read those files
;; anyway, and a recalled image shows in the tray before anything is sent.
(defun romacs-agent--claude-decode-input (line owed)
  "Decode outbound LINE with the currently OWED requests."
  (pcase (gethash "type" line)
    ("user" (list (list :type 'input :text (romacs-agent--text-of (gethash "content" (gethash "message" line)))
                        :images (append (gethash "images" line) nil))
                  ;; Spoken to before any initialize: a run of before, ready as
                  ;; it is.  A refusal reported before it was another turn's.
                  (list :type 'handshake :state (list :spoken t :refused nil))))
    ("control_request"
     (pcase (gethash "subtype" (gethash "request" line))
       ("initialize" (list (list :type 'handshake :state (list :initialize (gethash "request_id" line)))))
       ("set_permission_mode"
        (list (list :type 'handshake
                    :state (list :mode-asked (gethash "mode" (gethash "request" line))
                                 :owed (cl-remove (gethash "request_id" line) owed :key #'cadr :test #'equal)))))))
    ("control_response"
     (let* ((response (gethash "response" line))
            (id (gethash "request_id" response))
            (out (gethash "response" response)))
       (if (cl-find id owed :key #'cadr :test #'equal)
           (let* ((hook (and (hash-table-p out) (gethash "hookSpecificOutput" out)))
                  (why (and (hash-table-p hook) (gethash "additionalContext" hook))))
             (append (when (stringp why) (list (list :type 'status :text why)))
                     (list (list :type 'handshake :state (list :owed (cl-remove id owed :key #'cadr :test #'equal))))))
         (let ((input (and (hash-table-p out) (gethash "updatedInput" out))))
           (list (list :type 'answered :request-id id
                       :behavior (and (hash-table-p out) (gethash "behavior" out))
                       :answers (and (hash-table-p input) (gethash "answers" input))))))))))

(defun romacs-agent--claude-decode-output (line context)
  "Decode LINE with CONTEXT, recognizing a summary only just after its boundary."
  (let* ((type (gethash "type" line))
         (parent (romacs-agent--value (gethash "parent_tool_use_id" line)))
         (compacting (plist-get context :compacting))
         (boundary (and (equal type "system") (equal (gethash "subtype" line) "compact_boundary"))))
    (append (unless (eq compacting boundary)
              (list (list :type 'record-state :state (list :compacting boundary))))
            (pcase type
              ("system" (romacs-agent--claude-system-events line))
              ("stream_event" (romacs-agent--claude-stream-events line parent (plist-get context :message)))
              ("assistant"
               (romacs-agent--claude-assistant-events line parent (plist-get context :streamed)))
              ("user" (romacs-agent--claude-user-events line parent compacting))
              ("result" (let ((api-error (plist-get context :api-error))
                              (refused (plist-get context :refused)))
                          ;; Its turn's error and refusal end with it.
                          (append (and api-error (list (list :type 'handshake :state (list :api-error nil))))
                                  (and refused (list (list :type 'handshake :state (list :refused nil))))
                                  (romacs-agent--claude-result-events line api-error refused))))
              ("control_request"
               (romacs-agent--claude-control-request (plist-get context :owed)
                                                   (gethash "request_id" line) (gethash "request" line)))
              ("control_response"
               (romacs-agent--claude-control-response (gethash "response" line) (plist-get context :state)
                                                      (plist-get context :selection) (plist-get context :approval)))
              ("rate_limit_event" (romacs-agent--claude-rate-limit-event line))
              ((or "custom-title" "ai-title" "summary")
               (when-let* ((title (or (romacs-agent--value (gethash "customTitle" line))
                                      (romacs-agent--value (gethash "aiTitle" line))
                                      (romacs-agent--value (gethash "summary" line))))
                           ((stringp title)))
                 (list (list :type 'title :title title))))
              ((or "prompt_suggestion" "tool_progress" "command_lifecycle") nil)
              (_ (list (list :type 'unknown :raw line)))))))

;;; System and task events

(defun romacs-agent--claude-status (line)
  "Decode status LINE, including the lifetime of a compaction."
  (let ((status (romacs-agent--value (gethash "status" line))))
    (cond ((equal (gethash "compact_result" line) "failed")
           (list (list :type 'error :text (format "Compaction failed: %s" (gethash "compact_error" line)))))
          ((equal status "compacting") (romacs-agent--compaction-events t))
          ((equal (gethash "compact_result" line) "success") (romacs-agent--compaction-events nil))
          (status (list (list :type 'status :text status))))))

(defconst romacs-agent--claude-task-ends
  '(("completed" . completed) ("failed" . failed) ("killed" . stopped) ("stopped" . stopped))
  "The statuses of a Claude Code task's status update that end it, and
the end each is.")

(defun romacs-agent--claude-task-update (task patch)
  "The events of task TASK's status update PATCH: moved to the
background (`task'), or ended (`task-end').  An end comes before the
task's own notification, which the transcript draws with its summary:
it is the workers' rows' alone, and no client is sent it."
  (when (and task (hash-table-p patch))
    (let ((end (cdr (assoc (gethash "status" patch) romacs-agent--claude-task-ends))))
      (delq nil (list (and (eq (gethash "is_backgrounded" patch) t)
                           (list :type 'task :task task :state 'backgrounded))
                      (and end (list :type 'task-end :task task :state end)))))))

(defun romacs-agent--claude-task-says (line)
  "What LINE, a task's notice, says of it: started (in the background or
not), what it is doing, or how it ended."
  (pcase (gethash "subtype" line)
    ("task_started"
     (let ((agent (equal (gethash "task_type" line) "local_agent")))
       (list :state 'started :task (gethash "task_id" line)
             :title (romacs-agent--value (gethash "description" line))
             :subagent agent :background (or agent (eq (gethash "is_backgrounded" line) t)))))
    ("task_progress" (append (list :state 'progress
                                   :activity (or (romacs-agent--value (gethash "last_tool_name" line))
                                                 (romacs-agent--value (gethash "description" line))))
                             ;; A subagent's: its live view's, not the transcript's.
                             (and (romacs-agent--value (gethash "subagent_type" line)) (list :subagent t))))
    (_ (list :state (or (cdr (assoc (gethash "status" line) romacs-agent--claude-task-ends)) 'stopped)
             :summary (romacs-agent--value (gethash "summary" line))))))

(defun romacs-agent--claude-task (line)
  "LINE, a notice of work the harness runs under a tool call (a subagent,
or a command), as `task' events: its tool's :id, else its :task, then
what it says (`romacs-agent--claude-task-says'); a status update moves
it to the background or ends it (`romacs-agent--claude-task-update').
A task starts only under a tool.  Work a subagent runs is that
subagent's: no event."
  (let ((id (romacs-agent--value (gethash "tool_use_id" line)))
        (task (romacs-agent--value (gethash "task_id" line)))
        (subtype (gethash "subtype" line)))
    (cond
     ((or (romacs-agent--value (gethash "parent_task_id" line))
          (eq (gethash "owned_by_subagent" line) t))
      nil)
     ((equal subtype "task_updated") (romacs-agent--claude-task-update task (gethash "patch" line)))
     ((if (equal subtype "task_started") id (or id task))
      (list (append (list :type 'task) (if id (list :id id) (list :task task))
                    (romacs-agent--claude-task-says line)))))))

(defun romacs-agent--claude-system-events (line)
  "Decode a Claude Code system LINE."
  (pcase (gethash "subtype" line)
    ("init" (list (list :type 'session :model (gethash "model" line)
                        :harness-session (gethash "session_id" line)
                        :permission-mode (gethash "permissionMode" line)
                        :mcp (gethash "mcp_servers" line))))
    ("status" (append (and (stringp (gethash "permissionMode" line))
                           (list (list :type 'mode :permission-mode (gethash "permissionMode" line))))
                      (romacs-agent--claude-status line)))
    ((or "task_started" "task_progress" "task_notification" "task_updated") (romacs-agent--claude-task line))
    (_ nil)))

;;; Streamed messages and turn results

(defun romacs-agent--claude-cache-ttl (usage)
  "Seconds the prompt cache a request with USAGE wrote lives: an hour or
five minutes, as it says; nil when it wrote none (served wholly from the
cache, it reports none) or does not say."
  (let ((made (and (hash-table-p usage) (gethash "cache_creation" usage))))
    (when (hash-table-p made)
      (cl-flet ((wrote (key) (let ((n (gethash key made))) (and (numberp n) (> n 0)))))
        (cond ((wrote "ephemeral_1h_input_tokens") 3600)
              ((wrote "ephemeral_5m_input_tokens") 300))))))

(defun romacs-agent--claude-stream-events (line parent id)
  "Decode streamed Claude Code LINE from PARENT with prior message ID."
  (let ((event (gethash "event" line)))
    (pcase (and event (gethash "type" event))
      ("message_start"
       (let ((message (gethash "message" event)))
         (cons (list :type 'record-state :state (list :message (gethash "id" message)))
               (unless parent
                 (list (list :type 'cache :ttl (romacs-agent--claude-cache-ttl (gethash "usage" message))))))))
      ("content_block_delta"
       (let ((delta (gethash "delta" event)))
         (cons (list :type 'record-state :state (list :streamed id))
               (pcase (gethash "type" delta)
                 ("text_delta" (list (list :type 'delta :text (gethash "text" delta) :parent parent :message id)))
                 ("thinking_delta" (list (list :type 'thinking :text (gethash "thinking" delta) :parent parent))))))))))

(defun romacs-agent--claude-assistant-events (line parent streamed)
  "Decode Claude LINE from PARENT given STREAMED.
Keep API errors until turn end."
  (let ((uuid (gethash "uuid" line))
        (message (gethash "message" line))
        (code (romacs-agent--value (gethash "error" line))))
    (append (when (and (not parent) (stringp uuid))
              (list (list :type 'record-state :state (list :resume-at uuid))))
            (when (and (not parent) (stringp code))
              (list (list :type 'handshake :state (list :api-error code))))
            (romacs-agent--claude-message-events message parent streamed))))

(defun romacs-agent--claude-reason (result)
  "Why RESULT, a turn's end, failed, in the harness's words, or nil."
  (when (eq (gethash "is_error" result) t)
    (let ((errors (append (romacs-agent--value (gethash "errors" result)) nil)))
      (if errors
          (mapconcat (lambda (e) (if (stringp e) e (romacs-agent--json e))) errors "; ")
        (romacs-agent--value (gethash "result" result))))))

(defun romacs-agent--claude-result-events (line api-error &optional refused)
  "Decode a Claude Code result LINE, API-ERROR the code its turn's API
error said (`romacs-agent--claude-assistant-events'), or nil; REFUSED,
its account refused a request of the turn
\(`romacs-agent--claude-rate-limit-event')."
  (list (list :type 'done :cost (gethash "total_cost_usd" line)
              :error (eq (gethash "is_error" line) t) :text (gethash "result" line)
              ;; Its account's sign-in refused.
              :failure (and (eq (gethash "is_error" line) t) (equal api-error "authentication_failed")
                            'authentication)
              ;; Refused at a usage limit: its instance's, or its model's
              ;; alone (one that needs usage credits the account has spent;
              ;; its other models still run).
              ;; A turn that says no API error at all, a compaction's, ends
              ;; at the limit its account's report said it was refused at.
              :limit (pcase (romacs-agent--value (gethash "api_error" line))
                       ("usage_limit_reached" t) ("model_requires_usage_credits" 'model)
                       ('nil (and refused (not api-error) t)))
              :reason (romacs-agent--claude-reason line)
              :duration (let ((ms (gethash "duration_ms" line))) (and (numberp ms) (/ ms 1000.0)))
              :context-window (let ((usage (gethash "modelUsage" line)) (window nil))
                                (when (hash-table-p usage)
                                  (maphash (lambda (_ model)
                                             (let ((size (and (hash-table-p model) (gethash "contextWindow" model))))
                                               (when (numberp size) (setq window (max size (or window 0))))))
                                           usage))
                                window))))

;;; Control requests and replies

(defun romacs-agent--claude-questions (input)
  "AskUserQuestion's INPUT as an `approval' event's :questions: each
\(QUESTION :header HEADER :options LABELS :notes ((LABEL . DESCRIPTION) ...)
:multi MULTI)."
  (let ((questions (and (hash-table-p input) (gethash "questions" input))))
    (cl-loop for q across (if (vectorp questions) questions [])
             for options = (cl-loop for o across (let ((o (gethash "options" q))) (if (vectorp o) o []))
                                    collect (cons (gethash "label" o) (romacs-agent--value (gethash "description" o))))
             when (stringp (gethash "question" q))
             collect (list (gethash "question" q)
                           :header (romacs-agent--value (gethash "header" q))
                           :options (mapcar #'car options)
                           :notes (cl-remove-if-not #'cdr options)
                           :multi (eq (gethash "multiSelect" q) t)))))

(defun romacs-agent--claude-request-event (id request)
  "The approval event for REQUEST ID from Claude Code."
  (when (hash-table-p request)
    (let ((tool (gethash "tool_name" request))
          (input (gethash "input" request)))
      (list :type 'approval :request-id id :tool tool :input input
            :description (gethash "description" request) :plan (equal tool "ExitPlanMode")
            :questions (and (equal tool "AskUserQuestion") (romacs-agent--claude-questions input))))))

(defun romacs-agent--claude-control-request (owed id request)
  "Decode Claude Code's control REQUEST with ID and the currently OWED lines."
  (pcase (gethash "subtype" request)
    ("hook_callback"
     (list (list :type 'handshake
                 :state (list :owed (append owed (list (list :hook id request)))))))
    ("can_use_tool"
     (let* ((event (romacs-agent--claude-request-event id request))
            (input (plist-get event :input))
            (plan (and (plist-get event :plan) (hash-table-p input)
                       (romacs-agent--value (gethash "plan" input)))))
       (append
        (and (stringp plan) (not (string-empty-p (string-trim plan))) (list (list :type 'plan :text plan)))
        (list (append event
                      (list :user (and (member (plist-get event :tool) '("AskUserQuestion" "ExitPlanMode")) t)
                            :approval-wire request))))))))

(defun romacs-agent--claude-mode-refused (state id response)
  "Decode Claude Code's mode refusal RESPONSE for ID and prior driver STATE."
  (let ((asked (plist-get state :mode-asked)))
    (cons (list :type 'error :text (format "Claude Code would not switch to %s mode: %s"
                                           (or asked "that") (or (romacs-agent--value (gethash "error" response)) "")))
          (cond ((equal asked "plan") (list (list :type 'plan-refused)))
                ((not (member asked '(nil "default")))
                 (list (list :type 'mode-refused :mode asked)
                       (list :type 'handshake
                             :state (list :owed (append (plist-get state :owed)
                                                        (list (list :line (format "romacs-mode-default-%s" id) "default")))))))))))

(defun romacs-agent--claude-control-response (response state selection approval)
  "Decode RESPONSE with driver STATE and its known SELECTION or APPROVAL."
  (let ((id (gethash "request_id" response))
        (subtype (gethash "subtype" response)))
    (when id
      (cond
       (selection
        (list (list :type 'selection-ack :request-id id :ok (equal subtype "success"))))
       ((equal id (plist-get state :initialize))
        (let* ((answer (gethash "response" response))
               (models (and (hash-table-p answer) (romacs-agent--claude-models answer))))
          (append (when models (list (list :type 'model-inventory :models models)))
                  '((:type handshake :state (:initialized t))))))
       (approval
        (list (list :type 'approval-withdrawn :request-id id)))
       ((string-prefix-p "romacs-usage-" id) (list (romacs-agent--claude-usage-answer response)))
       ((and (string-prefix-p "romacs-mode-" id) (equal subtype "error"))
        (romacs-agent--claude-mode-refused state id response))))))

(defun romacs-agent--claude-models (answer)
  "The model rows in ANSWER, what Claude Code says to `initialize': each
model by the id its alias resolves to, its label and efforts and nothing
else of the answer, which also describes the account.  The \"default\"
alias is no model."
  (let ((models (gethash "models" answer)))
    (cl-loop for model across (if (vectorp models) models [])
             for id = (and (hash-table-p model)
                           (or (romacs-agent--value (gethash "resolvedModel" model)) (gethash "value" model)))
             for efforts = (and id (romacs-agent--value (gethash "supportedEffortLevels" model)))
             when (and (stringp id) (not (equal (gethash "value" model) "default")))
             ;; No efforts is what it says too: not left to the catalogue.
             collect (cons id (list :label (or (romacs-agent--value (gethash "displayName" model)) id)
                                    :efforts (and (vectorp efforts) (append efforts nil)))))))

(defun romacs-agent--claude-probed-models (line)
  "What LINE says to the models probe's `initialize', or nil."
  (let ((response (and (equal (gethash "type" line) "control_response") (gethash "response" line))))
    (when (and (hash-table-p response) (equal (gethash "request_id" response) "romacs-models"))
      (if (and (equal (gethash "subtype" response) "success") (hash-table-p (gethash "response" response)))
          (list :models (romacs-agent--claude-models (gethash "response" response)))
        (list :error (format "%s" (or (romacs-agent--value (gethash "error" response)) "refused")))))))

;;; Usage snapshots and rate limits

(defun romacs-agent--claude-iso (text)
  "TEXT, an ISO 8601 time, in seconds since the epoch; nil for no time."
  (and (stringp text) (float-time (parse-iso8601-time-string text))))

(defun romacs-agent--claude-percent (table key)
  "TABLE's KEY, a percentage, or nil when it is not a number."
  (let ((value (and (hash-table-p table) (gethash key table))))
    (and (numberp value) value)))

(defconst romacs-agent--claude-model-weeks '(("seven_day_opus" . "Weekly · Opus") ("seven_day_sonnet" . "Weekly · Sonnet"))
  "The account's own weekly windows of one model family, by id, and their
names: full, they refuse the account.")

(defun romacs-agent--claude-window (id used resets)
  "Claude window ID, USED until RESETS, as a usage window: an Opus or
Sonnet week named so (`romacs-agent--claude-model-weeks')."
  (if-let* ((label (cdr (assoc id romacs-agent--claude-model-weeks))))
      (romacs-agent-usage-window id used resets :minutes 10080 :label label)
    (romacs-agent-usage-window id used resets)))

(defun romacs-agent--claude-rows (limits)
  "The usage windows LIMITS name, as (ID PERCENT RESETS MODEL) each:
five_hour, seven_day and the Opus and Sonnet weeks as themselves, and
those of one model (model_scoped, as `get_usage' says them, or the
endpoint's `limits'), MODEL its name."
  (let ((all (gethash "limits" limits)))
    (cl-flet ((kind (name) (seq-filter (lambda (l) (and (hash-table-p l) (equal (gethash "kind" l) name)))
                                       (if (vectorp all) all []))))
      (append
       (cl-loop for (id . also) in '(("five_hour" . "session") ("seven_day" . "weekly_all"))
                for window = (gethash id limits)
                for other = (car (kind also))
                for percents = (delq nil (list (romacs-agent--claude-percent window "utilization")
                                               (romacs-agent--claude-percent other "percent")))
                when percents
                collect (list id (apply #'max percents)
                              (romacs-agent--claude-iso (or (and (hash-table-p window) (gethash "resets_at" window))
                                                            (and other (gethash "resets_at" other))))))
       (cl-loop for row across (let ((rows (gethash "model_scoped" limits))) (if (vectorp rows) rows []))
                for percent = (romacs-agent--claude-percent row "utilization")
                when (and percent (stringp (gethash "display_name" row)))
                collect (list nil percent (romacs-agent--claude-iso (gethash "resets_at" row)) (gethash "display_name" row)))
       (cl-loop for row in (kind "weekly_scoped")
                for model = (let ((scope (gethash "scope" row)))
                              (and (hash-table-p scope) (hash-table-p (gethash "model" scope))
                                   (gethash "display_name" (gethash "model" scope))))
                for percent = (romacs-agent--claude-percent row "percent")
                when (and percent (stringp model))
                collect (list nil percent (romacs-agent--claude-iso (gethash "resets_at" row)) model))
       (cl-loop for id in '("seven_day_opus" "seven_day_sonnet")
                for percent = (romacs-agent--claude-percent (gethash id limits) "utilization")
                when percent
                collect (list id percent (romacs-agent--claude-iso (gethash "resets_at" (gethash id limits)))))))))

(defun romacs-agent--claude-spend (limits)
  "The share of its monthly spending limit LIMITS say the account has
spent, a percentage, or nil when it has none: its spend when that is in
one currency and scale, else its extra usage's."
  (let* ((spend (gethash "spend" limits)) (extra (gethash "extra_usage" limits)))
    (cl-flet ((share (used limit) (and (numberp used) (numberp limit) (> limit 0) (* 100.0 (/ (float used) limit)))))
      (or (when (and (hash-table-p spend) (eq (gethash "enabled" spend) t))
            (let ((used (gethash "used" spend)) (limit (gethash "limit" spend)))
              (and (hash-table-p used) (hash-table-p limit)
                   (equal (gethash "currency" used) (gethash "currency" limit))
                   (equal (gethash "exponent" used) (gethash "exponent" limit))
                   (share (gethash "amount_minor" used) (gethash "amount_minor" limit)))))
          (when (and (hash-table-p extra) (eq (gethash "is_enabled" extra) t))
            (or (share (gethash "used_credits" extra) (gethash "monthly_limit" extra))
                (romacs-agent--claude-percent extra "utilization")))))))

(defun romacs-agent--claude-scoped-id (model first)
  "The id of MODEL's own weekly window: `romacs-agent-usage-overage' for
the FIRST, the one a turn's overage report names."
  (if first romacs-agent-usage-overage
    (concat "seven_day_" (replace-regexp-in-string "[^a-z0-9]+" "_" (downcase model)))))

(defun romacs-agent--claude-limits (limits)
  "LIMITS, the rate_limits `get_usage' answers or the usage endpoint's
answer (the same keys), as usage windows (`romacs-agent-usage'): a
window it names as null, or with no number, is not known, never 0%."
  (let ((first t) (windows nil))
    (pcase-dolist (`(,id ,percent ,resets ,model) (romacs-agent--claude-rows limits))
      (let ((id (or id (prog1 (romacs-agent--claude-scoped-id model first) (setq first nil)))))
        (unless (assoc id windows)
          (push (if model
                    (romacs-agent-usage-window id (/ percent 100.0) resets :minutes 10080 :scope model
                                               :label (concat "Weekly · " model))
                  (romacs-agent--claude-window id (/ percent 100.0) resets))
                windows))))
    (when-let* ((spend (romacs-agent--claude-spend limits)))
      (push (romacs-agent-usage-window "monthly_spend" (/ spend 100.0) nil :kind 'monthly :label "Monthly spend"
                                       :scope 'credits)
            windows))
    (nreverse windows)))

(defun romacs-agent--claude-usage-report (limits time &optional plan)
  "Return a `rate-limit' snapshot of LIMITS as of TIME, with PLAN when known.
The usage endpoint and `get_usage' report the same windows.  An empty
object means no windows apply.  Return nil for a missing answer."
  (when (hash-table-p limits)
    (append (list :type 'rate-limit :snapshot t :windows (romacs-agent--claude-limits limits))
            (and time (list :time time))
            (and (stringp plan) (list :plan plan)))))

(defun romacs-agent--claude-usage-answer (response)
  "What Claude Code's RESPONSE to `get_usage' says of its account: a
`rate-limit' snapshot, else its limits marked paused, and why."
  (if (equal (gethash "subtype" response) "success")
      (or (when-let* ((answer (gethash "response" response))
                      ((hash-table-p answer))
                      ((eq (gethash "rate_limits_available" answer) t)))
            (romacs-agent--claude-usage-report (gethash "rate_limits" answer) nil
                                                (romacs-agent--value (gethash "subscription_type" answer))))
          (list :type 'rate-limit :paused "its sign-in has no plan limits"))
    (list :type 'rate-limit :paused (format "its session could not say: %s"
                                            (or (romacs-agent--value (gethash "error" response)) "refused")))))

(defun romacs-agent--claude-limit-status (status)
  (pcase status ("rejected" 'rejected) ("allowed_warning" 'warning) (_ 'allowed)))

(defconst romacs-agent--claude-stream-ids
  (list "five_hour" "seven_day" "seven_day_opus" "seven_day_sonnet" romacs-agent-usage-overage)
  "The windows a turn's report may patch: the account's own (its Opus and
Sonnet weeks among them: full, they refuse the account, as its turns'
ends say), and the overage's, which a snapshot names.  Another model's
window (model_scoped) is known from snapshots alone.")

(defun romacs-agent--claude-stream-window (id status used resets)
  "Window ID a turn's report says is USED (a fraction) until RESETS
\(seconds since the epoch), STATUS its word: full once rejected, but for
the overage's; nil when its use is not known or ID is no window a turn
patches (`romacs-agent--claude-stream-ids')."
  (let ((used (if (and (equal status "rejected") (not (equal id romacs-agent-usage-overage))) 1.0 used)))
    (and (numberp used) (member id romacs-agent--claude-stream-ids)
         (romacs-agent--claude-window id used (and (numberp resets) resets)))))

(defun romacs-agent--claude-windows (info)
  "The window INFO, a rate_limit_info, reports, as usage windows
\(`romacs-agent-usage'): its own alone (its rateLimitType), a turn's
report patching only that, from its unifiedWindows row, else its top
level."
  (when-let* ((top (romacs-agent--value (gethash "rateLimitType" info))))
    (let ((row (let ((windows (gethash "unifiedWindows" info)))
                 (and (hash-table-p windows) (gethash top windows)))))
      (cl-flet ((field (key) (romacs-agent--value (or (and (hash-table-p row) (gethash key row)) (gethash key info)))))
        (delq nil (list (romacs-agent--claude-stream-window top (field "status") (field "utilization") (field "resetsAt"))))))))

(defun romacs-agent--claude-rate-limit-event (line)
  "Decode the usage window reported in Claude Code LINE, a patch of its
account's limits (`romacs-agent-usage').  One that refuses its account
is kept for the turn's end (`romacs-agent--claude-result-events'): a
failed compaction's end says no API error of its own."
  (let ((info (gethash "rate_limit_info" line)))
    (when (hash-table-p info)
      (let ((event (list :type 'rate-limit
                         :status (romacs-agent--claude-limit-status (gethash "status" info))
                         :window (romacs-agent--value (gethash "rateLimitType" info))
                         :windows (romacs-agent--claude-windows info))))
        (cons event (and (romacs-agent-refuses-account-p event)
                         (list (list :type 'handshake :state (list :refused t)))))))))

(provide 'romacs-agent-claude-decode)
;;; romacs-agent-claude-decode.el ends here
