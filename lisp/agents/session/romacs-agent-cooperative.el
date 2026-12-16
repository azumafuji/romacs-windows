;;; romacs-agent-cooperative.el --- Renew at a cooperative checkpoint -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Sample a long turn in the background.  Hold delivery only once the
;; turn yields, until the ordinary renewal journal selects a thread.

;;; Code:

(require 'romacs-agent-renew)
(require 'romacs-agent-status)
(require 'romacs-agent-watch-state)
(require 'romacs-agent-codex)
(require 'romacs-agent-codex-stage)

(defcustom romacs-agent-codex-cooperative-renewal t
  "Ask Codex for a safe handoff after repeated ineffective compactions.
A turn must finish voluntarily.  Nil disables these requests, as does
setting `romacs-agent-renew-at' to nil."
  :type 'boolean :group 'romacs-agent)

(defvar romacs-agent-cooperative--pressure (make-hash-table :test #'eq :weakness 'key)
  "SESSION to (TURN COUNT WAITING) for successive compactions in that turn.")

(defvar romacs-agent-cooperative--pending (make-hash-table :test #'eq :weakness 'key)
  "One pending handoff per live session.  Only the journal survives recovery.")

(cl-defstruct (romacs-agent-cooperative (:constructor romacs-agent-cooperative--make)
                                      (:conc-name romacs-agent-cooperative--))
  "A single request to move a long-running conversation to a fresh thread."
  run source turn marker request timer goal sample tail stage cutoff)

(defun romacs-agent-cooperative--enabled-p (session)
  "Whether SESSION supports automatic checkpointing now."
  (and romacs-agent-codex-cooperative-renewal romacs-agent-renew-at
       (eq (romacs-agent-harness session) 'codex)
       (plist-get (romacs-agent-driver-state session) :experimental)
       (not (romacs-agent-settled-p session))
       (not (plist-get (romacs-agent-options session) :parent))
       (romacs-agent--work-turn-p (romacs-agent-own-turn session))
       (not (romacs-agent-cancelled session))
       (not (romacs-agent-stopped session))
       (not (romacs-agent-pending-selection session))
       (not (gethash session romacs-agent-renew--wanted))))

(defun romacs-agent-cooperative--quiet-p (session)
  "Whether SESSION has no outstanding deliveries or native children."
  (let ((state (romacs-agent-driver-state session)))
    (and (romacs-agent-renew--settled-p session)
         (not (romacs-agent-watch-active-p session))
         (not (romacs-agent-ui--workers-live-p session))
         (not (cl-some (lambda (child)
                         (or (memq (romacs-agent-state child) '(starting running waiting-approval))
                             (romacs-agent-queue child) (romacs-agent-watch-active-p child)))
                       (romacs-agent-children session)))
         (not (or (plist-get state :steers) (plist-get state :owed)
                  (plist-get state :compaction) (plist-get state :compact-turn)
                  (romacs-agent-renew--unechoed-p session))))))

(defun romacs-agent-cooperative--queued-p (session)
  "Whether an ordinary message is next for SESSION."
  (when-let* ((item (car (romacs-agent-queue session))))
    (not (or (romacs-agent-item-held item) (romacs-agent-item-own item)
             (romacs-agent--results-p item)
             (romacs-agent--compact-command-p (romacs-agent-item-text item) nil
                                               (romacs-agent-item-messages item))))))

(defun romacs-agent-cooperative--valid-p (session job)
  "Check JOB's identity against SESSION before any further effect."
  (let ((state (romacs-agent-driver-state session)))
    (and (romacs-agent--live-p session)
         (romacs-agent-cooperative--enabled-p session)
         (equal (romacs-agent-cooperative--run job) (plist-get state :run))
         (equal (romacs-agent-cooperative--source job) (romacs-agent-harness-session session))
         (if (romacs-agent-cooperative--stage job)
             (and (eq (romacs-agent-renew--holder session) job)
                  (eq (romacs-agent-state session) 'idle)
                  (equal (romacs-agent-cooperative--marker job) (plist-get state :checkpoint-ready)))
           (and (not (romacs-agent--held-p session))
                (equal (romacs-agent-cooperative--turn job) (plist-get state :turn)))))))

(defun romacs-agent-cooperative--drop (session job &optional reason)
  "Discard JOB, releasing SESSION's delivery hold and reporting REASON."
  (when (eq job (gethash session romacs-agent-cooperative--pending))
    (remhash session romacs-agent-cooperative--pending)
    (when-let* ((timer (romacs-agent-cooperative--timer job))) (cancel-timer timer))
    (when (and (not reason) (plist-get (romacs-agent-driver-state session) :checkpoint-ready)
               (not (romacs-agent-renewing session)) (not (romacs-agent-queue session))
               (not (romacs-agent--pending-renewal-input session)))
      (setq reason "continuation held pending ordinary input"))
    (when reason
      (romacs-agent--raise session (list :type 'status :text (concat "Renewal deferred: " reason))))
    (romacs-agent-renew--release session job)))

(defun romacs-agent-cooperative--timeout (session job seconds)
  "Wait at most SECONDS for SESSION's JOB to progress."
  (when-let* ((old (romacs-agent-cooperative--timer job))) (cancel-timer old))
  (setf (romacs-agent-cooperative--timer job)
        (run-at-time seconds nil #'romacs-agent-cooperative--drop session job "checkpoint timed out")))

(defun romacs-agent-cooperative--request-rpc (session job purpose method params)
  "Send METHOD with PARAMS for PURPOSE on SESSION, tracking its reply in JOB."
  (romacs-agent-cooperative--timeout session job (if (eq purpose 'sample) 180 45))
  (setf (romacs-agent-cooperative--request job)
        (romacs-agent-codex-maintenance session method params purpose)))

(defun romacs-agent-cooperative--begin (session turn)
  "Check SESSION's goal before sampling TURN."
  (let* ((state (romacs-agent-driver-state session))
         (source (romacs-agent-harness-session session))
         (job (romacs-agent-cooperative--make
               :run (plist-get state :run) :source source :turn turn
               :marker (concat "ROMACS-CONTINUE-" (romacs-agent--uuid)))))
    (when (and source (not (equal turn (plist-get state :checkpoint-attempt)))
               (romacs-agent-cooperative--valid-p session job)
               (romacs-agent-cooperative--quiet-p session)
               (not (gethash session romacs-agent-cooperative--pending)))
      (puthash session job romacs-agent-cooperative--pending)
      (condition-case err
          (romacs-agent-cooperative--request-rpc
           session job 'probe "thread/goal/get" (romacs-mcp--object "threadId" source))
        (error (romacs-agent-cooperative--drop session job (error-message-string err)))))))

(defun romacs-agent-cooperative--pressure-event (session event)
  "Track SESSION's first usage EVENT after each compaction."
  (let* ((state (romacs-agent-driver-state session))
         (turn (plist-get state :turn))
         (prior (gethash session romacs-agent-cooperative--pressure))
         (count (if (equal turn (car prior)) (or (cadr prior) 0) 0)))
    (cond
     ((or (not turn) (not (romacs-agent-cooperative--enabled-p session)))
      (remhash session romacs-agent-cooperative--pressure))
     ((and (eq (plist-get event :type) 'handshake)
           (plist-member (plist-get event :state) :compaction)
           (not (plist-get state :compaction)))
      (puthash session (list turn count t) romacs-agent-cooperative--pressure))
     ((and (eq (plist-get event :type) 'usage) (nth 2 prior) (equal (car prior) turn))
      (let ((used (romacs-agent-context-used session)) (window (plist-get state :window)))
        (when (and (numberp used) (numberp window) (> window 0) (> used 0))
          (setq count (if (>= used (* 0.60 window)) (1+ count) 0))
          (puthash session (list turn count nil) romacs-agent-cooperative--pressure)
          (when (and (>= count 2) (zerop (% count 2)))
            (run-at-time 0 nil #'romacs-agent-cooperative--begin session turn))))))))

(defun romacs-agent-cooperative--sample-turn (session job result)
  "After goal RESULT, sample the running turn of SESSION for JOB."
  (let* ((source (romacs-agent-cooperative--source job))
         (goal (romacs-agent-codex-stage-goal result source)))
    (if (or (and goal (equal (gethash "status" goal) "complete"))
            (not (romacs-agent-codex-stage-eligible-p goal (romacs-agent-cooperative--queued-p session))))
        (romacs-agent-cooperative--drop session job)
      (setf (romacs-agent-cooperative--goal job) goal
            (romacs-agent-cooperative--cutoff job) (romacs-agent-seq session))
      (romacs-agent-cooperative--request-rpc
       session job 'sample "thread/sample"
       (romacs-mcp--object
        "threadId" source "expectedTurnId" (romacs-agent-cooperative--turn job)
        "allowInProgressTurn" t "disableMcp" t "interruptOnCancel" :false
        "prompt" "Write a concise handoff for your successor. Include the user's requirements, constraints, decisions, work in progress, paths, checks and next actions. No tools. Limit 2000 words.")))))

(defun romacs-agent-cooperative--intent (session job result)
  "Journal JOB's intent in SESSION after validating sample RESULT."
  (let ((text (gethash "text" result)))
    (unless (and (equal (gethash "sourceTurnId" result) (romacs-agent-cooperative--turn job))
                 (stringp text) (not (string-blank-p text)) (< (length text) 24000))
      (error "No usable handoff from Codex"))
    (setf (romacs-agent-cooperative--sample job) text)
    (romacs-agent--note
     session (romacs-mcp--object
              "type" "checkpoint" "source" (romacs-agent-cooperative--source job)
              "run" (romacs-agent-cooperative--run job) "turn" (romacs-agent-cooperative--turn job)
              "marker" (romacs-agent-cooperative--marker job)
              "continue" (if (romacs-agent-cooperative--goal job)
                             :null romacs-agent-renew--continue-prompt)))))

(defun romacs-agent-cooperative--steer (session job)
  "Ask SESSION to finish JOB's turn voluntarily at a safe checkpoint."
  (unless (and (romacs-agent-cooperative--quiet-p session)
               (romacs-agent-codex-stage-eligible-p (romacs-agent-cooperative--goal job)
                                                    (romacs-agent-cooperative--queued-p session)))
    (error "Conversation became busy"))
  (let ((text (concat "Romacs requests a context handoff. If safe, finish this turn with a concise checkpoint including recent changes, pending work and corrections. If any jobs, terminals, agents or approvals still need this thread, keep working instead. Only if work remains and can safely continue in a fresh thread, end your final answer with this exact line:\n"
                      (romacs-agent-cooperative--marker job))))
    (romacs-agent-cooperative--request-rpc
     session job 'checkpoint "turn/steer"
     (romacs-mcp--object "threadId" (romacs-agent-cooperative--source job)
                         "expectedTurnId" (romacs-agent-cooperative--turn job)
                         "input" (vector (romacs-agent--codex-text text))))))

(defun romacs-agent-cooperative--commit (session job ready)
  "Select the verified READY thread for SESSION by journaling JOB once."
  (unless (and (romacs-agent-cooperative--valid-p session job)
               (romacs-agent-cooperative--quiet-p session)
               (romacs-agent-codex-stage-eligible-p (plist-get ready :goal)
                                                    (romacs-agent-cooperative--queued-p session)))
    (error "Session changed before commit"))
  (let ((id (plist-get ready :ready))
        (marker (romacs-agent-cooperative--marker job)))
    (romacs-agent-renew--await
     session job
     (lambda ()
       (romacs-agent-cooperative--drop session job)
       (romacs-agent-checkpoint-select session id (plist-get ready :usage))
       (romacs-agent-renew--finish session id)))
    (cancel-timer (romacs-agent-cooperative--timer job))
    (setf (romacs-agent-cooperative--request job) 'committing)
    (romacs-agent--note
     session (romacs-mcp--object
              "type" "renew" "from" (romacs-agent-cooperative--source job) "to" id
              "why" "repeated compaction" "summary" "checkpoint" "brief" ""
              "checkpoint" marker "goalUsage" (or (plist-get ready :usage) :null)
              "continue" (or (plist-get (romacs-agent-driver-state session) :renew-continuation) :null)))))

(defun romacs-agent-cooperative--advance (session job result)
  "Drive SESSION's held replacement JOB one step with RESULT."
  (let ((stage (romacs-agent-cooperative--stage job)))
    (romacs-agent-codex-stage-verify stage result)
    (let ((next (romacs-agent-codex-stage-next session stage result)))
      (if (plist-get next :ready)
          (romacs-agent-cooperative--commit session job next)
        (setf (romacs-agent-cooperative--stage job) (plist-get next :stage))
        (romacs-agent-cooperative--request-rpc session job 'stage (plist-get next :method)
                                               (plist-get next :params))))))

(defun romacs-agent-cooperative--brief (job event)
  "Reconcile JOB's sample with subsequent inputs and the final checkpoint EVENT."
  (let ((brief (concat (format romacs-agent-renew--head (romacs-agent-cooperative--source job))
                       "\n\n" (romacs-agent-cooperative--sample job)
                       (romacs-agent-cooperative--tail job)
                       "\n\nLatest checkpoint:\n"
                       (string-remove-suffix (romacs-agent-cooperative--marker job)
                                             (string-trim-right (plist-get event :text)))
                       "\n---\n")))
    (when (> (length brief) 32000) (error "Handoff exceeds 32000 characters"))
    brief))

(defun romacs-agent-cooperative--complete (session job event)
  "Hold SESSION at completion EVENT for JOB before dispatch."
  (if (not (and (equal (romacs-agent-cooperative--marker job)
                       (plist-get (romacs-agent-driver-state session) :checkpoint-ready))
                (romacs-agent-cooperative--enabled-p session)
                (not (romacs-agent--held-p session))
                (romacs-agent-cooperative--quiet-p session)))
      (romacs-agent-cooperative--drop session job)
    (romacs-agent-renew--hold session job)
    (setf (romacs-agent-cooperative--stage job)
          (list :source (romacs-agent-cooperative--source job)
                :initial-goal (romacs-agent-cooperative--goal job)
                :brief (romacs-agent-cooperative--brief job event)))
    (unless (romacs-agent-cooperative--valid-p session job) (error "Source changed at checkpoint"))
    (romacs-agent-cooperative--advance session job nil)))

(defun romacs-agent-cooperative--answer (session job event)
  "Handle a matching maintenance reply EVENT for SESSION's JOB."
  (when (and (eq (plist-get event :direction) 'out)
             (equal (romacs-agent-cooperative--request job) (plist-get event :id)))
    (setf (romacs-agent-cooperative--request job) nil)
    (when-let* ((reason (plist-get event :error))) (error "%s" reason))
    (let ((result (plist-get event :result)))
      (pcase (plist-get event :purpose)
        ('probe (romacs-agent-cooperative--sample-turn session job result))
        ('sample (romacs-agent-cooperative--intent session job result))
        ('checkpoint (romacs-agent-cooperative--timeout session job 300))
        ('stage (romacs-agent-cooperative--advance session job result))))))

(defun romacs-agent-cooperative--observe (session job event)
  "Reconcile live EVENT with SESSION's outstanding JOB."
  (let ((type (plist-get event :type)))
    (cond
     ((eq (romacs-agent-cooperative--request job) 'committing))
     ((eq type 'done) (romacs-agent-cooperative--complete session job event))
     ;; Codex clears :turn immediately before delivering the same record's done.
     ((and (eq type 'handshake) (not (plist-get event :last))
           (plist-member (plist-get event :state) :turn)))
     ((or (memq type '(exit run renewed rolled-back settled))
          (not (romacs-agent-cooperative--valid-p session job)))
      (romacs-agent-cooperative--drop session job))
     ((and (eq type 'answered) (romacs-agent-cooperative--cutoff job))
      (error "Answer received after the handoff sample"))
     ((eq type 'maintenance) (romacs-agent-cooperative--answer session job event))
     ((and (eq type 'checkpoint)
           (equal (plist-get event :marker) (romacs-agent-cooperative--marker job)))
      (romacs-agent-checkpoint-start session event)
      (romacs-agent-cooperative--steer session job))
     ((and (eq type 'input) (romacs-agent-cooperative--cutoff job)
           (> (plist-get event :seq) (romacs-agent-cooperative--cutoff job)))
      (let ((tail (concat (romacs-agent-cooperative--tail job) "\n\nLater input:\n" (plist-get event :text))))
        (when (or (plist-get event :images) (plist-get event :messages) (> (length tail) 16000))
          (error "Cannot carry later input safely"))
        (setf (romacs-agent-cooperative--tail job) tail))))))

(defun romacs-agent-cooperative--event (session event)
  "Advance cooperative renewal for live SESSION on EVENT."
  (when (and (memq (plist-get event :type)
                   '(handshake usage checkpoint maintenance input answered done run exit renewed rolled-back settled))
             (eq (romacs-agent-harness session) 'codex) (romacs-agent--live-p session))
    (romacs-agent-checkpoint-observe session event)
    (if-let* ((job (gethash session romacs-agent-cooperative--pending)))
        (condition-case err
            (romacs-agent-cooperative--observe session job event)
          (error (romacs-agent-cooperative--drop session job (error-message-string err))))
      (romacs-agent-cooperative--pressure-event session event))))

(add-hook 'romacs-agent-loaded-functions #'romacs-agent-checkpoint--restore -90)
(add-hook 'romacs-agent-event-functions #'romacs-agent-cooperative--event -50)

(provide 'romacs-agent-cooperative)
;;; romacs-agent-cooperative.el ends here
