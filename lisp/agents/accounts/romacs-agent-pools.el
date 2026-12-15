;;; romacs-agent-pools.el --- Account polling, refresh and moves -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Poll accounts through a session or its harness.  A move that restarts
;; a session uses the resume handler installed by `romacs-agent-launch'.
;; `romacs-agent-room' owns account availability and pool selection.

;;; Code:

(require 'cl-lib)
(require 'romacs-mcp)
(require 'romacs-agent-core)
(require 'romacs-agent-drivers)
(require 'romacs-agent-providers)
(require 'romacs-agent-usage)
(require 'romacs-agent-room)
(require 'romacs-agent-attach)
(require 'romacs-agent-selection)
(require 'romacs-agent-launch)

;;; Asking spent accounts again

(defcustom romacs-agent-room-check-interval 600
  "Seconds between asks of each account at its limit for its usage
\(`romacs-agent--ask-usage'), while one is: an account whose limit reset
early, or was lifted, gets room again without a turn on it.  nil never
asks; the reports turns make are then all that is known."
  :type '(choice (number :tag "Seconds") (const :tag "Never" nil))
  :group 'romacs-agent)

(defvar romacs-agent--room-timer nil
  "The timer asking the spent accounts again (`romacs-agent-check-room').")

(defvar romacs-agent--room-asking (make-hash-table :test #'equal)
  "The instances whose usage is being asked now, each to t.")

(defun romacs-agent--room-spent-instances ()
  "The enabled instances at their limit whose usage can be asked."
  (cl-remove-if-not (lambda (i) (and (plist-get i :enabled) (not (romacs-agent-room (plist-get i :name)))
                                     (let ((driver (romacs-agent--driver-of (plist-get i :harness))))
                                       (or (plist-get driver :usage) (plist-get driver :usage-request)))))
                    (romacs-agent-instances)))

(defun romacs-agent--room-watch (&optional first)
  "Ask the spent accounts again every `romacs-agent-room-check-interval'
while there is one (the first time in FIRST seconds, default that
interval); with none, stop."
  (let ((due (and romacs-agent-room-check-interval (romacs-agent--room-spent-instances))))
    (cond ((and due (not romacs-agent--room-timer))
           (setq romacs-agent--room-timer
                 (run-at-time (or first romacs-agent-room-check-interval) romacs-agent-room-check-interval
                              #'romacs-agent-check-room)))
          ((and (not due) romacs-agent--room-timer)
           (cancel-timer romacs-agent--room-timer)
           (setq romacs-agent--room-timer nil)))))

(defun romacs-agent-check-room ()
  "Ask each account at its limit for its usage now, without a turn
\(`romacs-agent--ask-usage'), so one with room again draws new work, and
what waited for its reset goes on."
  (interactive)
  (dolist (instance (romacs-agent--room-spent-instances))
    (let ((name (plist-get instance :name)))
      (unless (gethash name romacs-agent--room-asking)
        (puthash name t romacs-agent--room-asking)
        (romacs-agent--ask-usage instance (lambda (_outcome) (remhash name romacs-agent--room-asking))))))
  (romacs-agent--room-watch))

(defun romacs-agent--refresh-stale-usage (session event)
  "Poll SESSION's account usage after a live turn when its harness exposes
`:usage' but does not push `rate-limit' updates during turns."
  (when (and romacs-agent-room-check-interval
             (eq (plist-get event :type) 'done)
             (romacs-agent-caught-up session)
             (not (romacs-agent--replay-copy-p session)))
    (let* ((provider (romacs-agent-provider session))
           (instance (and provider (romacs-agent--instance provider (romacs-agent-harness session))))
           (driver (and instance (romacs-agent--driver-of (plist-get instance :harness))))
           (checked (or (plist-get (romacs-agent--room-get provider) :time) 0)))
      (when (and instance
                 (plist-get driver :usage)
                 (not (plist-get driver :usage-request))
                 (not (gethash provider romacs-agent--room-asking))
                 (>= (- (float-time) checked) romacs-agent-room-check-interval))
        (puthash provider t romacs-agent--room-asking)
        (romacs-agent--ask-usage instance (lambda (_outcome) (remhash provider romacs-agent--room-asking)))))))

(add-hook 'romacs-agent-event-functions #'romacs-agent--refresh-stale-usage)

;;; Asking an account's usage

(defun romacs-agent--note-paused (provider why &optional asked)
  "Mark instance PROVIDER's limits as not askable now, WHY: they stay as
last checked.  ASKED, when the failed ask began (now by default): limits
checked since then are not marked."
  (romacs-agent-note-room provider (list :type 'rate-limit :paused why :time (or asked (float-time)))))

(defun romacs-agent--usage-session (name)
  "A session of instance NAME its harness can be asked its account's
usage by: attached already (a timer attaches none), its replay over, an
idle one first; nil with none."
  (let ((ready (cl-remove-if-not
                (lambda (s) (and (equal (romacs-agent-provider s) name) (romacs-agent--live-p s)
                                 (process-live-p (romacs-agent-connection s))
                                 (romacs-agent--harness-get s :usage-request)))
                (romacs-agent-sessions))))
    (or (cl-find 'idle ready :key #'romacs-agent-state) (car ready))))

(defun romacs-agent--ask-session-usage (name)
  "Ask a session of instance NAME (`romacs-agent--usage-session') for its
account's usage, by its driver's :usage-request: its answer comes as its
`rate-limit' report.  The session asked, or nil when none could be."
  (when-let* ((session (romacs-agent--usage-session name))
              (line (funcall (romacs-agent--harness-get session :usage-request) session)))
    (romacs-agent--line session line)
    session))

(defconst romacs-agent--usage-answer-seconds 30
  "Seconds a session asked for its account's usage has to answer before
the account is asked by its harness's :usage instead.")

(defun romacs-agent--ask-harness-usage (instance answer)
  "Ask INSTANCE's usage by its harness's :usage, kept as its report
\(`romacs-agent-note-room'), or its limits marked paused with why
\(`romacs-agent--note-paused'); ANSWER as `romacs-agent--ask-usage'."
  (let* ((name (plist-get instance :name)) (harness (plist-get instance :harness))
         (usage (plist-get (romacs-agent--driver-of harness) :usage))
         (asked (float-time))
         (failed (lambda (why)
                   (with-demoted-errors "romacs-agent: marking usage paused: %S" (romacs-agent--note-paused name why asked))
                   (funcall answer (list :error why)))))
    (if (not usage)
        (funcall answer nil)
      (condition-case err
          (funcall usage (romacs-agent--home harness (plist-get instance :config-dir))
                   (lambda (report &optional why)
                     (if (not report)
                         (funcall failed (or why "not known"))
                       (with-demoted-errors "romacs-agent: keeping usage: %S" (romacs-agent-note-room name report))
                       (funcall answer (list :report report)))))
        (error (funcall failed (error-message-string err)))))))

(defun romacs-agent--ask-usage (instance answer)
  "Ask INSTANCE's usage, without a turn: of a session of it when one can
say, which needs no sign-in of Romacs's, else by its harness's :usage
\(`romacs-agent--ask-harness-usage').  ANSWER with (:asked SESSION-ID),
its report to come, the harness asked after all when none came in
`romacs-agent--usage-answer-seconds' (its session ended, say);
\(:report EVENT), kept; (:error WHY), its limits then marked paused; or
nil when its harness cannot say."
  (let ((name (plist-get instance :name)) (asked (float-time)))
    (if-let* ((session (condition-case nil (romacs-agent--ask-session-usage name) (error nil))))
        (progn
          (run-at-time romacs-agent--usage-answer-seconds nil
                       (lambda ()
                         (unless (> (or (plist-get (romacs-agent--room-get name) :time) 0) asked)
                           (romacs-agent--ask-harness-usage instance #'ignore))))
          (funcall answer (list :asked (romacs-agent-id session))))
      (romacs-agent--ask-harness-usage instance answer))))

(unless romacs-agent--room-watch-function
  (setq romacs-agent--room-watch-function #'romacs-agent--room-watch)
  (when romacs-agent--room-loaded
    (romacs-agent--room-watch romacs-agent--room-initial-delay)))

;;; Asking every account again

(defun romacs-agent--refresh-line (result)
  "RESULT, one account's of `romacs-agent-refresh', as a line."
  (let ((name (car result)) (usage (plist-get (cdr result) :usage)) (models (plist-get (cdr result) :models)))
    (format "%s: %s; %s" (propertize name 'face 'bold)
            (pcase usage
              (`(:report ,report)
               (let ((summary (romacs-agent-usage-summary (romacs-agent-usage-apply nil report 0) (float-time))))
                 (if (plist-get summary :window)
                     (format "usage %d%% (%s)" (round (* 100 (plist-get summary :used))) (plist-get summary :window))
                   "usage checked")))
              (`(:asked ,session) (format "usage asked of session %s" session))
              (`(:error ,why) (format "usage not known: %s" why))
              (_ "no usage to ask"))
            (pcase models
              (`(:models ,rows) (format "%d models" (length rows)))
              (`(:error ,why) (format "models not asked: %s" why))
              (_ "models not asked")))))

(defun romacs-agent--refresh-say (results)
  (message "%s" (if results (mapconcat #'romacs-agent--refresh-line results "\n") "No agent account is enabled")))

;;;###autoload
(defun romacs-agent-refresh (&optional done)
  "Ask every enabled account, now, for its usage (`romacs-agent--ask-usage')
and its models (`romacs-agent-refresh-models'), kept for the pickers.
For a change Romacs has not seen yet: a usage limit reset or lifted, or
a newly released model.

Each harness asks without renewing the account's sign-in (its :usage and
:models-probe): one whose sign-in is due to renew says so, and its next
session renews it.  DONE, when given, is called once every answer is
in, with a list of (NAME :usage OUTCOME :models OUTCOME), an outcome
being (:report EVENT), (:asked SESSION-ID), (:models ROWS), (:error
TEXT), or nil when the harness cannot be asked; interactively, each
account's is said."
  (interactive (list #'romacs-agent--refresh-say))
  (let* ((instances (romacs-agent--enabled-instances))
         (results (mapcar (lambda (i) (list (plist-get i :name) :usage nil :models nil)) instances))
         ;; One for the asking itself: an answer that comes at once ends nothing.
         (pending 1)
         (settle (lambda () (when (and (zerop (cl-decf pending)) done) (funcall done results))))
         (answer (lambda (name key)
                   (cl-incf pending)
                   (let ((once nil))
                     (lambda (outcome)
                       (unless once
                         (setq once t)
                         (setf (plist-get (cdr (assoc name results)) key) outcome)
                         (funcall settle)))))))
    (when (called-interactively-p 'interactive)
      (message "Asking %d agent accounts..." (length instances)))
    (dolist (instance instances)
      (let ((name (plist-get instance :name)))
        (romacs-agent--ask-usage instance (funcall answer name :usage))
        (romacs-agent--refresh-models-one instance (funcall answer name :models))))
    (funcall settle)
    results))

;;; Moving to another account

(defun romacs-agent-move-on (session &optional why)
  "Move SESSION, its conversation as is, to the next account of its pool
with room (`romacs-agent-alternatives'), from its next turn on, journaling
the move and WHY (default: asked).  Once it takes effect, a session whose
last turn stopped at its limit is told to go on there.  Return the
account; with none, a `user-error' saying when the first resets."
  (let* ((harness (romacs-agent-harness session))
         (target (or (plist-get (cl-find-if (lambda (a) (plist-get a :lossless)) (romacs-agent-alternatives session))
                                :provider)
                     (let ((resets (romacs-agent--earliest-reset harness)))
                       (user-error "Every %s account is at its limit%s" harness
                                   (if resets (format-time-string ": the first resets at %a %H:%M" resets) "")))))
         (from (romacs-agent-provider session))
         (room (romacs-agent-room-of from))
         (wanted (romacs-agent--wanted session)))
    ;; The same move asked again while it is pending: nothing new.
    (unless (equal (plist-get wanted :provider) target)
      (romacs-agent--note session (romacs-mcp--object "type" "handoff" "from" from "to" target "why" (or why "asked")
                                                      "window" (or (plist-get room :window) :null)
                                                      "resets" (or (plist-get room :resets) :null)))
      (romacs-agent-select session (plist-get wanted :model) (plist-get wanted :effort) target))
    target))

;;; Sessions waiting for an account's limit to reset

(defvar romacs-agent-tools--resumes (make-hash-table :test #'eq :weakness 'key)
  "Each session waiting to resume to (TIME . TIMER).")

(defun romacs-agent-resume-time (session)
  "When SESSION resumes by itself at its limit's reset, or nil; for a
session made from its row (`romacs-agent-index-session'), as the row
says."
  (or (car (gethash session romacs-agent-tools--resumes))
      (plist-get (romacs-agent-options session) :resume-at)))

(defun romacs-agent-tools--put-resume (session pending)
  "Make PENDING, (TIME . TIMER) or nil for none, SESSION's resume at its
limit's reset (`romacs-agent-tools--resumes'): its summary's
`romacs-agent-resume-time' follows."
  (if pending (puthash session pending romacs-agent-tools--resumes) (remhash session romacs-agent-tools--resumes))
  (romacs-agent--summary-stale (romacs-agent-id session)))

(provide 'romacs-agent-pools)
;;; romacs-agent-pools.el ends here
