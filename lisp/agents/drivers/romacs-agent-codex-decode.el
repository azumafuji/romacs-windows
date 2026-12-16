;;; romacs-agent-codex-decode.el --- Decode Codex journal records -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Turn app-server records and old exec journals into events using the
;; snapshot supplied by `romacs-agent--codex-decode-context'.

;;; Code:

(require 'cl-lib)
(require 'seq)
(require 'subr-x)
(require 'romacs-agent-driver)
(require 'romacs-agent-drivers)
(require 'romacs-agent-record)
(require 'romacs-agent-transport)
(require 'romacs-agent-usage)
(require 'romacs-agent-codex-tools)

(defconst romacs-agent--codex-maintenance-phases '(probe sample checkpoint stage)
  "Renewal RPC purposes recognized in both live and replayed journals.")

(defun romacs-agent--codex-maintenance-events (direction line state id)
  "Decode renewal RPC ID on LINE in DIRECTION with prior driver STATE."
  (pcase-let* ((`(,_ ,phase ,method ,_) (split-string id ":"))
               (purpose (and phase (intern-soft phase)))
               (request (eq direction 'in))
               (result (romacs-agent--value (gethash "result" line)))
               (event (list :type 'maintenance :purpose purpose :id id :method method :direction direction)))
    (cons (if request (append event (list :params (gethash "params" line)))
            (append event (list :result result :error (romacs-agent-driver-rpc-error line))))
          (when (and (eq purpose 'stage) (equal method "thread/start")
                     (or request (equal id (plist-get state :codex-starting))))
            (let* ((thread (and (hash-table-p result) (gethash "thread" result)))
                   (candidate (and (hash-table-p thread) (gethash "id" thread))))
              (list (list :type 'handshake :state
                          (if request (list :codex-starting id)
                            (list :codex-starting nil :codex-candidate candidate)))))))))

(defun romacs-agent--codex-decode (direction line context)
  "Decode Codex LINE in DIRECTION using CONTEXT."
  (let ((method (gethash "method" line)) (id (gethash "id" line))
        (params (gethash "params" line)) (state (plist-get context :state)))
    (cond ((and (stringp id) (string-prefix-p "renew:" id)
                (if (eq direction 'in) method (not method)))
           (romacs-agent--codex-maintenance-events direction line state id))
          ((eq direction 'in) (romacs-agent--codex-decode-input line context))
          ((gethash "type" line) (romacs-agent--codex-exec-events context line))
          ((not method)
           (romacs-agent--codex-answer state (plist-get context :model) (plist-get context :interrupted)
                                       id line (plist-get context :mode)))
          (id (romacs-agent--codex-asked state id method params))
          ((romacs-agent--codex-other-thread-p (plist-get context :thread) params)
           (when-let* ((thread (gethash "threadId" params))
                       ((not (equal thread (plist-get context :candidate)))))
             (romacs-agent--codex-child-progress thread method params)))
          (t (romacs-agent--codex-notified context method params)))))

(defun romacs-agent--codex-decode-input (object context)
  "Decode OBJECT written to Codex, using the prior CONTEXT."
  (let ((method (gethash "method" object))
        (id (gethash "id" object))
        (state (plist-get context :state)))
    (pcase method
      ((or "turn/start" "turn/steer") (romacs-agent--codex-message state object))
      ("thread/sample"
       (romacs-agent--codex-title-state (list 'pending id (gethash "expectedTurnId" (gethash "params" object)))))
      ("thread/name/set" (romacs-agent--codex-title-state nil))
      ((or "initialize" "initialized" "thread/start" "thread/resume" "thread/fork")
       (let ((sent (if (string-prefix-p "thread/" method) "thread" method))
             (extra (pcase method
                      ("thread/start" (and (plist-get state :experimental) '(:naming new)))
                      ("initialize"
                       (let ((capabilities (gethash "capabilities" (gethash "params" object))))
                         (and (eq (gethash "experimentalApi" capabilities) t) (list :experimental t)))))))
         (list (list :type 'handshake :state (cl-list* :sent sent extra)))))
      ('nil
       (if-let* ((request (plist-get context :request)))
           (romacs-agent--codex-answered (romacs-agent-driver-approval-id (plist-get state :run) id)
                                        (nth 2 request) (gethash "result" object))
         (romacs-agent-driver-paid (plist-get state :owed)
                                  (lambda (owed) (and (eq (car owed) :reply) (equal (cadr owed) id)))))))))

(defun romacs-agent--codex-other-thread-p (own params)
  "Whether PARAMS identifies a thread other than the session's OWN."
  (let ((thread (and (hash-table-p params)
                     (or (gethash "threadId" params)
                         (when-let* ((nested (gethash "thread" params)) ((hash-table-p nested)))
                           (gethash "id" nested))))))
    (and own (stringp thread) (not (equal own thread)))))

;;; Messages and approvals

(defun romacs-agent--codex-message (state object)
  "The events of message OBJECT from the prior driver STATE: for a steer
what to do should it miss its turn.  A missed steer's turn is its
message again: its text and record (another session's) the steer's."
  (let* ((params (gethash "params" object))
         (steer (romacs-agent--value (gethash "clientUserMessageId" params)))
         (retry (and steer (lambda (entry) (and (eq (car entry) :turn) (equal (cadr entry) steer)))))
         (owed (and retry (cl-find-if retry (plist-get state :owed))))
         (text (if owed (nth 2 owed) (romacs-agent--text-of (gethash "input" params))))
         (messages (if owed (nth 4 owed) (romacs-agent--messages-of (gethash "romacsMessages" object))))
         (images (if-let* ((files (gethash "images" object))) (append files nil)
                   (cl-loop for item across (gethash "input" params)
                            when (equal (gethash "type" item) "localImage") collect (gethash "path" item)))))
    (cons (append (list :type 'input :text text :images images) (and messages (list :messages messages)))
          (cond ((equal (gethash "method" object) "turn/steer")
                 (let ((entry (list (gethash "id" object) text images messages)))
                   (list (list :type 'handshake :state (list :steers (cons entry (plist-get state :steers)))))))
                (owed (romacs-agent-driver-paid (plist-get state :owed) retry))))))

(defun romacs-agent--codex-steered (state id error)
  "Steer ID answered: done with, or, failed with ERROR (its turn ended
first), owed as a turn of its own."
  (let* ((steer (assoc id (plist-get state :steers)))
         (steers (remove steer (plist-get state :steers))))
    (if (not (and error steer))
        (list (list :type 'handshake :state (list :steers steers)))
      (list (list :type 'status :text (format "Not steered (%s): sent as a new turn" error))
            (list :type 'handshake
                  :state (list :steers steers
                               :owed (append (plist-get state :owed) (list (cons :turn steer)))))))))

(defun romacs-agent--codex-asked (state id method params)
  "The events of request ID, METHOD with PARAMS, Codex asks of Romacs:
An approval or questions go to the user.  STATE holds the run and its
owed lines."
  (let* ((wire (list id method params))
         (handle (romacs-agent-driver-approval-id (plist-get state :run) id))
         ;; Answers are journaled and shown.
         (secret (and (equal method "item/tool/requestUserInput")
                      (cl-some (lambda (q) (eq (gethash "isSecret" q) t)) (gethash "questions" params))))
         (event (unless secret (romacs-agent--codex-request-event handle wire))))
    (if event
        (list (append event (list :approval-wire wire)))
      (append (when secret
                (list (list :type 'status :text "Codex asked for a secret: answer it in Codex's own client")))
              (list (list :type 'handshake
                          :state (list :owed (append (plist-get state :owed)
                                                     (list (list :reply id method))))))))))

(defun romacs-agent--codex-request-event (id request)
  "Describe Codex REQUEST with handle ID, or nil if unsupported."
  (pcase-let* ((`(,_ ,method ,params) request)
               (user (equal method "item/tool/requestUserInput"))
               (`(,tool ,input)
                (pcase method
                  ("item/commandExecution/requestApproval"
                   (list "Bash" (romacs-mcp--object "command" (romacs-agent--value (gethash "command" params))
                                                   "cwd" (romacs-agent--value (gethash "cwd" params)))))
                  ("item/fileChange/requestApproval"
                   (list "Edit" (romacs-mcp--object "grantRoot" (or (romacs-agent--value (gethash "grantRoot" params))
                                                                   :null))))
                  ("item/permissions/requestApproval" (list "Permissions" (gethash "permissions" params)))
                  ("item/tool/requestUserInput" (list "Question" params)))))
    (when tool
      (list :type 'approval :request-id id :tool tool :input input
            :questions (and user (romacs-agent--codex-questions params))
            :user user :description (romacs-agent--value (gethash "reason" params))))))

(defun romacs-agent--codex-questions (params)
  "`item/tool/requestUserInput''s PARAMS as an `approval' event's
:questions (`romacs-agent--claude-questions''s shape).  Each takes words
of the user's own too: Codex marks every one isOther."
  (cl-loop for q across (gethash "questions" params)
           for options = (cl-loop for o across (or (romacs-agent--value (gethash "options" q)) [])
                                  collect (cons (gethash "label" o) (romacs-agent--value (gethash "description" o))))
           collect (list (gethash "question" q)
                         :header (romacs-agent--value (gethash "header" q))
                         :options (mapcar #'car options)
                         :notes (cl-remove-if (lambda (note) (member (cdr note) '(nil ""))) options)
                         :multi nil)))

(defun romacs-agent--codex-answered (id asked result)
  "Decode reply RESULT to approval ID with the ASKED input."
  (list (list :type 'answered :request-id id
              :answers (romacs-agent--codex-given-answers asked result)
              :behavior (if (or (member (gethash "decision" result) '("accept" "acceptForSession"))
                                (cl-some (lambda (key)
                                           (let ((given (gethash key result)))
                                             (and (hash-table-p given) (> (hash-table-count given) 0))))
                                         '("permissions" "answers")))
                            "allow" "deny"))))

(defun romacs-agent--codex-given-answers (params result)
  "The answers RESULT gives `requestUserInput''s PARAMS, as Claude's are:
a table from each question to its answers' labels, joined; nil when it
gives none."
  (let ((given (and (hash-table-p result) (gethash "answers" result))) (object (romacs-mcp--object)))
    (when (and (hash-table-p given) (hash-table-p params) (vectorp (gethash "questions" params)))
      (cl-loop for q across (gethash "questions" params)
               for answer = (gethash (gethash "id" q) given)
               for labels = (and (hash-table-p answer) (gethash "answers" answer))
               when (and (stringp (gethash "question" q)) (vectorp labels))
               do (puthash (gethash "question" q) (mapconcat (lambda (l) (format "%s" l)) labels ", ") object))
      (and (> (hash-table-count object) 0) object))))

;;; App-server replies and thread names

(defun romacs-agent--codex-answer (state model interrupted id object &optional mode)
  "Decode the answer OBJECT for request ID, with driver STATE.
MODEL is the configured fallback.  INTERRUPTED says a prior turn was cut.
MODE, when non-nil, is the session's configured `:mode' override."
  (let ((result (romacs-agent--value (gethash "result" object)))
        (error (romacs-agent-driver-rpc-error object))
        (method (romacs-agent-driver-rpc-method id)))
    (pcase method
      ((or "initialize" "thread/start" "thread/resume" "thread/fork")
       (cond (error (list (list :type 'error :text (format "Codex could not start: %s" error))))
             ((equal method "initialize") (list (list :type 'handshake :state (list :initialized t))))
             (t (romacs-agent--codex-thread-events result model mode interrupted))))
      ("turn/start"
       (if error (list (list :type 'done :error t :text error :reason error))
         (romacs-agent--codex-turn-ack state result)))
      ("thread/sample" (romacs-agent--codex-title-answer state id result error))
      ("thread/read" (and (hash-table-p result) (romacs-agent--codex-title-events result)))
      ("turn/steer" (romacs-agent--codex-steered state id error))
      ((or "thread/name/set" "turn/interrupt") nil)
      ("thread/revert" (if error
                           (list (list :type 'error :text (format "Codex could not roll back: %s" error))
                                 (list :type 'reverted :error error))
                         (list (list :type 'reverted))))
      (_ (and error (list (list :type 'error :text error)))))))

(defun romacs-agent--codex-thread-events (result model mode interrupted)
  "Open the thread in RESULT with fallback MODEL and configured MODE.
Finish any prior turn cut short when INTERRUPTED."
  (let* ((thread (gethash "thread" result))
         (id (gethash "id" thread))
         (title (gethash "name" thread))
         (selected (or (romacs-agent--value (gethash "model" result)) model))
         (effort (gethash "reasoningEffort" result))
         (reported (or mode (romacs-agent--codex-mode result)))
         (patch (append (list :thread id) (romacs-agent--codex-speed-patch result)
                        (and (stringp effort) (list :reported-effort (cons selected effort))))))
    (append (list (list :type 'handshake :state patch)
                  (append (list :type 'session :harness-session id :model selected)
                          (and reported (list :permission-mode reported))))
            (and (stringp title) (list (list :type 'title :title title)))
            (and interrupted (list (list :type 'done :error t :interrupted t :reason "Cut short when Codex stopped"))))))

(defun romacs-agent--codex-mode (result)
  "The permission mode a thread's start RESULT says, as Codex puts it:
its approval policy, sandbox and approvals reviewer, one word each, or
nil when it says no policy."
  (let ((approval (romacs-agent--value (gethash "approvalPolicy" result)))
        (sandbox (romacs-agent--value (gethash "sandbox" result))))
    (when approval
      (string-join (list (if (stringp approval) approval "granular")
                         (or (and (hash-table-p sandbox) (romacs-agent--value (gethash "type" sandbox))) "?")
                         (or (romacs-agent--value (gethash "approvalsReviewer" result)) "user"))
                   " "))))

(defun romacs-agent--codex-speed-patch (settings)
  "Report a speed only when SETTINGS names a tier, clearing an unknown one."
  (when (and (hash-table-p settings) (gethash "serviceTier" settings))
    (list :speed (pcase (gethash "serviceTier" settings)
                   ((or "priority" "fast") "fast")
                   ("ultrafast" "ultrafast")
                   ("default" "standard")))))

(defun romacs-agent--codex-title-state (phase)
  "Record naming PHASE in the driver, advanced by journal echoes."
  (list (list :type 'handshake :state (list :naming phase))))

(defun romacs-agent--codex-title-answer (state id result error)
  "Accept a single-line title for the pending sample ID in STATE.
A failed RESULT or ERROR leaves the turn and its prompt title alone."
  (pcase (plist-get state :naming)
    (`(pending ,request ,turn)
     (when (equal request id)
       (let* ((text (and (not error) (hash-table-p result)
                         (equal turn (gethash "sourceTurnId" result)) (gethash "text" result)))
              (name (and (stringp text) (string-trim text))))
         (romacs-agent--codex-title-state
          (and name (not (string-empty-p name)) (<= (length name) 60)
               (not (string-match-p "[[:cntrl:]]" name)) (list 'set name))))))))

(defun romacs-agent--codex-title-events (params)
  "Decode a thread start or name update from PARAMS."
  (let* ((thread (romacs-agent--value (gethash "thread" params)))
         (name (or (romacs-agent--value (gethash "threadName" params))
                   (and (hash-table-p thread) (romacs-agent--value (gethash "name" thread))))))
    (and (stringp name) (list (list :type 'title :title name)))))

;;; Notifications

(defconst romacs-agent--codex-ignored-notifications
  '("thread/status/changed" "thread/readState/changed" "item/reasoning/summaryPartAdded"
    "mcpServer/startupStatus/updated" "remoteControl/status/changed" "skills/changed" "turn/diff/updated"
    "item/fileChange/outputDelta" "item/fileChange/patchUpdated" "item/reasoning/textDelta" "item/plan/delta"
    "hook/started" "hook/completed" "turn/moderationMetadata")
  "Notifications on the session's thread that produce no events.")

(defun romacs-agent--codex-notified (context method params)
  "Decode notification METHOD with PARAMS and prior CONTEXT."
  (let ((state (plist-get context :state)))
    (pcase method
      ("turn/started" (cons '(:type record-state :state (:reply nil)) (romacs-agent--codex-turn-ack state params)))
      ("turn/completed" (romacs-agent--codex-turn-completed-events state (plist-get context :reply) params))
      ((or "item/started" "item/completed")
       (let ((item (gethash "item" params)) (completed (equal method "item/completed")))
         (if (and completed (eq (plist-get state :naming) 'new) (equal (gethash "type" item) "userMessage"))
             (romacs-agent--codex-title-state (list 'sample (gethash "turnId" params)))
           (romacs-agent--codex-item-events context item completed))))
      ("item/agentMessage/delta" (romacs-agent--codex-message-delta params))
      ("item/reasoning/summaryTextDelta" (romacs-agent--codex-summary-delta params (plist-get context :shown)))
      ("item/commandExecution/outputDelta"
       (list (list :type 'tool-output :id (gethash "itemId" params) :text (gethash "delta" params))))
      ("item/mcpToolCall/progress"
       (when-let* ((message (romacs-agent--value (gethash "message" params))))
         (list (list :type 'tool-output :id (gethash "itemId" params) :text (concat message "\n")))))
      ("turn/plan/updated" (list (list :type 'status :text (romacs-agent--codex-plan params (plist-get context :marks)))))
      ("account/rateLimits/updated" (romacs-agent--codex-rate-limits-events params))
      ("thread/tokenUsage/updated" (romacs-agent--codex-token-usage-events state params))
      ((or "thread/name/updated" "thread/started") (romacs-agent--codex-title-events params))
      ((and (or "thread/goal/updated" "thread/goal/cleared") (guard (hash-table-p params)))
       (romacs-agent--codex-goal-events method params))
      ("error"
       (let ((text (romacs-agent-driver-rpc-error params)))
         (if (eq (gethash "willRetry" params) t) (list (list :type 'status :text (format "Retrying: %s" text)))
           (list (list :type 'error :text text)))))
      ("serverRequest/resolved"
       (when-let* ((id (plist-get context :resolved))) (list (list :type 'answered :request-id id :how 'harness))))
      ("model/rerouted" (list (list :type 'status :text (format "Model rerouted to %s" (gethash "toModel" params)))))
      ((or "warning" "configWarning" "deprecationNotice")
       (list (list :type 'status :text (or (gethash "message" params) (gethash "summary" params)))))
      ("thread/settings/updated"
       (when-let* ((patch (romacs-agent--codex-speed-patch (gethash "threadSettings" params))))
         (list (list :type 'handshake :state patch))))
      ("thread/compacted" (romacs-agent--compaction-events nil))
      ((and "item/commandExecution/terminalInteraction" (guard (equal (gethash "stdin" params) ""))) nil)
      ((guard (or (string-prefix-p "account/" method) (member method romacs-agent--codex-ignored-notifications))) nil)
      (_ (list (list :type 'unknown :raw params :method method))))))

(defun romacs-agent--codex-turn-ack (state params)
  "Accept a turn ID from a reply or notification in PARAMS unless STATE saw it end."
  (when-let* ((turn (gethash "turn" params))
              (id (gethash "id" turn)))
    (unless (member id (plist-get state :ended))
      (list (list :type 'handshake :state (list :turn id))))))

(defun romacs-agent--codex-turn-completed-events (state reply params)
  "Decode completed turn PARAMS with driver STATE and last REPLY."
  (let* ((turn (gethash "turn" params)) (id (gethash "id" turn))
         (active (plist-get state :turn)) (ended (plist-get state :ended)))
    ;; A turn may finish before its start is acknowledged.
    (unless (or (and id (member id ended)) (and active id (not (equal id active))))
      (list '(:type record-state :state (:message nil))
            (list :type 'handshake :state (list :turn nil :ended (seq-take (cons id ended) 8) :thinking nil))
            (romacs-agent--codex-done turn reply (plist-get state :window))))))

(defun romacs-agent--codex-done (turn reply window)
  "Decode the end of TURN using the prior REPLY and context WINDOW."
  (let* ((status (gethash "status" turn))
         (interrupted (equal status "interrupted"))
         (error (gethash "error" turn))
         (info (and (hash-table-p error) (gethash "codexErrorInfo" error)))
         (reason (or (romacs-agent-driver-rpc-error turn) (and interrupted "Interrupted")))
         (ms (gethash "durationMs" turn)))
    (list :type 'done :native-turn (gethash "id" turn) :text reply :error (not (equal status "completed"))
          :interrupted interrupted :reason reason :duration (and (numberp ms) (/ ms 1000.0))
          :limit (equal info "usageLimitExceeded")
          :failure (and (equal info "unauthorized") 'authentication)
          :context-window window)))

(defun romacs-agent--codex-goal-events (method params)
  "Decode Codex's goal notification METHOD with PARAMS."
  (let* ((thread (gethash "threadId" params))
         (goal (gethash "goal" params))
         (status (and (hash-table-p goal) (gethash "status" goal))))
    (when (and (stringp thread) (or (stringp status) (equal method "thread/goal/cleared")))
      (list (list :type 'handshake
                  :state (list :renew-block
                               (when (and status (not (equal status "complete")))
                                 (cons thread "Codex keeps the unfinished goal on this thread"))))))))

(defun romacs-agent--codex-plan (params marks)
  "Format a plan update from PARAMS, using MARKS by step status."
  (let ((steps (mapconcat (lambda (step)
                            (concat (or (alist-get (gethash "status" step) marks nil nil #'equal)
                                        (alist-get 'default marks)) " "
                                    (gethash "step" step)))
                          (gethash "plan" params) "  ")))
    (concat "Plan: " (if-let* ((why (romacs-agent--value (gethash "explanation" params)))) (concat why "  ") "") steps)))

(defun romacs-agent--codex-token-usage-events (state params)
  "Decode context usage PARAMS with the previous window in STATE."
  (let* ((usage (gethash "tokenUsage" params))
         (window (romacs-agent--value (gethash "modelContextWindow" usage))))
    (append (list (list :type 'usage :context-used (gethash "totalTokens" (gethash "last" usage))))
            (when (and window (not (eql window (plist-get state :window))))
              (list (list :type 'handshake :state (list :window window)))))))

(defun romacs-agent--codex-rate-limits-events (params)
  "Decode Codex account usage PARAMS into a `rate-limit' patch of its
account's limits (`romacs-agent-usage'): its main allowance's windows,
not a model's own."
  (when-let* ((limits (gethash "rateLimits" params))
              ((hash-table-p limits))
              ((member (romacs-agent--value (gethash "limitId" limits)) '(nil "codex"))))
    (let* ((plan (gethash "planType" limits))
           (monthly (member plan '("free" "go")))
           (windows (cl-loop for place in '("primary" "secondary")
                             for window = (romacs-agent--codex-window (gethash place limits) place monthly)
                             when window collect window)))
      (when windows
        (list (append (list :type 'rate-limit :windows windows) (and (stringp plan) (list :plan plan))))))))

(defun romacs-agent--codex-window (window place monthly)
  "A limit WINDOW Codex reports at PLACE (primary, secondary), as a usage
window (`romacs-agent-usage'), or nil: named by its length (five_hour,
seven_day, N_minutes), one that says none as its place's on Codex's
plans, MONTHLY the plans whose first is a month."
  (when (and (hash-table-p window) (numberp (gethash "usedPercent" window)))
    (let ((mins (or (romacs-agent--value (gethash "windowDurationMins" window))
                    (pcase place ("primary" (if monthly 43200 300)) (_ 10080))))
          (resets (romacs-agent--value (gethash "resetsAt" window))))
      (romacs-agent-usage-window (romacs-agent--codex-window-name mins place) (/ (gethash "usedPercent" window) 100.0)
                                 (and (numberp resets) resets) :minutes mins))))

(defun romacs-agent--codex-window-name (mins place)
  "A window MINS long, at PLACE: five_hour, seven_day, N_minutes, else PLACE."
  (pcase mins (300 "five_hour") (10080 "seven_day") ((pred numberp) (format "%d_minutes" mins)) (_ place)))

;;; Streamed and completed items

(defun romacs-agent--codex-item-events (context item completed)
  "Decode an ITEM with its COMPLETED flag, updating CONTEXT's reasoning activity."
  (let ((type (gethash "type" item)) (id (gethash "id" item)))
    (append (when (and (equal type "reasoning")
                       (or (not completed) (equal id (plist-get (plist-get context :state) :thinking))))
              (list (list :type 'handshake :state (list :thinking (unless completed id)))))
            (romacs-agent--codex-decode-item type id item completed (plist-get context :shown)))))

(defun romacs-agent--codex-decode-item (type id item completed shown)
  "Decode ITEM of TYPE by ID, given whether COMPLETED and what was SHOWN."
  (pcase type
    ("agentMessage"
     (when completed
       (let ((text (gethash "text" item)))
         (list (list :type 'record-state :state (list :reply text))
               (list :type 'delta :text (if shown "\n" (concat text "\n")) :message id)
               (list :type 'message-end :message id)))))
    ("reasoning" (when completed (romacs-agent--codex-summary-end id item shown)))
    ("contextCompaction" (romacs-agent--compaction-events (not completed) (and completed "Context compacted")))
    ;; A plan proposed (plan mode): the completed item is the plan, no
    ;; request; proceeding with it is leaving plan mode (:proceed).
    ("plan" (when (and completed (stringp (gethash "text" item)))
              (list (list :type 'plan :text (gethash "text" item) :proceed t))))
    ("subAgentActivity"
     (when (or completed (equal (gethash "kind" item) "started"))
       (romacs-agent--codex-activity-events item)))
    ("collabAgentToolCall"
     (append (romacs-agent--codex-tool-events id item completed shown)
             (and completed (romacs-agent--codex-collab-events item))))
    ((or "userMessage" "hookPrompt" "todo_list" "error") nil)
    (_ (romacs-agent--codex-tool-events id item completed shown))))

(defun romacs-agent--codex-message-delta (params)
  "Emit the reply text in PARAMS and mark the message as streamed."
  (let ((id (gethash "itemId" params)))
    (list (list :type 'record-state :state (list :streamed id))
          (list :type 'delta :text (gethash "delta" params) :message id))))

(defun romacs-agent--codex-summary-delta (params stream)
  "Emit the public summary delta in PARAMS.  STREAM is (ID PART . CHUNKS),
with the chunks newest first until completion."
  (when-let* ((delta (gethash "delta" params))
              ((and (stringp delta) (not (string-empty-p delta)))))
    (let* ((part (gethash "summaryIndex" params 0))
           (text (if (and stream (not (equal part (cadr stream)))) (concat "\n\n" delta) delta))
           (next (cl-list* (gethash "itemId" params) part text (cddr stream))))
      (list (list :type 'record-state :state (list :message next))
            (list :type 'thinking :text text)))))

(defun romacs-agent--codex-summary-end (id item stream)
  "Finish ITEM's public summary under ID, adding only what STREAM lacks."
  (let* ((parts (romacs-agent--value (gethash "summary" item)))
         (full (string-join (seq-filter (lambda (s) (and (stringp s) (not (string-empty-p s)))) parts) "\n\n"))
         (seen (apply #'concat (reverse (cddr stream)))))
    (append (when stream '((:type record-state :state (:message nil))))
            (when (and (> (length full) (length seen)) (string-prefix-p seen full))
              (list (list :type 'thinking :text (substring full (length seen)))))
            (when (or stream (not (string-empty-p full)))
              (list (list :type 'message-end :message id))))))

;;; Earlier `codex exec --json' journals

(defun romacs-agent--codex-exec-events (context line)
  "Decode a journaled `codex exec --json' LINE with prior CONTEXT."
  (let ((type (gethash "type" line)))
    (pcase type
      ("thread.started" (list (list :type 'session :harness-session (gethash "thread_id" line)
                                    :model (plist-get context :model))))
      ("turn.started" '((:type record-state :state (:reply nil))))
      ((or "item.started" "item.completed")
       (let ((item (romacs-agent--codex-exec-item (gethash "item" line))))
         (romacs-agent--codex-decode-item (gethash "type" item) (plist-get context :id) item
                                         (equal type "item.completed") (plist-get context :shown))))
      ("item.updated" nil)
      ("turn.completed" (list (list :type 'done :text (plist-get context :reply))))
      ("turn.failed" (list (list :type 'done :error t :text (or (romacs-agent-driver-rpc-error line) "turn failed"))))
      ("error" (list (list :type 'error :text (gethash "message" line))))
      (_ (list (list :type 'unknown :raw line))))))

(defun romacs-agent--codex-exec-item (item)
  "An exec run's ITEM in the app-server's words."
  (let ((item (copy-hash-table item)))
    (pcase-dolist (`(,old . ,new) '(("aggregated_output" . "aggregatedOutput") ("exit_code" . "exitCode")))
      (when-let* ((value (gethash old item))) (puthash new value item)))
    (puthash "type" (romacs-agent--codex-exec-item-type item) item)
    item))

(defun romacs-agent--codex-exec-item-type (item)
  "Return an exec ITEM's type in app-server's words."
  (pcase (gethash "type" item)
    ("agent_message" "agentMessage") ("command_execution" "commandExecution")
    ("mcp_tool_call" "mcpToolCall") ("file_change" "fileChange") ("web_search" "webSearch")
    (type type)))

(provide 'romacs-agent-codex-decode)
;;; romacs-agent-codex-decode.el ends here
