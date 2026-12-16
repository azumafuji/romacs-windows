;;; romacs-agent-checkpoint.el --- Fold cooperative renewal evidence -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Recover the right to continue only from a matching request, accepted
;; steer and successful completion in the same native turn.

;;; Code:

(require 'romacs-agent-journal)

(defun romacs-agent-checkpoint--write (intent event)
  "Match checkpoint EVENT to INTENT, including the marker in the steer."
  (let* ((params (plist-get event :params))
         (items (and (hash-table-p params) (gethash "input" params)))
         (item (and (vectorp items) (= 1 (length items)) (aref items 0))))
    (when (and (hash-table-p item)
               (equal (gethash "threadId" params) (plist-get intent :source))
               (equal (gethash "expectedTurnId" params) (plist-get intent :turn))
               (string-suffix-p (plist-get intent :marker) (or (gethash "text" item) "")))
      (cons :id (cons (plist-get event :id) intent)))))

(defun romacs-agent-checkpoint--reply (intent event)
  "Acknowledge INTENT only on the matching steer reply EVENT."
  (cond ((eq (plist-get event :direction) 'in)
         (romacs-agent-checkpoint--write intent event))
        ((not (equal (plist-get intent :id) (plist-get event :id))) intent)
        ((and (not (plist-get event :error)) (hash-table-p (plist-get event :result))
              (equal (gethash "turnId" (plist-get event :result)) (plist-get intent :turn)))
         (cons :ack (cons t intent)))))

(defun romacs-agent-checkpoint--finished (intent event)
  "Return the checkpoint marker if EVENT completed INTENT with work left."
  (let ((text (plist-get event :text)) (marker (plist-get intent :marker)))
    (and (plist-get intent :ack) (not (plist-get event :error))
         (equal (plist-get event :native-turn) (plist-get intent :turn))
         (stringp text) (string-suffix-p marker (string-trim-right text)) marker)))

(defun romacs-agent-checkpoint--uncertain-p (event)
  "Whether EVENT invalidates a checkpoint's permission to continue."
  (or (and (eq (plist-get event :type) 'handshake)
           (plist-member (plist-get event :state) :renew-block))
      (and (eq (plist-get event :purpose) 'stage)
           (eq (plist-get event :direction) 'out)
           (equal (plist-get event :method) "thread/goal/get")
           (let ((result (plist-get event :result)))
             (or (not (hash-table-p result))
                 (romacs-agent--value (gethash "goal" result :missing)))))))

(defun romacs-agent-checkpoint-fold (session event)
  "Derive SESSION's continuation from journal EVENT, including during replay."
  (let* ((state (romacs-agent-driver-state session))
         (intent (plist-get state :checkpoint))
         (updates
          (pcase (plist-get event :type)
            ('checkpoint
             (when (and (equal (plist-get event :source) (romacs-agent-harness-session session))
                        (equal (plist-get event :run) (plist-get state :run))
                        (equal (plist-get event :turn) (plist-get state :turn)))
               (list :checkpoint event :checkpoint-attempt (plist-get event :turn))))
            ((or 'maintenance 'handshake)
             (cond
              ((and (or intent (plist-get state :checkpoint-ready))
                    (romacs-agent-checkpoint--uncertain-p event))
               (list :renew-continuation nil :checkpoint (and intent (plist-put (copy-sequence intent) :continue nil))))
              ((and intent (eq (plist-get event :purpose) 'checkpoint))
                (list :checkpoint (romacs-agent-checkpoint--reply intent event)))))
            ('done
             (when intent
               (let ((marker (romacs-agent-checkpoint--finished intent event)))
                 (list :checkpoint nil :checkpoint-ready marker
                       :renew-continuation (and marker (plist-get intent :continue))))))
            ((or 'exit 'run) (and intent '(:checkpoint nil)))
            ((or 'rolled-back 'input 'settled)
             (when (plist-get state :checkpoint-ready)
               '(:checkpoint-ready nil :renew-continuation nil))))))
    (when updates (romacs-agent--apply-driver-state session updates))))

;; The supervisor's ring is volatile.  Carry the small pending decision in
;; the same manifest that names the winning thread, never the sampled text.
(defun romacs-agent-checkpoint--record (session)
  "Return SESSION's checkpoint metadata across supervisor changes."
  (plist-get (romacs-agent-driver-state session) :checkpoint-record))

(defun romacs-agent-checkpoint--save (session record)
  "Save RECORD before SESSION can steer or send a continuation."
  (when (romacs-agent-dir session)
    (romacs-agent--manifest-put session "checkpoint" record)
    (unless (when-let* ((manifest (romacs-agent--manifest-of session))
                        (saved (gethash "checkpoint" manifest)))
              (and (hash-table-p saved) (equal (gethash "marker" saved) (gethash "marker" record))
                   (equal (gethash "phase" saved) (gethash "phase" record))))
      (error "Cannot persist Codex checkpoint")))
  (romacs-agent--apply-driver-state session (list :checkpoint-record record)))

(defun romacs-agent-checkpoint-start (session event)
  "Fence SESSION's checkpoint EVENT before a steer can reach the host."
  (let ((old (romacs-agent-checkpoint--record session)))
    (romacs-agent-checkpoint--save
     session (romacs-mcp--object
              "thread" (plist-get event :source) "turn" (plist-get event :turn)
              "marker" (plist-get event :marker) "phase" "steering"
              "usage" (or (and old (gethash "usage" old)) (make-hash-table :test #'equal))))))

(defun romacs-agent-checkpoint--change (session phase)
  "Copy SESSION's checkpoint for PHASE with its current continuation."
  (let ((record (copy-hash-table (romacs-agent-checkpoint--record session))))
    (puthash "phase" phase record)
    (puthash "continue" (or (plist-get (romacs-agent-driver-state session) :renew-continuation) :null) record)
    record))

(defun romacs-agent-checkpoint-select (session native usage)
  "Prepare SESSION's manifest change for NATIVE and source goal USAGE."
  (let ((record (romacs-agent-checkpoint--change session "switch")))
    (when (hash-table-p usage)
      (puthash (gethash "threadId" usage) usage (gethash "usage" record)))
    (puthash "thread" native record)
    (romacs-agent--apply-driver-state session (list :checkpoint-record record))))

(defun romacs-agent-checkpoint-verify (session native)
  "Require the durable switch to NATIVE before stopping SESSION's old host."
  (when-let* ((record (romacs-agent-checkpoint--record session))
              ((equal (gethash "phase" record) "switch")))
    (unless (when-let* ((manifest (romacs-agent--manifest-of session))
                        (saved (gethash "checkpoint" manifest))
                        ((hash-table-p saved)))
              (and (equal native (gethash "harnessSession" manifest))
                   (equal native (gethash "thread" saved))
                   (equal (gethash "marker" record) (gethash "marker" saved))
                   (equal "switch" (gethash "phase" saved))))
      (error "Codex replacement missing from manifest"))))

(defun romacs-agent-checkpoint-launch (session)
  "Return SESSION's checkpoint for its new supervisor's manifest."
  (if-let* ((record (romacs-agent-checkpoint--record session)))
      (progn
        (when (equal (gethash "phase" record) "switch")
          (puthash "phase" "ready" record))
        record)
    :null))

(defun romacs-agent-checkpoint-before-input (session)
  "Fence any fallback before handing SESSION's next input to the host."
  (when-let* ((record (romacs-agent-checkpoint--record session))
              ((member (gethash "phase" record) '("ready" "switch"))))
    (romacs-agent-checkpoint--save session (romacs-agent-checkpoint--change session "sending"))))

(defun romacs-agent-checkpoint-observe (session event)
  "Remember boundaries in live SESSION that volatile EVENT replay may lose."
  (when-let* ((record (romacs-agent-checkpoint--record session)))
    (let ((phase (gethash "phase" record))
          (state (romacs-agent-driver-state session))
          (type (plist-get event :type)))
      (cond
       ((and (eq type 'done) (equal phase "steering")
             (equal (gethash "marker" record) (plist-get state :checkpoint-ready)))
        (romacs-agent-checkpoint--save session (romacs-agent-checkpoint--change session "ready")))
       ((or (and (equal phase "sending") (eq type 'input))
            (and (equal phase "steering") (eq type 'done))
            (and (equal phase "ready")
                 (or (memq type '(input settled rolled-back))
                     (romacs-agent-checkpoint--uncertain-p event))))
        (romacs-agent-checkpoint--save session (romacs-agent-checkpoint--change session "closed")))))))

(defun romacs-agent-checkpoint--restore (session manifest)
  "Restore SESSION's pending decision from MANIFEST before queue dispatch."
  (when-let* ((record (gethash "checkpoint" manifest))
              ((hash-table-p record)))
    (romacs-agent--apply-driver-state session (list :checkpoint-record record))
    (when (equal (gethash "thread" record) (romacs-agent-harness-session session))
      (pcase (gethash "phase" record)
        ((or "ready" "switch")
         (when (equal (gethash "phase" record) "switch")
           (setf (romacs-agent-renewing session) t))
         (romacs-agent--apply-driver-state
          session (list :checkpoint-ready (gethash "marker" record)
                        :renew-continuation (romacs-agent--value (gethash "continue" record)))))
        ((or "steering" "sending")
         (romacs-agent--apply-driver-state session (list :checkpoint-attempt (gethash "turn" record)
                                                         :renew-continuation nil))
         (message "Codex checkpoint in %s has uncertain delivery. Check the conversation before continuing"
                  (romacs-agent-title session)))))))

(defun romacs-agent-checkpoint--winner (session)
  "Keep SESSION's committed winner when the old supervisor replays its run."
  (when-let* ((record (romacs-agent-checkpoint--record session))
              ((equal (gethash "phase" record) "switch")))
    (setf (romacs-agent-harness-session session) (gethash "thread" record)
          (romacs-agent-renewing session) t)
    (romacs-agent--apply-driver-state
     session (list :checkpoint-ready (gethash "marker" record)
                   :renew-continuation (romacs-agent--value (gethash "continue" record))))))

(add-hook 'romacs-agent-caught-up-functions #'romacs-agent-checkpoint--winner -90)
(add-hook 'romacs-agent-replay-aborted-functions #'romacs-agent-checkpoint--winner -90)
(add-hook 'romacs-agent-loaded-functions #'romacs-agent-checkpoint--restore -90)

(provide 'romacs-agent-checkpoint)
;;; romacs-agent-checkpoint.el ends here
