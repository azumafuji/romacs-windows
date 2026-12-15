;;; romacs-agent-agy-decode.el --- Decode Antigravity ACP records into events  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Code:

(require 'cl-lib)
(require 'seq)
(require 'subr-x)
(require 'romacs-agent-agy-approvals)
(require 'romacs-agent-agy-brain)
(require 'romacs-agent-agy-tools)
(require 'romacs-agent-agy-usage)
(require 'romacs-agent-driver)
(require 'romacs-agent-transport)

;;; Models and config options

(defconst romacs-agent--agy-effort-order '("low" "medium" "high" "xhigh" "max")
  "Canonical order of Antigravity thinking levels.")

(defun romacs-agent--agy-config-option (options id)
  "Find config option ID in ACP configOptions vector OPTIONS."
  (when (vectorp options)
    (cl-loop for opt across options
             when (and (hash-table-p opt) (equal (gethash "id" opt) id))
             return opt)))

(defun romacs-agent--agy-model-efforts (base available)
  "Supported effort levels for BASE model id from AVAILABLE model rows."
  (let ((prefix (concat base "-"))
        (found nil))
    (when (vectorp available)
      (cl-loop for item across available
               for mid = (and (hash-table-p item) (gethash "modelId" item))
               when (and (stringp mid) (string-prefix-p prefix mid))
               do (let ((suffix (substring mid (length prefix))))
                    (when (member suffix romacs-agent--agy-effort-order)
                      (cl-pushnew suffix found :test #'equal)))))
    (cl-remove-if-not (lambda (level) (member level found)) romacs-agent--agy-effort-order)))

(defun romacs-agent--agy-models (result)
  "Model rows from ACP `session/new', `session/resume' or
`config_option_update' RESULT."
  (let* ((config-options (romacs-agent--value (gethash "configOptions" result)))
         (model-opt (romacs-agent--agy-config-option config-options "model"))
         (thought-opt (romacs-agent--agy-config-option config-options "thought_level"))
         (models-obj (romacs-agent--value (gethash "models" result)))
         (available (and (hash-table-p models-obj) (romacs-agent--value (gethash "availableModels" models-obj))))
         (current-model (and (hash-table-p model-opt) (romacs-agent--value (gethash "currentValue" model-opt))))
         (current-effort (and (hash-table-p thought-opt) (romacs-agent--value (gethash "currentValue" thought-opt))))
         (model-choices (and (hash-table-p model-opt) (romacs-agent--value (gethash "options" model-opt)))))
    (cond
     ((and (vectorp model-choices) (> (length model-choices) 0))
      (cl-loop for choice across model-choices
               for id = (and (hash-table-p choice) (gethash "value" choice))
               for label = (and (hash-table-p choice) (romacs-agent--value (gethash "name" choice)))
               when (stringp id)
               collect (let* ((efforts (romacs-agent--agy-model-efforts id available))
                              (default-effort (and (member current-effort efforts) current-effort)))
                         (cons id (append (list :label (or label id) :efforts efforts)
                                          (when (equal id current-model) (list :default-model t))
                                          (when default-effort (list :default-effort default-effort)))))))
     ((and (vectorp available) (> (length available) 0))
      (let ((cur (and (hash-table-p models-obj) (romacs-agent--value (gethash "currentModelId" models-obj)))))
        (cl-loop for item across available
                 for id = (and (hash-table-p item) (gethash "modelId" item))
                 when (stringp id)
                 collect (cons id (append (list :label (or (romacs-agent--value (gethash "name" item)) id)
                                                :efforts nil)
                                          (when (equal id cur) (list :default-model t))))))))))

(defun romacs-agent--agy-effective-mode (mode bypass)
  "Effective Romacs permission mode from ACP MODE and BYPASS flag.
`agy acp' reports `default' even under `--dangerously-skip-permissions';
any non-plan mode under bypass is reported as `bypass'."
  (cond ((equal mode "plan") "plan")
        (bypass "bypass")
        (t mode)))

(defun romacs-agent--agy-startup-configs (options current-model current-effort current-mode)
  "The (:config ID VALUE) entries aligning the ACP session with OPTIONS."
  (let ((want-model (plist-get options :model))
        (want-effort (plist-get options :effort))
        (want-mode (cond ((plist-get options :plan) "plan")
                         ((let ((m (plist-get options :mode)))
                            (and (stringp m) (not (equal m "bypass")) m)))))
        (configs nil))
    (when (and want-model (not (equal want-model current-model)))
      (push (list :config "model" want-model) configs))
    (when (and want-effort (not (equal want-effort current-effort)))
      (push (list :config "thought_level" want-effort) configs))
    (when (and want-mode (not (equal want-mode current-mode)))
      (push (list :config "mode" want-mode) configs))
    (nreverse configs)))

;;; Requests sent by Romacs

(defun romacs-agent--agy-decode-input-config (id params state)
  "Track `session/set_config_option' ID from PARAMS against STATE."
  (let* ((config-id (and (hash-table-p params) (gethash "configId" params)))
         (value (and (hash-table-p params) (gethash "value" params)))
         (owed (plist-get state :owed))
         (match (cl-find-if (lambda (item)
                              (and (eq (car item) :config)
                                   (equal (nth 1 item) config-id)
                                   (equal (nth 2 item) value)))
                            owed))
         (updates (append (when match (list :owed (remove match owed) :config-inflight id))
                          (when (equal config-id "mode") (list :mode-inflight id :mode-asked value)))))
    (when updates
      (list (list :type 'handshake :state updates)))))

(defun romacs-agent--agy-prompt-patch (id state context old-id mid-reply steer-event)
  "Build handshake state patch for `session/prompt' ID under STATE and CONTEXT."
  (let* ((subagents (plist-get state :subagents))
         (superseded (plist-get state :superseded-prompts))
         (next-superseded (if (and old-id (not (equal old-id id)))
                              (seq-take (cons old-id (remove old-id superseded)) 16)
                            superseded))
         (seen (plist-get state :seen-subagents))
         (next-seen (if (or subagents old-id) seen
                      (romacs-agent--agy-keep-seen seen (plist-get context :existing-subagent-ids)))))
    (append (list :prompt id :waiting-bg nil)
            (unless mid-reply (list :msg-open nil :open-tools nil :bg-candidates nil))
            (when mid-reply
              (list :deferred-steers (append (plist-get state :deferred-steers) (list steer-event))))
            (when (and (null old-id) (integerp (plist-get context :step-idx)))
              (list :step-idx (plist-get context :step-idx)))
            (when-let* ((baselines (plist-get state :step-baselines))
                        ((assoc id baselines)))
              (list :step-baselines (cl-remove id baselines :key #'car :test #'equal)))
            (unless (equal next-superseded superseded) (list :superseded-prompts next-superseded))
            (unless (equal next-seen seen) (list :seen-subagents next-seen))
            (when (and (plist-get context :snapshot-seen) (null subagents) (null old-id)
                       (not (plist-get state :seen-seeded)))
              (list :seen-seeded t))
            (when subagents
              (list :subagents (mapcar (lambda (e) (list (car e) (nth 1 e) (nth 2 e) id)) subagents))))))

(defun romacs-agent--agy-decode-input-prompt (object id params state context)
  "Decode `session/prompt' OBJECT with ID and PARAMS under STATE and CONTEXT."
  (let* ((text (romacs-agent--text-of (and (hash-table-p params) (gethash "prompt" params))))
         (images (append (or (gethash "images" object) nil) nil))
         (old-id (plist-get state :prompt))
         (mid-reply (and old-id (plist-get state :msg-open)))
         (steer-event (when mid-reply
                        (append (list :type 'input :text text :images images)
                                (romacs-agent--record-input-context object t))))
         (patch (romacs-agent--agy-prompt-patch id state context old-id mid-reply steer-event)))
    (if mid-reply
        (list (list :type 'handshake :state patch))
      (list (list :type 'record-state :state (list :reply nil))
            (list :type 'handshake :state patch)
            (list :type 'input :text text :images images)))))

(defun romacs-agent--agy-decode-input (object context)
  "Decode JSON-RPC OBJECT written to `agy acp' using CONTEXT."
  (let ((method (gethash "method" object))
        (id (gethash "id" object))
        (params (gethash "params" object))
        (state (plist-get context :state)))
    (cond
     ((equal method "session/prompt")
      (romacs-agent--agy-decode-input-prompt object id params state context))
     ((member method '("initialize" "session/new" "session/resume"))
      (list (list :type 'handshake :state (list :sent (if (string-prefix-p "session/" method) "session" method)))))
     ((equal method "session/set_config_option")
      (romacs-agent--agy-decode-input-config id params state))
     ((null method)
      (romacs-agent--agy-decode-input-reply object id state (plist-get context :request))))))

;;; Responses from Antigravity

(defun romacs-agent--agy-auth-error-p (object)
  "Whether OBJECT reports an authentication failure."
  (let ((code (romacs-agent-driver-rpc-error-code object))
        (msg (romacs-agent-driver-rpc-error object)))
    (or (eql code -32000)
        (and (stringp msg) (string-match-p "authentication required\\|not authenticated\\|sign in" (downcase msg))))))

(defun romacs-agent--agy-close-message (state reply)
  "Events closing an open streamed assistant message in STATE, or nil."
  (when-let* ((msg (plist-get state :msg-open)))
    (append (unless (and (stringp reply) (string-suffix-p "\n" reply))
              (list (list :type 'delta :text "\n" :message msg)))
            (list (list :type 'message-end :message msg)
                  (list :type 'handshake :state (list :msg-open nil))))))

(defun romacs-agent--agy-session-subagent-patch (context state)
  "Build `:seen-subagents', `:seen-seeded', and `:retired-subagents' patch."
  (let* ((active (plist-get state :subagents))
         (seen (plist-get state :seen-subagents))
         (next-seen (if active seen
                      (romacs-agent--agy-keep-seen seen (plist-get context :existing-subagent-ids))))
         (retired (plist-get state :retired-subagents))
         (next-retired (if (or active (plist-get context :interrupted))
                           retired
                         (romacs-agent--agy-merge-retired
                          retired active (plist-get context :resumable-subagents)))))
    (append (unless (equal next-seen seen) (list :seen-subagents next-seen))
            (when (and (plist-get context :snapshot-seen) (null active)
                       (not (plist-get state :seen-seeded)))
              (list :seen-seeded t))
            (unless (equal next-retired retired) (list :retired-subagents next-retired)))))

(defun romacs-agent--agy-answer-session (context state result)
  "Decode ACP `session/new' or `session/resume' RESULT."
  (let* ((sid (or (and (hash-table-p result) (romacs-agent--value (gethash "sessionId" result)))
                  (plist-get context :harness-session)))
         (config-options (and (hash-table-p result) (romacs-agent--value (gethash "configOptions" result))))
         (model-opt (romacs-agent--agy-config-option config-options "model"))
         (thought-opt (romacs-agent--agy-config-option config-options "thought_level"))
         (mode-opt (romacs-agent--agy-config-option config-options "mode"))
         (modes-obj (and (hash-table-p result) (romacs-agent--value (gethash "modes" result))))
         (current-model (or (and (hash-table-p model-opt) (romacs-agent--value (gethash "currentValue" model-opt)))
                            (plist-get (plist-get context :options) :model)))
         (current-effort (and (hash-table-p thought-opt) (romacs-agent--value (gethash "currentValue" thought-opt))))
         (raw-mode (or (and (hash-table-p mode-opt) (romacs-agent--value (gethash "currentValue" mode-opt)))
                       (and (hash-table-p modes-obj) (romacs-agent--value (gethash "currentModeId" modes-obj)))))
         (bypass (plist-get context :bypass))
         (effective-mode (romacs-agent--agy-effective-mode raw-mode bypass))
         (models (and (hash-table-p result) (romacs-agent--agy-models result)))
         (plan (romacs-agent--agy-tier-plan result))
         (needed (romacs-agent--agy-startup-configs (plist-get context :options)
                                                    current-model current-effort raw-mode)))
    (append
     (when models (list (list :type 'model-inventory :models models)))
     (list (list :type 'handshake
                 :state (append (list :session sid :bypass bypass)
                                (when plan (list :plan plan))
                                (romacs-agent--agy-session-subagent-patch context state)
                                (when needed (list :owed (append (plist-get state :owed) needed)))))
           (append (list :type 'session :harness-session sid :model current-model)
                   (when effective-mode (list :permission-mode effective-mode))))
     (when (plist-get context :interrupted)
       (append (romacs-agent--agy-end-subagents state 'stopped)
               (list (list :type 'handshake
                           :state '(:prompt nil :waiting-bg nil :open-tools nil :bg-candidates nil :bg-tools nil
                                    :pending-tools nil :step-idx nil :step-baselines nil :deferred-steers nil))
                     (list :type 'done :error t :interrupted t :reason "Cut short when Antigravity stopped")))))))

(defun romacs-agent--agy-answer-config (state id result err)
  "Decode ACP `session/set_config_option' RESULT or ERR for ID."
  (let* ((was-startup (equal id (plist-get state :config-inflight)))
         (was-mode (equal id (plist-get state :mode-inflight)))
         (asked-mode (and was-mode (plist-get state :mode-asked)))
         (config-options (and (hash-table-p result) (romacs-agent--value (gethash "configOptions" result))))
         (model-opt (romacs-agent--agy-config-option config-options "model"))
         (mode-opt (romacs-agent--agy-config-option config-options "mode"))
         (new-model (and (hash-table-p model-opt) (romacs-agent--value (gethash "currentValue" model-opt))))
         (raw-mode (and (hash-table-p mode-opt) (romacs-agent--value (gethash "currentValue" mode-opt))))
         (mode (and raw-mode (romacs-agent--agy-effective-mode raw-mode (plist-get state :bypass))))
         (state-clear (append (when was-startup '(:config-inflight nil))
                              (when was-mode '(:mode-inflight nil :mode-asked nil)))))
    (append
     (when state-clear (list (list :type 'handshake :state state-clear)))
     (when (and was-startup (null err) new-model (plist-get state :session))
       (list (list :type 'session :harness-session (plist-get state :session) :model new-model)))
     (when err
       (list (list :type 'status :text (format "Antigravity config option failed: %s" err))))
     (when (and err was-mode)
       (list (if (equal asked-mode "plan")
                 (list :type 'plan-refused)
               (list :type 'mode-refused :mode asked-mode))))
     (when mode (list (list :type 'mode :permission-mode mode)))
     (list (list :type 'selection-ack :request-id id :ok (null err))))))

(defun romacs-agent--agy-prompt-outcome (context state stop err object)
  "Resolve prompt completion outcome as (:limit :is-error :reason)."
  (let* ((cancelled (equal stop "cancelled"))
         (step (and (not err) (not cancelled)
                    (romacs-agent--agy-parse-error-step (plist-get context :error-step))))
         (limit (or (and err (romacs-agent--agy-limit-error err object))
                    (and (not cancelled) (plist-get state :limit-notice))
                    (plist-get step :limit)
                    (and (equal stop "refusal")
                         (list :text "You have reached your Antigravity quota for this period."))))
         (step-err (and (not limit) (plist-get step :error)))
         (is-error (or (not (null err)) (not (null limit)) (not (null step-err))
                       (member stop '("error" "refusal" "refused"))))
         (reason (or err (and cancelled "Interrupted") (plist-get limit :text)
                     step-err (and is-error stop))))
    (list :limit limit :is-error is-error :reason reason)))

(defun romacs-agent--agy-answer-prompt (context state result err object &optional id)
  "Decode ACP `session/prompt' RESULT or ERR for request ID."
  (let ((active (plist-get state :prompt))
        (superseded (plist-get state :superseded-prompts)))
    (cond
     ((and id (member id superseded))
      (list (list :type 'handshake :state (list :superseded-prompts (remove id superseded)))))
     ((and active id (not (equal id active))) nil)
     (t
      (let* ((stop (and (hash-table-p result) (romacs-agent--value (gethash "stopReason" result))))
             (cancelled (equal stop "cancelled"))
             (reply (plist-get context :reply))
             (outcome (romacs-agent--agy-prompt-outcome context state stop err object))
             (limit (plist-get outcome :limit))
             (is-error (plist-get outcome :is-error))
             (rate-limit (and limit (romacs-agent--agy-rate-limit-event limit (plist-get state :plan))))
             (subagent-end (if (or is-error cancelled) 'stopped 'completed)))
        (append
         (romacs-agent--agy-close-message state reply)
         (plist-get state :deferred-steers)
         (romacs-agent--agy-end-subagents state subagent-end id (plist-get context :existing-subagent-ids))
         (list (list :type 'handshake
                     :state (list :prompt nil :limit-notice nil :waiting-bg nil
                                  :open-tools nil :bg-candidates nil :bg-tools nil
                                  :pending-tools nil :brain-stamp nil :step-idx nil :deferred-steers nil)))
         (when rate-limit (list rate-limit))
         (list (list :type 'done :text reply :error (or is-error cancelled)
                     :interrupted cancelled :reason (plist-get outcome :reason) :limit (and limit t)
                     :failure (and (romacs-agent--agy-auth-error-p object) 'authentication)
                     :context-window (plist-get state :window)))))))))

(defun romacs-agent--agy-answer (context id object)
  "Decode JSON-RPC response OBJECT for request ID using CONTEXT."
  (let* ((state (plist-get context :state))
         (result (romacs-agent--value (gethash "result" object)))
         (err (romacs-agent-driver-rpc-error object))
         (method (romacs-agent-driver-rpc-method id)))
    (pcase method
      ;; A start request refused is a launch that failed, at once: not
      ;; signed in, ACP's auth_required (-32000) answers `session/new'.
      ((guard (and err (member method '("initialize" "session/new" "session/resume"))))
       (let ((auth (romacs-agent--agy-auth-error-p object)))
         (list (list :type 'unstarted
                     :text (if auth
                               (format "Antigravity is not signed in (auth_required: %s): sign in, then stop and resume it" err)
                             (format "Antigravity could not start: %s" err))
                     :failure (and auth 'authentication)))))
      ("initialize" (list (list :type 'handshake :state (list :initialized t))))
      ((or "session/new" "session/resume") (romacs-agent--agy-answer-session context state result))
      ("session/set_config_option" (romacs-agent--agy-answer-config state id result err))
      ("session/prompt" (romacs-agent--agy-answer-prompt context state result err object id))
      (_ (and err (list (list :type 'error :text err)))))))

;;; Session updates

(defun romacs-agent--agy-plan-status (entries marks)
  "Format ACP plan ENTRIES vector using MARKS alist."
  (concat "Plan: "
          (mapconcat (lambda (entry)
                       (let ((status (and (hash-table-p entry) (gethash "status" entry)))
                             (content (and (hash-table-p entry) (or (gethash "content" entry) ""))))
                         (concat (or (alist-get status marks nil nil #'equal) (alist-get 'default marks))
                                 " " content)))
                     entries "  ")))

(defun romacs-agent--agy-tool-events (context update)
  "Decode ACP `tool_call' or `tool_call_update' UPDATE with CONTEXT."
  (let* ((id (gethash "toolCallId" update))
         (state (plist-get context :state))
         (saved (and (stringp id) (assoc id (plist-get state :pending-tools))))
         (raw-field (or (romacs-agent--value (gethash "name" update))
                        (romacs-agent--value (gethash "title" update))))
         (raw-name (if raw-field (romacs-agent--agy-tool-name raw-field) (or (cadr saved) "tool")))
         (status (romacs-agent--value (gethash "status" update)))
         (shown (plist-get context :shown))
         (ended (member status '("completed" "failed" "cancelled" "error")))
         (failed (romacs-agent--agy-tool-failed-p status update))
         (has-input (romacs-agent--agy-tool-has-input-p update)))
    (when (stringp id)
      (pcase-let* ((`(,name ,parsed-input)
                    (romacs-agent--agy-tool update (plist-get state :subagents)
                                            (plist-get state :retired-subagents) raw-name))
                   (input (if (and (not has-input) saved) (cddr saved) parsed-input))
                   (patch (romacs-agent--agy-tool-patch state id raw-name input shown ended))
                   (plan-entries (and (equal raw-name "update_steps") (not failed)
                                      (or (not shown) has-input)
                                      (romacs-agent--agy-update-steps-entries input))))
        (append
         (when patch (list (list :type 'handshake :state patch)))
         (unless shown (romacs-agent--agy-close-message state (plist-get context :reply)))
         (unless shown
           (let ((sub (and (equal raw-name "invoke_subagent") (romacs-agent--agy-subagent-tool name input))))
             (list (append (list :type 'tool :state 'started :id id :name name :input input)
                           (when sub (list :subagent sub))))))
         (when (and plan-entries (plist-get context :marks))
           (list (list :type 'status :text (romacs-agent--agy-plan-status plan-entries (plist-get context :marks)))))
         (romacs-agent--agy-subagent-start raw-name id input update shown failed state)
         (when ended
           (list (append (list :type 'tool :state (if failed 'failed 'completed) :id id
                               :output (romacs-agent--agy-output update))
                         (when (or has-input (not shown)) (list :input input)))))
         (when (and ended (member id (plist-get state :bg-tools)))
           (list (list :type 'task-end :id id :state (if failed 'failed 'completed))))
         (romacs-agent--agy-subagent-ended raw-name id input update shown ended failed state))))))

(defun romacs-agent--agy-message-chunk (context state update)
  "Decode an `agent_message_chunk' UPDATE.  The turn's reply is its last
message with words, as Codex's: `:reply-msg', else an open message (live load)."
  (let ((text (romacs-agent--agy-content-text (gethash "content" update))))
    (unless (string-empty-p text)
      (let* ((open (plist-get state :msg-open))
             (part (if open (or (plist-get state :msg-part) 0) (1+ (or (plist-get state :msg-part) 0))))
             (msg-id (or open (format "%s:%d" (or (plist-get state :prompt) "m") part)))
             (own (if (plist-get state :reply-msg) (equal msg-id (plist-get state :reply-msg)) open))
             (words (not (string-blank-p text)))
             (reply (cond (own (concat (plist-get context :reply) text)) (words text) (t (plist-get context :reply))))
             (notice (romacs-agent--agy-quota-notice text))
             (patch (append (unless open (list :msg-open msg-id :msg-part part))
                            (when (and words (not (equal msg-id (plist-get state :reply-msg)))) (list :reply-msg msg-id))
                            (romacs-agent--agy-promote-bg-tools state)
                            (when (plist-get state :waiting-bg) '(:waiting-bg nil))
                            (cond (notice (list :limit-notice notice))
                                  ((and (plist-get state :limit-notice) words) (list :limit-notice nil))))))
        (append (when patch (list (list :type 'handshake :state patch)))
                (romacs-agent--agy-bg-started state)
                (list (list :type 'record-state :state (list :reply reply :streamed msg-id))
                      (list :type 'delta :text text :message msg-id)))))))

(defun romacs-agent--agy-usage-update (context state update)
  "Decode a `usage_update' UPDATE with CONTEXT under driver STATE."
  (let* ((used (romacs-agent--value (gethash "used" update)))
         (size (romacs-agent--value (gethash "size" update)))
         (promo (romacs-agent--agy-promote-bg-tools state))
         (open (plist-get state :msg-open))
         (no-tools (null (if promo (plist-get promo :open-tools) (plist-get state :open-tools))))
         (has-bg (or (plist-get state :subagents) (if promo (plist-get promo :bg-tools) (plist-get state :bg-tools))))
         (steers (plist-get state :deferred-steers))
         (waiting (and open no-tools (null steers) has-bg (not (plist-get state :waiting-bg))))
         (detached (and open no-tools (null (plist-get state :prompt))))
         (patch (append promo
                        (when (and (numberp size) (not (eql size (plist-get state :window)))) (list :window size))
                        (when waiting (list :waiting-bg t))
                        (when steers (list :deferred-steers nil)))))
    (append (when (or waiting detached steers) (romacs-agent--agy-close-message state (plist-get context :reply)))
            (when (numberp used) (list (list :type 'usage :context-used used)))
            (when patch (list (list :type 'handshake :state patch)))
            (romacs-agent--agy-bg-started state)
            (when steers (cons (list :type 'record-state :state (list :reply nil)) steers)))))

(defun romacs-agent--agy-config-update (state update)
  "Decode a `config_option_update' UPDATE under driver STATE."
  (let* ((models (romacs-agent--agy-models update))
         (mode-opt (romacs-agent--agy-config-option (romacs-agent--value (gethash "configOptions" update)) "mode"))
         (raw-mode (and (hash-table-p mode-opt) (romacs-agent--value (gethash "currentValue" mode-opt))))
         (mode (and raw-mode (romacs-agent--agy-effective-mode raw-mode (plist-get state :bypass)))))
    (append (when models (list (list :type 'model-inventory :models models)))
            (when mode (list (list :type 'mode :permission-mode mode))))))

(defun romacs-agent--agy-session-update (context update)
  "Decode ACP `session/update' payload UPDATE with CONTEXT."
  (let* ((kind (gethash "sessionUpdate" update))
         (settled-res (romacs-agent--agy-settle-subagents
                       (plist-get context :state) (plist-get context :brain-scan)))
         (settled-events (car settled-res))
         (state (cdr settled-res))
         (ctx (if settled-events (plist-put (copy-sequence context) :state state) context))
         (body
          (pcase kind
            ("agent_message_chunk" (romacs-agent--agy-message-chunk ctx state update))
            ("agent_thought_chunk"
             (let ((text (romacs-agent--agy-content-text (gethash "content" update))))
               (unless (string-empty-p text)
                 (let ((patch (append (romacs-agent--agy-promote-bg-tools state)
                                      (when (plist-get state :waiting-bg) '(:waiting-bg nil)))))
                   (append (when patch (list (list :type 'handshake :state patch))) (romacs-agent--agy-bg-started state)
                           (list (list :type 'thinking :text text)))))))
            ((or "tool_call" "tool_call_update") (romacs-agent--agy-tool-events ctx update))
            ("usage_update" (romacs-agent--agy-usage-update ctx state update))
            ("current_mode_update"
             (when-let* ((mode (romacs-agent--value (gethash "currentModeId" update))))
               (list (list :type 'mode :permission-mode (romacs-agent--agy-effective-mode mode (plist-get state :bypass))))))
            ("config_option_update" (romacs-agent--agy-config-update state update))
            ("plan"
             (when-let* ((entries (romacs-agent--value (gethash "entries" update))) ((vectorp entries)))
               (list (list :type 'status :text (romacs-agent--agy-plan-status entries (plist-get ctx :marks))))))
            ("session_info_update"
             (when-let* ((title (romacs-agent--agy-non-blank (romacs-agent--value (gethash "title" update)))))
               (list (list :type 'title :title title))))
            ((or "available_commands_update" "user_message_chunk") nil)
            (_ (list (list :type 'unknown :raw update :method kind))))))
    (append settled-events body)))

;;; Record dispatch

(defun romacs-agent--agy-decode-output (line context)
  "Decode JSON-RPC output LINE from `agy acp' with CONTEXT."
  (let ((method (gethash "method" line))
        (id (gethash "id" line))
        (params (gethash "params" line))
        (state (plist-get context :state)))
    (cond
     ((and method id) (romacs-agent--agy-asked state id method params))
     ((equal method "session/update")
      (when-let* ((update (and (hash-table-p params) (gethash "update" params)))
                  ((hash-table-p update)))
        (romacs-agent--agy-session-update context update)))
     (method (list (list :type 'unknown :raw params :method method)))
     (t (romacs-agent--agy-answer context id line)))))

(defun romacs-agent--agy-decode (direction line context)
  "Decode Antigravity LINE in DIRECTION using CONTEXT."
  (if (eq direction 'in)
      (romacs-agent--agy-decode-input line context)
    (romacs-agent--agy-decode-output line context)))

(provide 'romacs-agent-agy-decode)
;;; romacs-agent-agy-decode.el ends here
