;;; romacs-agent-agy-approvals.el --- Antigravity permission requests and questions  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'romacs-agent-agy-tools)
(require 'romacs-agent-core)
(require 'romacs-agent-driver)

;;; Permission options and questions

(defun romacs-agent--agy-option-id (options allow always)
  "Pick the ACP permission optionId from OPTIONS for ALLOW and ALWAYS."
  (let ((opts (if (vectorp options) (append options nil) nil)))
    (cl-flet ((find-kind (kinds)
                (cl-some (lambda (kind)
                           (cl-loop for opt in opts
                                    when (and (hash-table-p opt) (equal (gethash "kind" opt) kind))
                                    return (gethash "optionId" opt)))
                         kinds)))
      (or (cond ((not allow) (find-kind '("reject_once" "reject_always")))
                (always (find-kind '("allow_always" "allow_once")))
                (t (find-kind '("allow_once" "allow_always"))))
          (and (car opts) (hash-table-p (car opts)) (gethash "optionId" (car opts)))
          (if allow "allow" "deny")))))

(defun romacs-agent--agy-interaction-p (params)
  "Whether `session/request_permission' PARAMS is an interactive question."
  (let* ((tc (and (hash-table-p params) (gethash "toolCall" params)))
         (tid (and (hash-table-p tc) (romacs-agent--value (gethash "toolCallId" tc))))
         (opts (and (hash-table-p params) (gethash "options" params))))
    (and (stringp tid) (string-prefix-p "interaction_" tid)
         (vectorp opts) (> (length opts) 0))))

(defun romacs-agent--agy-interaction-questions (params)
  "Build Romacs `:questions' list from an `interaction_*' permission PARAMS."
  (let* ((tc (gethash "toolCall" params))
         (q (or (and (hash-table-p tc) (romacs-agent--agy-non-blank (romacs-agent--value (gethash "title" tc))))
                "Choose an option."))
         (labels (cl-loop for opt across (gethash "options" params)
                          when (hash-table-p opt)
                          collect (or (romacs-agent--agy-non-blank (romacs-agent--value (gethash "name" opt)))
                                      (romacs-agent--agy-non-blank (romacs-agent--value (gethash "optionId" opt)))
                                      ""))))
    (list (list q :header "Question" :options labels :multi nil :no-other t))))

(defun romacs-agent--agy-interaction-option-id (params answers)
  "Resolve chosen optionId for `interaction_*' PARAMS from ANSWERS alist."
  (let* ((tc (gethash "toolCall" params))
         (q (or (and (hash-table-p tc) (romacs-agent--agy-non-blank (romacs-agent--value (gethash "title" tc))))
                "Choose an option."))
         (ans (string-trim (or (cdr (assoc q answers)) (cdar answers) "")))
         (opts (append (gethash "options" params) nil)))
    (or (cl-loop for o in opts
                 when (and (hash-table-p o) (equal (gethash "optionId" o) ans))
                 return (gethash "optionId" o))
        (cl-loop for o in opts
                 when (and (hash-table-p o)
                           (equal (romacs-agent--agy-non-blank (romacs-agent--value (gethash "name" o))) ans))
                 return (gethash "optionId" o)))))

;;; Elicitation forms

(defun romacs-agent--agy-other-field-p (field)
  "Whether JSON schema FIELD is an Antigravity `Other' companion text field."
  (and (hash-table-p field)
       (equal (romacs-agent--value (gethash "type" field)) "string")
       (equal (romacs-agent--value (gethash "title" field)) "Other")))

(defun romacs-agent--agy-schema-choices (schema)
  "Return ((LABEL . VALUE) ...) for JSON SCHEMA's `oneOf'/`anyOf'/`enum'."
  (let ((alts (or (romacs-agent--value (gethash "oneOf" schema))
                  (romacs-agent--value (gethash "anyOf" schema))))
        (enums (romacs-agent--value (gethash "enum" schema))))
    (cond
     ((vectorp alts)
      (cl-loop for item across alts
               when (hash-table-p item)
               for val = (romacs-agent--value (gethash "const" item))
               for title = (or (romacs-agent--agy-non-blank (romacs-agent--value (gethash "title" item)))
                               (and (stringp val) val))
               when (and title val) collect (cons title val)))
     ((vectorp enums)
      (cl-loop for val across enums
               when (stringp val) collect (cons val val))))))

(defun romacs-agent--agy-elicitation-field (key idx field folded)
  "Build one elicitation field plist for KEY at 1-based IDX from FIELD and FOLDED."
  (let* ((is-array (equal (romacs-agent--value (gethash "type" field)) "array"))
         (items (and is-array (romacs-agent--value (gethash "items" field))))
         (choices (romacs-agent--agy-schema-choices (if (hash-table-p items) items field)))
         (desc (romacs-agent--agy-non-blank (romacs-agent--value (gethash "description" field))))
         (title (romacs-agent--agy-non-blank (romacs-agent--value (gethash "title" field))))
         (other-key (let ((ok (concat key "_other"))) (and (member ok folded) ok))))
    (list :id key :question (or desc title key)
          :header (if desc (or title (format "Question %d" idx)) (format "Question %d" idx))
          :options (mapcar #'car choices) :values choices :multi is-array :other-key other-key)))

(defun romacs-agent--agy-elicitation-fields (params)
  "Parse `elicitation/create' form PARAMS into ordered field plists, or nil."
  (let* ((mode (and (hash-table-p params) (romacs-agent--value (gethash "mode" params))))
         (schema (and (equal mode "form") (romacs-agent--value (gethash "requestedSchema" params))))
         (props (and (hash-table-p schema) (romacs-agent--value (gethash "properties" schema)))))
    (when (hash-table-p props)
      (let* ((keys (hash-table-keys props))
             (folded (cl-loop for k in keys for other = (concat k "_other")
                              when (romacs-agent--agy-other-field-p (gethash other props)) collect other))
             (visible (cl-remove-if (lambda (k) (member k folded)) keys))
             (ordered (if (and visible (cl-every (lambda (k) (string-match-p "\\`q[0-9]+\\'" k)) visible))
                          (sort (copy-sequence visible)
                                (lambda (a b) (< (string-to-number (substring a 1))
                                                 (string-to-number (substring b 1)))))
                        visible)))
        (cl-loop for key in ordered for idx from 1 for field = (gethash key props)
                 when (hash-table-p field)
                 collect (romacs-agent--agy-elicitation-field key idx field folded))))))

(defun romacs-agent--agy-elicitation-questions (params)
  "Build Romacs `:questions' list from `elicitation/create' PARAMS, or nil."
  (when-let* ((fields (romacs-agent--agy-elicitation-fields params)))
    (mapcar (lambda (f)
              (list (plist-get f :question)
                    :header (plist-get f :header)
                    :options (plist-get f :options)
                    :multi (plist-get f :multi)))
            fields)))

(defun romacs-agent--agy-split-multi-answer (answer values)
  "Split comma-joined ANSWER against VALUES into (SELECTED . EXTRA).
VALUES is an alist of (LABEL . WIRE-VALUE)."
  (let ((parts (cl-remove-if #'string-empty-p (mapcar #'string-trim (split-string answer ","))))
        (selected nil) (extra nil))
    (dolist (p parts)
      (if-let* ((hit (or (assoc p values) (rassoc p values))))
          (push (cdr hit) selected)
        (push p extra)))
    (cons (nreverse selected) (nreverse extra))))

(defun romacs-agent--agy-elicitation-content (params answers)
  "Encode ANSWERS alist into an `elicitation/create' response content table."
  (let ((content (romacs-mcp--object)))
    (dolist (f (romacs-agent--agy-elicitation-fields params) content)
      (let* ((raw (string-trim (or (cdr (assoc (plist-get f :question) answers)) "")))
             (id (plist-get f :id))
             (other-key (plist-get f :other-key))
             (values (plist-get f :values)))
        (unless (string-empty-p raw)
          (if (plist-get f :multi)
              (pcase-let ((`(,sel . ,extra) (romacs-agent--agy-split-multi-answer raw values)))
                (when sel (puthash id (vconcat sel) content))
                (when extra
                  (if other-key (puthash other-key (string-join extra "\n") content)
                    (puthash id (vconcat sel extra) content))))
            (if-let* ((hit (or (assoc raw values) (rassoc raw values))))
                (puthash id (cdr hit) content)
              (puthash (or other-key id) raw content))))))))

(defun romacs-agent--agy-elicitation-given-answers (params result)
  "Extract question-to-answer hash table from `elicitation/create' RESULT, or nil."
  (let ((content (and (hash-table-p result) (gethash "content" result)))
        (table (romacs-mcp--object)))
    (when (hash-table-p content)
      (dolist (f (romacs-agent--agy-elicitation-fields params))
        (let* ((val (romacs-agent--value (gethash (plist-get f :id) content)))
               (other (and (plist-get f :other-key)
                           (romacs-agent--agy-non-blank (romacs-agent--value (gethash (plist-get f :other-key) content)))))
               (values (plist-get f :values))
               (labels (append (cond ((vectorp val)
                                      (cl-loop for v across val
                                               collect (or (car (rassoc v values)) (format "%s" v))))
                                     ((stringp val) (list (or (car (rassoc val values)) val))))
                               (when other (list other)))))
          (when labels (puthash (plist-get f :question) (string-join labels ", ") table))))
      (and (> (hash-table-count table) 0) table))))

;;; Requests and replies

(defun romacs-agent--agy-request-event (id request)
  "Describe ACP server REQUEST under handle ID, or nil if unsupported."
  (pcase-let ((`(,_ ,method ,params) request))
    (cond
     ((equal method "elicitation/create")
      (when-let* ((questions (romacs-agent--agy-elicitation-questions params)))
        (list :type 'approval :request-id id :tool "Question" :input params
              :questions questions :user t
              :description (romacs-agent--value (gethash "message" params)))))
     ((and (equal method "session/request_permission") (romacs-agent--agy-interaction-p params))
      (let* ((tc (gethash "toolCall" params))
             (questions (romacs-agent--agy-interaction-questions params)))
        (list :type 'approval :request-id id :tool "Question" :input tc
              :questions questions :user t :description (caar questions))))
     ((equal method "session/request_permission")
      (let* ((tool-call (and (hash-table-p params) (gethash "toolCall" params)))
             (desc (and (hash-table-p tool-call) (romacs-agent--value (gethash "title" tool-call)))))
        (pcase-let ((`(,tool ,input) (if (hash-table-p tool-call) (romacs-agent--agy-tool tool-call) (list "Tool" nil))))
          (list :type 'approval :request-id id :tool tool :input input :description desc)))))))

(defun romacs-agent--agy-asked (state id method params)
  "Decode ACP server request ID, METHOD with PARAMS under driver STATE."
  (let* ((wire (list id method params))
         (handle (romacs-agent-driver-approval-id (plist-get state :run) id))
         (event (romacs-agent--agy-request-event handle wire)))
    (if event
        (list (append event (list :approval-wire wire)))
      (list (list :type 'handshake
                  :state (list :owed (append (plist-get state :owed) (list (list :reply id method)))))))))

(defun romacs-agent--agy-respond (session request-id allow _message)
  "JSON-RPC response answering ACP permission or elicitation REQUEST-ID."
  (pcase-let* ((`(,wire ,method ,params) (gethash request-id (romacs-agent-approvals session)))
               (answers (and (consp allow) (plist-get allow :answers)))
               (always (and (consp allow) (plist-get allow :always))))
    (cond
     ((equal method "elicitation/create")
      (let ((content (and allow (romacs-agent--agy-elicitation-content params answers))))
        (romacs-mcp--object
         "jsonrpc" "2.0" "id" wire
         "result" (if (and content (> (hash-table-count content) 0))
                      (romacs-mcp--object "action" "accept" "content" content)
                    (romacs-mcp--object "action" "cancel")))))
     ((and (equal method "session/request_permission") (romacs-agent--agy-interaction-p params))
      (let ((opt (and allow (romacs-agent--agy-interaction-option-id params answers))))
        (romacs-mcp--object
         "jsonrpc" "2.0" "id" wire
         "result" (romacs-mcp--object
                   "outcome" (if opt (romacs-mcp--object "outcome" "selected" "optionId" opt)
                               (romacs-mcp--object "outcome" "cancelled"))))))
     (t
      (let ((option-id (romacs-agent--agy-option-id (and (hash-table-p params) (gethash "options" params))
                                                    allow always)))
        (romacs-mcp--object
         "jsonrpc" "2.0" "id" wire
         "result" (romacs-mcp--object "outcome" (romacs-mcp--object "outcome" "selected" "optionId" option-id))))))))

(defun romacs-agent--agy-decode-input-reply (object id state request)
  "Decode JSON-RPC reply OBJECT for ID written to `agy acp'."
  (if (not request)
      (romacs-agent-driver-paid (plist-get state :owed)
                                (lambda (item) (and (eq (car item) :reply) (equal (cadr item) id))))
    (let* ((approval (romacs-agent-driver-approval-id (plist-get state :run) id))
           (method (nth 1 request))
           (params (nth 2 request))
           (result (gethash "result" object)))
      (if (equal method "elicitation/create")
          (let ((accepted (and (hash-table-p result) (equal (gethash "action" result) "accept")))
                (answers (and (hash-table-p result) (romacs-agent--agy-elicitation-given-answers params result))))
            (list (append (list :type 'answered :request-id approval :behavior (if accepted "allow" "deny"))
                          (when answers (list :answers answers)))))
        (let* ((outcome (and (hash-table-p result) (gethash "outcome" result)))
               (opt-id (and (hash-table-p outcome) (gethash "optionId" outcome)))
               (asked-opts (and (hash-table-p params) (gethash "options" params)))
               (chosen (and (vectorp asked-opts)
                            (cl-loop for o across asked-opts
                                     when (and (hash-table-p o) (equal (gethash "optionId" o) opt-id))
                                     return (gethash "kind" o))))
               (allowed (if (romacs-agent--agy-interaction-p params)
                            (and (stringp opt-id) (not (string-empty-p opt-id)))
                          (or (member chosen '("allow_once" "allow_always"))
                              (and (null chosen) (stringp opt-id) (string-prefix-p "allow" opt-id))))))
          (list (list :type 'answered :request-id approval :behavior (if allowed "allow" "deny"))))))))

(provide 'romacs-agent-agy-approvals)
;;; romacs-agent-agy-approvals.el ends here
