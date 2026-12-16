;;; romacs-agent-codex-stage.el --- Prepare a replacement Codex thread -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Keep the source loaded while a fresh thread receives a brief and, if
;; inactive, its goal.  No turn starts until the journal selects a winner.

;;; Code:

(require 'romacs-agent-codex-tools)

(declare-function romacs-agent--codex-thread-params "romacs-agent-codex" (session))

(defun romacs-agent-codex-stage-goal (result thread)
  "Read THREAD's goal from RESULT.  Only an explicit null means absent."
  (let ((goal (gethash "goal" result :missing)))
    (unless (memq goal '(nil :null))
      (unless (and (hash-table-p goal) (equal (gethash "threadId" goal) thread)
                   (stringp (gethash "objective" goal)) (not (string-blank-p (gethash "objective" goal)))
                   (stringp (gethash "status" goal))
                   (cl-every (lambda (key) (natnump (gethash key goal)))
                             '("createdAt" "updatedAt" "tokensUsed" "timeUsedSeconds"))
                   (let ((budget (gethash "tokenBudget" goal)))
                     (or (memq budget '(nil :null)) (natnump budget))))
        (error "Codex returned an invalid goal for %s" thread))
      goal)))

(defun romacs-agent-codex-stage-eligible-p (goal queued)
  "Whether GOAL can move, given QUEUED ordinary work."
  (or (null goal)
      (and (hash-table-p goal)
           (or (equal (gethash "status" goal) "complete")
               (and queued (member (gethash "status" goal) '("paused" "blocked"))
                    (let ((budget (romacs-agent--value (gethash "tokenBudget" goal))))
                      (or (not budget) (> budget (gethash "tokensUsed" goal)))))))))

(defun romacs-agent-codex-stage--same (before after &optional consuming)
  "Check BEFORE against AFTER, allowing accounting to advance if CONSUMING."
  (unless (or (not (or before after))
              (and before after
                   (cl-every (lambda (key) (equal (gethash key before) (gethash key after)))
                             '("threadId" "objective" "status" "tokenBudget" "createdAt"))
                   (cl-every (lambda (key)
                               (if consuming (<= (gethash key before) (gethash key after))
                                 (= (gethash key before) (gethash key after))))
                             '("updatedAt" "tokensUsed" "timeUsedSeconds"))))
    (error "Codex goal changed during renewal")))

(defun romacs-agent-codex-stage--copy (goal id)
  "Return the inactive GOAL's settings on ID, with only unspent tokens."
  (when (and goal (not (equal (gethash "status" goal) "complete")))
    (let ((budget (romacs-agent--value (gethash "tokenBudget" goal))))
      (romacs-mcp--object "threadId" id "origin" "automatic"
                          "objective" (gethash "objective" goal) "status" (gethash "status" goal)
                          "tokenBudget" (if budget (- budget (gethash "tokensUsed" goal)) :null)))))

(defun romacs-agent-codex-stage--check-copy (stage result)
  "Verify STAGE's candidate goal against RESULT."
  (let* ((id (plist-get stage :candidate))
         (want (romacs-agent-codex-stage--copy (plist-get stage :goal) id))
         (got (romacs-agent-codex-stage-goal result id)))
    (unless (or (not (or want got))
                (and want got (zerop (gethash "tokensUsed" got)) (zerop (gethash "timeUsedSeconds" got))
                     (cl-every (lambda (key)
                                 (equal (romacs-agent--value (gethash key want))
                                        (romacs-agent--value (gethash key got))))
                               '("objective" "status" "tokenBudget"))))
      (error "Replacement Codex goal differs from the original"))
    got))

(defun romacs-agent-codex-stage--seed (id brief)
  "Seed ID with BRIEF as user context without beginning a turn."
  (let* ((part (romacs-mcp--object "type" "input_text" "text" brief))
         (item (romacs-mcp--object "type" "message" "role" "user" "content" (vector part))))
    (romacs-mcp--object "threadId" id "items" (vector item))))

(defun romacs-agent-codex-stage--brief-p (record brief)
  "Whether native rollout RECORD is the injected BRIEF."
  (when (equal (gethash "type" record) "response_item")
    (let* ((item (gethash "payload" record))
           (parts (gethash "content" item)))
      (and (equal (gethash "type" item) "message") (equal (gethash "role" item) "user")
           (vectorp parts) (= 1 (length parts))
           (equal (gethash "type" (aref parts 0)) "input_text")
           (equal (gethash "text" (aref parts 0)) brief)))))

(defun romacs-agent-codex-stage-verify (stage result)
  "Verify durable history on STAGE's resume RESULT before advancing.
Codex omits injected items from the turn list.  Read only the bounded
new rollout, never the source conversation."
  (when (eq (plist-get stage :step) 'resume)
    (let* ((thread (gethash "thread" result))
           (file (gethash "path" thread))
           (id (plist-get stage :candidate))
           (limit (* 2 1024 1024)))
      (unless (and (equal id (gethash "id" thread)) (stringp file)
                   (file-name-absolute-p file) (not (file-remote-p file))
                   (string-suffix-p (concat "-" id ".jsonl") file)
                   (file-regular-p file) (<= (file-attribute-size (file-attributes file)) limit)
                   (with-temp-buffer
                     (let ((coding-system-for-read 'utf-8-unix))
                       (insert-file-contents file nil 0 limit))
                     (goto-char (point-min))
                     (= 1 (cl-loop while (not (eobp))
                                   for line = (buffer-substring-no-properties (point) (line-end-position))
                                   count (romacs-agent-codex-stage--brief-p
                                          (json-parse-string line) (plist-get stage :brief))
                                   do (forward-line 1)))))
        (error "Cannot verify the replacement Codex handoff")))))

(defun romacs-agent-codex-stage--request (stage step method params &rest fields)
  "Request METHOD with PARAMS, adding FIELDS to STAGE for the reply STEP."
  (list :method method :params params :stage (append fields (plist-put (copy-sequence stage) :step step))))

(defun romacs-agent-codex-stage--ready (stage result)
  "Recheck the source RESULT before committing STAGE."
  (let* ((source (plist-get stage :source))
         (goal (romacs-agent-codex-stage-goal result source)))
    (romacs-agent-codex-stage--same (plist-get stage :goal) goal)
    (list :ready (plist-get stage :candidate) :goal (plist-get stage :verified)
          :usage (and goal (romacs-mcp--object "threadId" source "tokensUsed" (gethash "tokensUsed" goal)
                                             "timeUsedSeconds" (gethash "timeUsedSeconds" goal))))))

(defun romacs-agent-codex-stage--open (session stage result)
  "Check SESSION's source goal and new identity from STAGE and RESULT."
  (let ((source (plist-get stage :source)))
    (pcase (plist-get stage :step)
      ('source
       (let ((goal (romacs-agent-codex-stage-goal result source)))
         (romacs-agent-codex-stage--same (plist-get stage :initial-goal) goal t)
         (unless (romacs-agent-codex-stage-eligible-p goal t) (error "Codex goal cannot move"))
         (romacs-agent-codex-stage--request stage 'start "thread/start"
                                            (romacs-agent--codex-thread-params session) :goal goal)))
      ('start
       (let ((new (gethash "id" (gethash "thread" result))))
         (unless (and (stringp new) (not (string-blank-p new)) (not (equal new source)))
           (error "Codex did not open a separate thread"))
         (romacs-agent-codex-stage--request
          stage 'seed "thread/inject_items" (romacs-agent-codex-stage--seed new (plist-get stage :brief))
          :candidate new))))))

(defun romacs-agent-codex-stage-next (session stage result)
  "Advance SESSION's replacement STAGE with successful RPC RESULT.
Begin with :source, :brief and :initial-goal and nil RESULT.  Return
:method, :params and the next :stage, or :ready, :goal and :usage."
  (let* ((source (plist-get stage :source))
         (id (plist-get stage :candidate))
         (target (romacs-mcp--object "threadId" id))
         (original (romacs-mcp--object "threadId" source)))
    (when (and (plist-get stage :step) (not (hash-table-p result)))
      (error "Missing Codex staging result"))
    (pcase (plist-get stage :step)
      ('nil (romacs-agent-codex-stage--request stage 'source "thread/goal/get" original))
      ((or 'source 'start) (romacs-agent-codex-stage--open session stage result))
      ('seed
       (if-let* ((params (romacs-agent-codex-stage--copy (plist-get stage :goal) id)))
           (romacs-agent-codex-stage--request stage 'set "thread/goal/set" params)
         (romacs-agent-codex-stage--request stage 'unload "thread/unsubscribe" target)))
      ('set
       (romacs-agent-codex-stage--check-copy stage result)
       (romacs-agent-codex-stage--request stage 'unload "thread/unsubscribe" target))
      ('unload
       (unless (equal (gethash "status" result) "unsubscribed") (error "Codex failed to unload candidate"))
       (let ((params (romacs-agent--codex-thread-params session)))
         (puthash "threadId" id params)
         (puthash "excludeTurns" t params)
         (romacs-agent-codex-stage--request stage 'resume "thread/resume" params)))
      ('resume
       (unless (equal id (gethash "id" (gethash "thread" result))) (error "Wrong Codex thread resumed"))
       (romacs-agent-codex-stage--request stage 'verify "thread/goal/get" target))
      ('verify
       (romacs-agent-codex-stage--request stage 'recheck "thread/goal/get" original
                                          :verified (romacs-agent-codex-stage--check-copy stage result)))
      ('recheck (romacs-agent-codex-stage--ready stage result))
      (_ (error "Unknown Codex staging step")))))

(provide 'romacs-agent-codex-stage)
;;; romacs-agent-codex-stage.el ends here
