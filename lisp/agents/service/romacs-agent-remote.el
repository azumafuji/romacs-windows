;;; romacs-agent-remote.el --- Another machine's agent sessions, through its service  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Each remote machine is a chat and board source.  Its session mirrors
;; live here by machine and id, separate from `romacs-agent--sessions'.
;; The service supplies their rows, history and live events.
;;
;; `romacs-agent-remote-connection' connects and reconnects each machine.
;; `romacs-agent-client' follows its sessions (doc/agent-protocol.org).
;; `romacs-agent-remote-commands' sends drafts, interrupts and answers.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'romacs-agent)
(require 'romacs-agent-client)
(require 'romacs-agent-log)
(require 'romacs-agent-board)
(require 'romacs-agent-wire)
(require 'romacs-agent-remote-connection)
(require 'romacs-agent-remote-commands)

;;; Mirrors

(defun romacs-agent-remote--mirror (source row)
  "SOURCE's session of ROW, a row the service sent, made or brought up to
date from it: the same record for its id each time."
  (let* ((id (gethash "id" row))
         (sessions (romacs-agent-remote-sessions source))
         (session (or (gethash id sessions) (puthash id (romacs-agent--make :id id) sessions))))
    (cl-flet ((field (key) (romacs-agent--value (gethash key row))))
      (let ((harness (when-let* ((name (field "harness"))) (intern name))))
        (unless (eq harness (romacs-agent-harness session))
          (setf (romacs-agent-harness session) harness
                (romacs-agent-driver session) nil)))
      (setf (romacs-agent-title session) (field "title")
            (romacs-agent-cwd session) (field "cwd")
            (romacs-agent-provider session) (field "provider")
            (romacs-agent-model session) (field "model")
            (romacs-agent-options session) (append (when-let* ((parent (field "parent"))) (list :parent parent))
                                                   (when-let* ((effort (field "effort"))) (list :effort effort)))
            (romacs-agent-state session) (intern (or (field "state") "detached"))
            (romacs-agent-last-time session) (field "last_time")
            (romacs-agent-cost session) (field "cost")
            (romacs-agent-context-used session) (field "context_used")
            (romacs-agent-context-window session) (field "context_window")
            (romacs-agent-activity session) (field "activity")
            (romacs-agent-turn-start session) (field "turn_start")
            (romacs-agent-input-seq session) (field "input_seq")
            (romacs-agent-done-seq session) (or (field "done_seq") 0)
            (romacs-agent-seen-seq session) (field "seen_seq")
            (romacs-agent-settled-seq session) (field "settled_seq")
            (romacs-agent-failed session) (or (eq (gethash "failed" row) t) (equal (gethash "key" row) "failed"))))
    session))

;;; The chat

(defvar-local romacs-agent-remote--earlier nil
  "While the chat's earlier turns are read, the read's own token: (END),
END where the chat began when they were asked for.")

(defun romacs-agent-remote--chat (source id)
  "The chat of SOURCE's session ID, when it has one."
  (when-let* ((buffer (gethash id (romacs-agent-remote-chats source))) ((buffer-live-p buffer)))
    buffer))

(defun romacs-agent-remote--draw-unit (session unit &optional source)
  "Draw UNIT from the service.  SOURCE is `live', `snapshot', or nil for history."
  (let ((seq (gethash "seq" unit)))
    (when (or (not (eq source 'live)) (> seq romacs-agent-log--seq))
      (if (eq (gethash "oversize" unit) t)
          (romacs-agent-log--writing (romacs-agent-log--note nil "a record too large to send"))
        (dolist (event (romacs-agent-wire-decode-unit (gethash "events" unit)))
          (when source (romacs-agent-ui-track-workers session event))
          (if (eq source 'live) (romacs-agent-log--draw-live session event) (romacs-agent-log-draw session event))))
      (setq romacs-agent-log--seq (max romacs-agent-log--seq seq)))))

(defun romacs-agent-remote--drawn (session units from)
  "Draw SESSION afresh: UNITS, beginning at seq FROM (nil, its start)."
  (romacs-agent-log--clear)
  (romacs-agent-ui-reset-workers session)
  (setq romacs-agent-log--from from romacs-agent-remote--earlier nil)
  (when from
    (romacs-agent-log--writing (save-excursion (goto-char (point-min)) (insert (romacs-agent-log--earlier-line from)))))
  ;; What streams at its end goes on streaming: the live units that
  ;; follow may carry on its message.
  (let ((romacs-agent-log--closes-deferred t))
    (dolist (unit units) (romacs-agent-remote--draw-unit session unit 'snapshot)))
  (romacs-agent-log--sync-asks session)
  (romacs-agent-log--separator t)
  (romacs-agent-log--header-show))

(defvar-local romacs-agent-remote--workers nil
  "What the chat's session's service said last of the work its harness
runs, its row's `workers': {seq, running}; nil before a row says it.")

(defun romacs-agent-remote--note-workers (row)
  "Keep ROW's `workers' (`romacs-agent-remote--workers'), unless a row
already told of a later record."
  (let ((workers (gethash "workers" row)))
    (when (and (hash-table-p workers) (integerp (gethash "seq" workers))
               (not (and romacs-agent-remote--workers
                         (< (gethash "seq" workers) (gethash "seq" romacs-agent-remote--workers)))))
      (setq romacs-agent-remote--workers workers))))

(defun romacs-agent-remote--reconcile (session)
  "End SESSION's workers its service no longer runs
\(`romacs-agent-remote--workers'): a stop, a reap or another harness
there ended them, which no record it sends says.  Only those started by
the record its row read them at: units held, or drawn since, are
checked against it each time they are drawn."
  (when-let* ((workers romacs-agent-remote--workers))
    (romacs-agent-ui-end-workers-but session (gethash "seq" workers) (append (gethash "running" workers) nil))))

(defun romacs-agent-remote--followed (client id notice)
  "What came of following session ID on CLIENT, in its chat and board."
  (when-let* ((source (romacs-agent-remote--of client)))
    (pcase notice
      (`(row ,row) (romacs-agent-remote--mirror source row))
      (`(pending ,requests) (romacs-agent-remote--waits source id requests)))
    (when-let* ((buffer (romacs-agent-remote--chat source id)))
      (with-current-buffer buffer
        (let ((session romacs-agent-log--session))
          (pcase notice
            (`(drawn ,units ,from)
             (romacs-agent-remote--drawn session units from)
             (romacs-agent-remote--reconcile session))
            (`(more ,units)
             (dolist (unit units) (romacs-agent-remote--draw-unit session unit 'live))
             (romacs-agent-remote--reconcile session))
            (`(row ,row)
             (romacs-agent-remote--note-workers row)
             (romacs-agent-remote--reconcile session)
             (romacs-agent-log--separator) (romacs-agent-log--header-show))
            (`(pending ,_)
             (when (eq romacs-agent-log--filled t) (romacs-agent-log--sync-asks session))
             (romacs-agent-log--separator))
            (`(failed ,error)
             (setq romacs-agent-remote--earlier nil)
             (romacs-agent-log--writing
               (romacs-agent-log--note nil (format "not followed: %s" (gethash "message" error)))))
            ('(ended)
             (romacs-agent-log--writing
               (romacs-agent-log--note nil (substitute-command-keys
                                            "the connection ended: connecting again"))))))))))

(add-hook 'romacs-agent-client-follow-functions #'romacs-agent-remote--followed)

(cl-defmethod romacs-agent-log-source-fill ((source romacs-agent-remote) session)
  "Follow SESSION on SOURCE's service, drawing events as they arrive."
  (romacs-agent-client-follow (romacs-agent-remote-client source) (romacs-agent-id session)
                              romacs-agent-log-turns romacs-agent-log-records))

(cl-defmethod romacs-agent-log-source-close ((source romacs-agent-remote) id)
  "Stop following session ID on SOURCE's service."
  (when-let* ((client (romacs-agent-remote-client source)))
    (romacs-agent-client-unfollow client id)))

(cl-defmethod romacs-agent-log-source-earlier ((source romacs-agent-remote) session)
  "Draw SESSION's turns before those the chat shows, read from its service:
once, through the chat's own source, and only while the chat still
begins where it did; its history gone, the chat is drawn afresh."
  (let* ((end romacs-agent-log--from) (buffer (current-buffer)) (id (romacs-agent-id session))
         (client (romacs-agent-remote-client source)) (token (list end)) (sent nil))
    (unless end (user-error "This chat shows the session from its start"))
    (when romacs-agent-remote--earlier (user-error "Its earlier turns are being read"))
    (unless (and client (romacs-agent-client-live-p client))
      (user-error (substitute-command-keys "Not connected: \\[romacs-agents-remote] connects")))
    (setq romacs-agent-remote--earlier token)
    ;; Its token is let go of however this exits, a quit too, until the
    ;; read is sent: then its reply's.
    (unwind-protect
        (setq sent (romacs-agent-client-earlier
                    client id (1- end) romacs-agent-log-turns romacs-agent-log-records
                    (lambda (result) (romacs-agent-remote--earlier-read buffer source client session token result))))
      (unless sent (when (eq romacs-agent-remote--earlier token) (setq romacs-agent-remote--earlier nil))))
    (unless sent (user-error "This chat is not followed: open it again"))))

(defun romacs-agent-remote--earlier-read (buffer source client session token result)
  "RESULT, of the earlier turns BUFFER's read TOKEN asked for, drawn while
TOKEN is still its read, its chat beginning where it did and SOURCE's
client still CLIENT."
  (when (and (buffer-live-p buffer) (eq (buffer-local-value 'romacs-agent-remote--earlier buffer) token))
    (with-current-buffer buffer
      (let ((current (and (eql (car token) romacs-agent-log--from) (eq client (romacs-agent-remote-client source)))))
        (setq romacs-agent-remote--earlier nil)
        (pcase result
          (`(error ,error) (message "Earlier turns not read: %s" (gethash "message" error)))
          ('(reset) (when current (romacs-agent-client-open client (romacs-agent-id session))))
          (`(,units ,from)
           (when current
             (romacs-agent-log--draw-above
              session from (lambda () (dolist (unit units) (romacs-agent-remote--draw-unit session unit)))))))))))

(defun romacs-agent-remote--waits (source id requests)
  "SOURCE's session ID waits on REQUESTS, a table of handle id to request:
its mirror's approvals, each the approval event that asks it."
  (when-let* ((session (gethash id (romacs-agent-remote-sessions source))))
    (let ((approvals (make-hash-table :test #'equal)))
      (maphash (lambda (handle request)
                 (puthash handle (append (list :type 'approval) (romacs-agent-wire--asked request)) approvals))
               requests)
      (setf (romacs-agent-approvals session) approvals)
      (romacs-agent--summary-stale id))))

(cl-defmethod romacs-agent-log-source-request-event ((_source romacs-agent-remote) _session _id request)
  "REQUEST, of a mirror's approvals, is its approval event."
  request)

(cl-defmethod romacs-agent-log-source-answers-p ((_source romacs-agent-remote) _session event)
  "Whether the policy of the editor serving EVENT answers it, as it said."
  (eq (plist-get event :policy) t))

(cl-defmethod romacs-agent-log-source-chats ((source romacs-agent-remote))
  (romacs-agent-remote-chats source))

(cl-defmethod romacs-agent-log-source-approvals ((_source romacs-agent-remote) session)
  (romacs-agent-approvals session))

(cl-defmethod romacs-agent-log-source-seen ((_source romacs-agent-remote) _session)
  nil)

;;; The board

(defun romacs-agent-remote--rows (source)
  "The rows SOURCE's service lists, by id: none until it is connected."
  (if-let* ((client (romacs-agent-remote-client source))) (romacs-agent-client-rows client)
    (make-hash-table :test #'equal)))

(cl-defmethod romacs-agent-summary--entries ((source romacs-agent-remote) id)
  "SOURCE's service's row of ID, or each row it lists, stamping its
summary: a row changed comes as a new one.  Its record is its mirror;
its key is the service's, whatever its parent here."
  (let ((rows (romacs-agent-remote--rows source)))
    (cl-flet ((entry (row) (cl-list* (gethash "id" row) row nil (lambda () (romacs-agent-remote--mirror source row)))))
      (if id
          (and-let* ((row (gethash id rows))) (list (entry row)))
        (let ((entries nil))
          (maphash (lambda (_ row) (push (entry row) entries)) rows)
          entries)))))

(cl-defmethod romacs-agent-summary--key ((source romacs-agent-remote) session _known)
  "The key SOURCE's service made for SESSION: drawn, never derived here."
  (let ((key (gethash "key" (gethash (romacs-agent-id session) (romacs-agent-remote--rows source)))))
    (if (stringp key) (intern key) 'idle)))

(cl-defmethod romacs-agent-board-source-live ((source romacs-agent-remote) id)
  "The mirror of SOURCE's session ID, while its service lists it."
  (when-let* ((row (gethash id (romacs-agent-remote--rows source))))
    (romacs-agent-remote--mirror source row)))

(cl-defmethod romacs-agent-board-source-machine ((source romacs-agent-remote))
  (romacs-agent-remote-name source))

(cl-defmethod romacs-agent-board-source-new ((source romacs-agent-remote) cwd)
  "Start a session on SOURCE's machine: its project read among those its
service listed, CWD offered, its provider among its instances, its first
prompt; its chat shown once the service lists it."
  (romacs-agent-remote--live-client source)
  (let* ((projects (mapcar (lambda (p) (gethash "cwd" p)) (romacs-agent-remote-projects source)))
         (providers (mapcar (lambda (p) (gethash "name" p)) (romacs-agent-remote-providers source)))
         (project (completing-read (format "Project on %s: " (romacs-agent-remote-name source)) projects nil nil
                                   (and cwd (directory-file-name cwd))))
         ;; Nothing chosen: the far machine's own default.
         (provider (and (cdr providers)
                        (romacs-agent-remote--choice
                         (romacs-agent--read-ordered "Provider (RET: its default): " providers nil nil t))))
         (model (romacs-agent-remote--read-model source provider)))
    ;; A path on the other machine, as typed: nothing of it is read here.
    (unless (and (string-prefix-p "/" project) (not (string-match-p "\\`/[^/:]+:" project)))
      (user-error "A project on %s is an absolute path there: %s" (romacs-agent-remote-name source) project))
    (romacs-agent-remote--lists source)
    (romacs-agent-client-command
     (romacs-agent-remote-client source) "agents/start"
     (romacs-agent-rpc-object "cwd" project "provider" (or provider :null) "model" (or model :null))
     (lambda (result error)
       (if error (message "Not started: %s" (gethash "message" error))
         (romacs-agent-remote--show-when-listed source (gethash "id" result) (+ (float-time) 10)))))))

(defun romacs-agent-remote--read-model (source provider)
  "A model of PROVIDER's, as SOURCE's service listed them, read when it
lists any; nil, nothing chosen or no PROVIDER, leaves the choice to the
instance there."
  (let* ((row (cl-find provider (romacs-agent-remote-providers source)
                       :key (lambda (p) (gethash "name" p)) :test #'equal))
         (models (and row (mapcar (lambda (m) (gethash "id" m)) (gethash "models" row)))))
    (when models
      (romacs-agent-remote--choice (romacs-agent--read-ordered "Model (RET: its default): " models nil nil t)))))

(defun romacs-agent-remote--choice (answer)
  "ANSWER, read, or nil when nothing was."
  (and (not (string-empty-p answer)) answer))

(defun romacs-agent-remote--show-when-listed (source id deadline)
  "Show the chat of SOURCE's session ID once its service lists it, until DEADLINE."
  (cond ((not (romacs-agent-remote--kept-p source)))
        ((gethash id (romacs-agent-remote--rows source))
         (romacs-agent-display (romacs-agent-remote-chat id source)))
        ((< (float-time) deadline)
         (run-at-time 0.2 nil #'romacs-agent-remote--show-when-listed source id deadline))
        (t (message "Started %s; not listed yet" id))))

;;; Commands and startup

;;;###autoload
(defun romacs-agent-machines-start ()
  "Take part with the other machines of `romacs-agent-machines': serve
this editor's sessions to them (`romacs-agent-service-start'), and
connect to each of them in the background, each connection made again
when it ends."
  (interactive)
  (when (romacs-agent-machines-other)
    (require 'romacs-agent-service)
    (unless romacs-agent-service--listeners
      (condition-case err (romacs-agent-service-start)
        (error (message "Agents: not served to the other machines: %s" (error-message-string err)))))
    (dolist (entry (romacs-agent-machines-other))
      (romacs-agent-remote-source (car entry)))))

;;;###autoload
(progn
  (defun romacs-agent--machines-at-startup ()
    "At GUI startup, take part with the other machines of
`romacs-agent-machines' when it names any (`romacs-agent-machines-start')."
    (when (and (not noninteractive) (bound-and-true-p romacs-agent-machines))
      (run-at-time 0 nil (lambda ()
                           (require 'romacs-agent-remote)
                           (romacs-agent-machines-start)))))

  (add-hook 'after-init-hook #'romacs-agent--machines-at-startup))

(defun romacs-agent-remote--read-host ()
  "A machine's name of `romacs-agent-machines', read when there are
several, the board's own offered first."
  (let ((names (mapcar #'car (romacs-agent-remote--hosts))))
    (cond ((null names) (user-error "No other machine named: set `romacs-agent-machines'"))
          ((null (cdr names)) (car names))
          (t (completing-read "Agents on: " names nil t nil nil
                              (and romacs-agent-remote--source (romacs-agent-remote-name romacs-agent-remote--source)))))))

(defun romacs-agents-remote (host)
  "Show the agent board of HOST, a machine of `romacs-agent-remote-hosts',
read when there are several: its sessions, drawn from its agents
service, connected unless it is.  Machines connected before stay so."
  (interactive (list (romacs-agent-remote--read-host)))
  (let ((source (romacs-agent-remote-source host)))
    (setq romacs-agent-remote--source source romacs-agent-board-source source))
  (romacs-agents))

(defun romacs-agent-remote-chat (id &optional source)
  "The chat of session ID of SOURCE, another machine (the one the board
shows by default), drawn from its service."
  (let* ((source (or source romacs-agent-remote--source))
         (client (romacs-agent-remote--live-client source))
         (row (or (gethash id (romacs-agent-client-rows client)) (user-error "No session %s there" id))))
    (romacs-agent-log-chat (romacs-agent-remote--mirror source row) nil source)))

(provide 'romacs-agent-remote)
;;; romacs-agent-remote.el ends here
