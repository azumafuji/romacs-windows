;;; romacs-agent-selection.el --- Model, effort and account changes -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Choose a model, effort or provider.  Apply the choice through the
;; live driver, or move its conversation to the new account and restart.
;; A waiting choice holds the queue until the selected harness is ready.

;;; Code:
(require 'cl-lib)
(require 'json)
(require 'romacs-mcp)
(require 'romacs-agent-core)
(require 'romacs-agent-drivers)
(require 'romacs-agent-providers)
(require 'romacs-agent-room)
(require 'romacs-agent-transport)
(require 'romacs-agent-journal)
(require 'romacs-agent-relay)
(require 'romacs-agent-state)
(require 'romacs-agent-attach)
(require 'romacs-agent-delivery)
(require 'romacs-agent-queue)

;;; Choosing what a session runs on

(defun romacs-agent--picker-rows (&optional accounts)
  "The picker's rows: each harness's (`romacs-agent--instance-rows' of its
pool's selected account, its pool their provider), the default's first; with
ACCOUNTS or `romacs-agent-pick-accounts', each enabled instance's."
  (if (or accounts romacs-agent-pick-accounts) (romacs-agent--account-rows)
    (let* ((default (plist-get (romacs-agent--configured (romacs-agent--default-provider)) :harness))
           (harnesses (delete-dups (cl-loop for i in (romacs-agent-instances)
                                            when (plist-get i :enabled) collect (plist-get i :harness)))))
      (cl-loop for harness in (cons default (remq default harnesses))
               for instance = (romacs-agent-pool-pick harness)
               for label = (romacs-agent--harness-display harness)
               for group = (format "%s%s" label (if (eq harness default) "  default" ""))
               when instance
               append (mapcar (lambda (row) (cons (car row) (plist-put (plist-put (copy-sequence (cdr row)) :provider harness)
                                                                      :group group)))
                              (romacs-agent--instance-rows instance label (eq harness default)))))))

(defun romacs-agent--read-selection (ask-effort &optional accounts)
  "What a new session runs on, as (PROVIDER . OPTIONS): asked for when
more than one harness is enabled (with ACCOUNTS, account), or ASK-EFFORT.
Its effort is asked for with ASK-EFFORT; else it is the harness's own."
  (let* ((rows (romacs-agent--picker-rows accounts))
         ;; Rows come by instance: its first and last differ with several.
         (several (not (equal (plist-get (cdar rows) :provider) (plist-get (cdar (last rows)) :provider))))
         (fields (cdr (if (or ask-effort several)
                          (romacs-agent--pick-row (lambda () (romacs-agent--picker-rows accounts)))
                        (car rows))))
         (provider (plist-get fields :provider))
         (model (plist-get fields :model))
         (efforts (plist-get fields :efforts))
         (own (plist-get (if (symbolp provider) (romacs-agent-pool-pick provider) (romacs-agent--configured provider))
                         :effort))
         (effort (when (and efforts ask-effort)
                   (romacs-agent--read-effort efforts (if (member own efforts) own (plist-get fields :default-effort))))))
    (cons provider (append (and model (list :model model)) (and effort (list :effort effort))))))

;;; A new model or effort

(defun romacs-agent-ui--default-effort (session selection)
  "The model default for SELECTION, using SESSION's running model when known."
  (let* ((current (equal selection (romacs-agent--selection session)))
         (model (and current (romacs-agent-model session)))
         (reported (and current (plist-get (romacs-agent-driver-state session) :reported-effort))))
    (or (and reported (equal model (car reported)) (cdr reported))
        (romacs-agent--model-default-effort
         session (if model (plist-put (copy-sequence selection) :model model) selection)))))

(defvar-local romacs-agent-ui--header-default-effort nil
  "The chat's running model and catalogue state, with its default effort.")

(defun romacs-agent-ui--current-effort (session)
  "The effort to display for SESSION, without reading a catalogue per event."
  (or (plist-get (romacs-agent-options session) :effort)
      (let* ((selection (romacs-agent--selection session))
             (key (list selection (romacs-agent-model session) (romacs-agent-harness session)
                        (plist-get (romacs-agent-driver-state session) :reported-effort)
                        (gethash (romacs-agent-provider session) romacs-agent--models-probes)
                        romacs-agent-models (romacs-agent--providers))))
        (unless (equal key (car romacs-agent-ui--header-default-effort))
          (setq romacs-agent-ui--header-default-effort
                (cons key (romacs-agent-ui--default-effort session selection))))
        (cdr romacs-agent-ui--header-default-effort))))

(defun romacs-agent-ui--instance (provider harness model default)
  "The model column: PROVIDER when not DEFAULT, then MODEL without its
HARNESS's prefix (claude-opus-5-5 is opus-5-5)."
  (let ((provider (and provider (not (equal provider default)) provider))
        (model (if (and model harness) (string-remove-prefix (concat (symbol-name harness) "-") model) model)))
    (mapconcat #'identity (delq nil (list provider model)) " · ")))

(defun romacs-agent--wanted (session)
  "SESSION's selection to come: the one waiting, else the one running."
  (let ((switch (romacs-agent-pending-selection session)))
    (if switch (list :model (plist-get switch :model) :effort (plist-get switch :effort)
                     :provider (or (plist-get switch :provider) (romacs-agent-provider session)))
      (romacs-agent--selection session))))

(defun romacs-agent--efforts (session)
  "The efforts SESSION's instance offers the model it is to run."
  (let ((wanted (romacs-agent--wanted session)))
    (romacs-agent--efforts-of (romacs-agent--instance (plist-get wanted :provider) (romacs-agent-harness session))
                              (or (plist-get wanted :model)
                                  (and (equal wanted (romacs-agent--selection session)) (romacs-agent-model session))))))

(defun romacs-agent--keep-switch (session)
  "Write SESSION's waiting selection to its manifest: it survives a restart."
  (romacs-agent--manifest-put session "switch" (romacs-agent--switch-object session)))

(defun romacs-agent--retarget-switch (current switch target)
  "Compute waiting selection for TARGET from CURRENT and SWITCH."
  (pcase (plist-get switch :state)
    ((and 'armed (guard (equal target current))) nil)
    ('restarting
     (let ((next (copy-sequence switch)))
       (dolist (key '(:model :effort :provider) next)
         (setq next (plist-put next key (plist-get target key))))))
    (_ (cons :state (cons 'armed target)))))

(defun romacs-agent-select (session model effort &optional provider)
  "Run SESSION on MODEL at EFFORT from its next turn on, under instance
PROVIDER when given (one of its harness: the same conversation goes on
there, `romacs-agent--move-conversation'); nil for model or effort leaves
it to the harness.  A running turn ends as it began, and messages wait
until the change is in effect.  The last selection asked for wins.
Return whether anything changes.  Refused while a rollback or a renewal
holds SESSION: its harness is run anew by those."
  (when (romacs-agent--held-p session)
    (user-error "Session %s is rolling back or renewing: change it after" (romacs-agent-title session)))
  (let* ((provider (or provider (plist-get (romacs-agent--wanted session) :provider)))
         (target (progn (romacs-agent--check-move session provider)
                        (list :model model :effort effort :provider provider)))
         (switch (romacs-agent-pending-selection session))
         (state (plist-get switch :state)))
    (unless (equal target (romacs-agent--wanted session))
      (romacs-agent--cancel-select session)
      (setf (romacs-agent-pending-selection session)
            (romacs-agent--retarget-switch (romacs-agent--selection session) switch target))
      (romacs-agent--keep-switch session)
      (romacs-agent--raise session (list :type 'status :text "selection armed"))
      ;; Requests already sent leave the harness between the two: only a
      ;; new one is sure to be on this selection.
      (if (eq state 'applying) (romacs-agent--restart session) (romacs-agent--settle session))
      t)))

(defun romacs-agent--settle (session)
  "A point where SESSION's new selection may apply; with none waiting, its
next message goes."
  (let ((switch (romacs-agent-pending-selection session)))
    (pcase (plist-get switch :state)
      ('nil (romacs-agent--dispatch session))
      ('armed (when (romacs-agent--harness-free-p session) (romacs-agent--apply-switch session)))
      ('restarting (romacs-agent--restarted session))
      ;; Attached to the new harness: what waited goes, after a cut turn
      ;; it takes up, if any.
      ('resuming (setf (romacs-agent-pending-selection session) nil)
                 (romacs-agent--changed session)
                 (romacs-agent--dispatch session)))))

(defun romacs-agent--selection-attachment (session)
  "Read SESSION's supervisor state for deciding how to apply a selection."
  (cond ((romacs-agent--harness-unseen-p session)
         (if (romacs-agent-unit session) 'unseen-managed 'unseen-unmanaged))
        ((romacs-agent--harness-live-p session) 'attached)
        (t 'offline)))

(defun romacs-agent--switch-route (attachment same-provider select)
  "Choose a selection's route from ATTACHMENT, SAME-PROVIDER and SELECT.
Return nil to commit it, or `wait', `restart' or `driver'."
  (pcase attachment
    ;; Only an unseen supervisor under a unit can be stopped surely.
    ('unseen-unmanaged 'wait)
    ('unseen-managed 'restart)
    ('offline nil)
    ('attached (if (and same-provider select) 'driver 'restart))))

(defun romacs-agent--write-switch (session switch requests)
  "Arm confirmation of SWITCH, then write its REQUESTS to SESSION."
  (setf (romacs-agent-pending-selection session)
        (append (list :state 'applying :waiting (mapcar #'car requests)
                      :timer (run-at-time romacs-agent-select-timeout nil #'romacs-agent--restart session))
                (romacs-agent--without switch '(:state))))
  (romacs-agent--changed session)
  (dolist (request requests) (romacs-agent--line session (cdr request))))

(defun romacs-agent--apply-switch (session)
  "Put SESSION's armed selection in effect."
  (let* ((switch (romacs-agent-pending-selection session))
         (select (romacs-agent--harness-get session :select))
         (provider (romacs-agent-provider session))
         (route (romacs-agent--switch-route (romacs-agent--selection-attachment session)
                                            (equal (or (plist-get switch :provider) provider) provider) select))
         (how (if (eq route 'driver)
                  (funcall select session (plist-get switch :model) (plist-get switch :effort))
                route)))
    (pcase how
      ('wait t)
      ('nil (romacs-agent--commit-switch session))
      ('restart (romacs-agent--restart session))
      (_ (romacs-agent--write-switch session switch how)))))

(defun romacs-agent--select-answered (session id ok)
  "The harness answered ID of SESSION's selection, confirming it when OK;
return whether ID was one.  A refusal restarts SESSION on the selection."
  (let ((switch (romacs-agent-pending-selection session)))
    (when (member id (plist-get switch :waiting))
      (if (not ok)
          (romacs-agent--restart session)
        (let ((waiting (remove id (plist-get switch :waiting))))
          (setf (romacs-agent-pending-selection session) (plist-put switch :waiting waiting))
          (romacs-agent--changed session)
          (unless waiting (romacs-agent--commit-switch session))))
      t)))

(defun romacs-agent--commit-move (session to)
  "Move SESSION's conversation to TO's provider when changed; return updated TO."
  (unless (equal (plist-get to :provider) (romacs-agent-provider session))
    (condition-case err (romacs-agent--move-conversation session (plist-get to :provider))
      (error (romacs-agent--raise session (list :type 'error :text (format "Not moved to %s: %s" (plist-get to :provider)
                                                                          (error-message-string err))))
             (setq to (plist-put to :provider (romacs-agent-provider session))))))
  to)

(defun romacs-agent--commit-switch (session)
  "SESSION's selection is in effect: recorded, noted, and its messages go.
Asked to another account while at its limit, it goes on there first
\=(`romacs-agent--moved')."
  (romacs-agent--cancel-select session)
  (let* ((from (romacs-agent--selection session))
         (switch (romacs-agent-pending-selection session))
         (limited (romacs-agent-limited session))
         (options (romacs-agent-options session))
         (to (romacs-agent--commit-move
              session (list :model (plist-get switch :model) :effort (plist-get switch :effort)
                            :provider (or (plist-get switch :provider) (romacs-agent-provider session))))))
    (setf (romacs-agent-options session)
          (append (cl-loop for key in '(:model :effort)
                           when (plist-get to key) append (list key (plist-get to key)))
                  (cl-loop for (key value) on options by #'cddr
                           unless (memq key '(:model :effort)) append (list key value)))
          (romacs-agent-pending-selection session) nil)
    (when (and (plist-get switch :provider) (not (equal (plist-get switch :provider) (plist-get from :provider))))
      (romacs-agent--moved session (plist-get from :provider) (plist-get to :provider) limited))
    ;; One write: a stop before it leaves the selection to apply again.
    (when (and (romacs-agent-segments session) (romacs-agent-harness-session session))
      (romacs-agent--record-segment session (romacs-agent-harness session)
                                    (romacs-agent-config-dir session)
                                    (romacs-agent-harness-session session)))
    (apply #'romacs-agent--manifest-put session
           "options" (romacs-agent--options-object (romacs-agent-options session))
           "switch" :null "provider" (romacs-agent-provider session)
           "configDir" (or (romacs-agent-config-dir session) :null)
           (when (romacs-agent-segments session)
             (list "segments" (romacs-agent--segments-object (romacs-agent-segments session)))))
    (romacs-agent--changed session)
    (romacs-agent--note session (romacs-mcp--object "type" "selection"
                                                    "from" (romacs-agent--selection-object from)
                                                    "to" (romacs-agent--selection-object to)))
    (romacs-agent--dispatch session)))

(defun romacs-agent--restart (session)
  "Stop SESSION's harness to go on with its selection in a new one."
  (romacs-agent--cancel-select session)
  (let ((restart (list 'restart)))
    (setf (romacs-agent-pending-selection session)
          (plist-put (plist-put (plist-put (romacs-agent-pending-selection session) :state 'restarting)
                                :waiting nil)
                     :restart restart))
    (romacs-agent--changed session)
    (romacs-agent--stop-then
     session (lambda ()
               (let ((switch (romacs-agent-pending-selection session)))
                 (when (eq (plist-get switch :restart) restart)
                   (setf (romacs-agent-pending-selection session) (plist-put switch :stopped t))
                   (romacs-agent--changed session)
                   (romacs-agent--restarted session)))))))

(defun romacs-agent--restarted (session)
  "Resume SESSION on its selection, once its harness and its unit are gone;
not one cancelled or settled meanwhile."
  (when (and (plist-get (romacs-agent-pending-selection session) :stopped)
             (not (process-live-p (romacs-agent-connection session)))
             (romacs-agent--goes-on-p session))
    ;; Its unit stopped, confirmed: ended, whatever socket it left, so its
    ;; journal is this server's to note the switch in.
    (when (eq (romacs-agent-state session) 'detached) (setf (romacs-agent-state session) 'ended))
    (romacs-agent--commit-switch session)
    ;; Messages go on waiting until the new supervisor is there to take them.
    (setf (romacs-agent-pending-selection session) (list :state 'resuming))
    (romacs-agent--changed session)
    (when romacs-agent--resume-function (funcall romacs-agent--resume-function session))))

;;; Another instance of its harness

(defun romacs-agent--check-move (session provider)
  "Signal a `user-error' unless SESSION may go on under instance PROVIDER:
one of its own harness, enabled, its directory there."
  (unless (equal provider (romacs-agent-provider session))
    (let ((instance (or (romacs-agent--configured provider) (user-error "No agent provider %s" provider))))
      (unless (eq (plist-get instance :harness) (romacs-agent-harness session))
        (user-error "%s runs %s, not %s: hand the thread off instead" provider (plist-get instance :harness)
                    (romacs-agent-harness session)))
      (unless (plist-get instance :enabled) (user-error "Agent provider %s is disabled" provider))
      (romacs-agent--check-config-dir provider (romacs-agent--config-dir instance))
      ;; Its first run forks its source, which stays in the old directory.
      (when (funcall (or (romacs-agent--harness-get session :forks) #'ignore) session)
        (user-error "Session %s is a fork with nothing of its own yet: send it a message, then move it"
                    (romacs-agent-title session))))))

(defun romacs-agent--move-conversation (session provider)
  "Carry SESSION's conversation into instance PROVIDER's directory, the
harness's own files of it (its driver's :conversation-files), and run it
there from now on: the same session, its id, title, tasks and records.
Kept in its manifest as its selection is (`romacs-agent--commit-switch'):
a stop before that copies it again."
  (romacs-agent--check-move session provider)
  (let* ((instance (romacs-agent--configured provider))
         (config-dir (romacs-agent--config-dir instance))
         (from (romacs-agent--home (romacs-agent-harness session) (romacs-agent-config-dir session)))
         (to (romacs-agent--home (romacs-agent-harness session) config-dir)))
    (unless (equal from to)
      (dolist (file (funcall (or (romacs-agent--harness-get session :conversation-files) #'ignore) from session))
        (let ((source (expand-file-name file from)) (target (expand-file-name file to)))
          (make-directory (file-name-directory (directory-file-name target)) t)
          (if (file-directory-p source)
              (copy-directory source target t t t)
            (copy-file source target t t)))))
    (setf (romacs-agent-provider session) provider (romacs-agent-config-dir session) config-dir
          (romacs-agent-limited session) nil)
    (romacs-agent--changed session)))

;;; Continuing after a move at a usage limit

(defvar romacs-agent-moved-functions nil
  "Functions called with a session at its usage limit, the account a
selection moved it from, the one it runs on, the limit it was at
\=(`romacs-agent-limited') and KEPT, once the selection is in effect: the
two accounts are the same when the move did not take effect.  KEPT, nil
when no continuation was made, is a function of THEN, which it calls
with the answer of the continuation's write (`romacs-agent--keep-item')
once that is kept.")

(defun romacs-agent--limit-continuation (from to seq)
  "The message a session stopped at FROM's usage limit, its turn end SEQ,
goes on with on TO: the same account, its limit reset, or another its
conversation moved to.  All data, so kept across a restart; its own turn
\=(`romacs-agent--limit-continue'), which answers what the stopped turn
did; named by SEQ, so one made again for that limit is the same one."
  (romacs-agent-item
   (if (equal from to) "Your usage limit has reset; go on from where you were."
     (format "Your last turn stopped at %s's usage limit; you now run on %s, the same conversation. Go on from where you were."
             from to))
   :kind 'next :own romacs-agent--limit-continue :id (format "limit-continue-%d" seq)))

(defun romacs-agent--moved (session from to limited)
  "SESSION's selection of another account is in effect: it left FROM for
TO, or stayed (TO is FROM).  LIMITED, the limit its last turn stopped at
\=(nil: none), is told to `romacs-agent-moved-functions'; moved, the turn
goes on there first, before anything waiting, as its harness comes back
\=(`romacs-agent--go-on').  Those are told at once, with when that
continuation is kept (`romacs-agent--enqueue-kept'), nil when none is made."
  (when limited
    (let ((item (romacs-agent--limit-continuation from to (romacs-agent-done-seq session))))
      (romacs-agent--run-hook
       'romacs-agent-moved-functions session from to limited
       (unless (or (equal to from) (not (romacs-agent--goes-on-p session))
                   ;; Made already, a move a stop cut done again: the same one.
                   (cl-find (romacs-agent-item-id item) (romacs-agent-queue session)
                            :key #'romacs-agent-item-id :test #'equal))
         (prog1 (romacs-agent--enqueue-kept session item)
           (run-at-time 0 nil #'romacs-agent--go-on session)))))))

(setq romacs-agent--selection-ack-function #'romacs-agent--select-answered
      romacs-agent--settle-function #'romacs-agent--settle)

(provide 'romacs-agent-selection)
;;; romacs-agent-selection.el ends here
