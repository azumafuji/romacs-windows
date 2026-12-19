;;; romacs-agent.el --- Agent sessions that outlive the editor -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Entry point for sessions, views and tools. Start a session in
;; `romacs-agent-session' and follow its supervisor in `romacs-agent-launch'
;; and `romacs-agent-attach'. Each supervisor owns its harness's stdio.
;; After an editor restart, the new editor can reconnect to the supervisor.
;; It reads records from a journal or from the supervisor's in-memory ring.
;;
;; The harness driver decodes a record. `romacs-agent--raise' updates the
;; session before running `romacs-agent-event-functions'. The chat renders
;; these events and `romacs-agent-actions' handles approvals according to
;; the user's policy. The MCP relay keeps tool calls across reconnects.
;; See doc/agent-protocol.org for delivery and recovery.

;;; Code:
(require 'cl-lib)
(require 'json)
(require 'romacs-mcp)
(require 'romacs-agent-record)
(require 'romacs-agent-driver)
(require 'romacs-agent-usage)
(require 'romacs-agent-core)
(require 'romacs-agent-drivers)
(require 'romacs-agent-providers)
(require 'romacs-agent-transport)
(require 'romacs-agent-journal)
(require 'romacs-agent-events)
(require 'romacs-agent-relay)
(require 'romacs-agent-state)
(require 'romacs-agent-attach)
(require 'romacs-agent-launch)
(require 'romacs-agent-queue)
(require 'romacs-agent-selection)

;; Reloading the entry point over an image with the old session layout
;; must also discard its field accessor, even when the journal is loaded.
(function-put 'romacs-agent-stopped 'compiler-macro nil)

;;; Startup probes

;; Keep startup's probe available without loading this library.
;;;###autoload
(progn
  (defun romacs-agent--restore-at-startup ()
    "Schedule a restore at GUI startup when supervisors or obligations exist.
A probe that signals (Windows has no user number for the runtime
directory) is shown in the `error' face, and startup goes on."
    (unless noninteractive
      (condition-case err
          (let ((root (romacs-agent--runtime-root)) (marks (romacs-agent--marks-dir)))
            (when (or (and (file-directory-p root) (file-expand-wildcards (concat root "*/host.sock")))
                      (and (file-directory-p marks) (romacs-agent--mark-files marks 1)))
              (run-at-time 0 nil (lambda () (require 'romacs-agent) (romacs-agent-restore-soon)))))
        ((debug error) (message "%s" (propertize (format "Agent sessions are not restored: %s" (error-message-string err))
                                         'face 'error))))))

  (add-hook 'after-init-hook #'romacs-agent--restore-at-startup))

;;; Attaching a relay

(defun romacs-agent--ensure-attached (id)
  "Attach session ID to its supervisor if available.
Return non-nil if there is an attachment connection after the attempt."
  (when-let* ((session (romacs-agent-loaded id)))
    (and (not (romacs-agent-cancelled session))
         (file-exists-p (romacs-agent-host-socket session))
         (processp (romacs-agent--attach session 0)))))

(autoload 'romacs-agent-settle--written "romacs-agent-settle")
(autoload 'romacs-agent-tools--settle "romacs-agent-settle")
;; Record delivery before a written prompt changes the session's settle grant.
(add-hook 'romacs-agent-dequeued-functions #'romacs-agent-settle--written 1)

(romacs-mcp-register-tool
 "romacs_settle"
 "Only when the user ends a chat message with /settle on its own line, call once the task is complete, \
just before your final reply. Schedules your own root chat to close after that reply is recorded. \
Pending work, a new message or a failed turn keeps it open. Recoverable from the board."
 (romacs-mcp--schema '(("instance" . "string")) nil)
 #'romacs-agent-tools--settle)

(romacs-mcp-register-method
 "romacs/hello"
 (lambda (peer params)
   (let ((id (gethash "session" params)))
     (process-put peer 'romacs-agent-session id)
     ;; Its incarnation: a resumed harness's relay numbers its calls anew.
     (process-put peer 'romacs-agent-relay (gethash "relay" params))
     (when-let* ((session (romacs-agent-get id)))
       (romacs-mcp-own-peer peer)
       ;; A session another process is attached to: its relay belongs
       ;; there, through its route, and retries until the route leads there.
       (unless (process-live-p (romacs-agent-connection session))
         (when (romacs-agent--ensure-attached id)
           (run-at-time 0 nil (lambda () (when (memq peer romacs-mcp--peers) (romacs-mcp--close peer))))))))
   (romacs-mcp--object)))

(require 'romacs-agent-submit)
(require 'romacs-agent-pools)
(require 'romacs-agent-kept)
(require 'romacs-agent-fold)
(require 'romacs-agent-session)
(require 'romacs-agent-cooperative)

(require 'romacs-agent-ui)
(require 'romacs-agent-tools)
(require 'romacs-agent-limits-view)
(require 'romacs-agent-watch)

(provide 'romacs-agent)
;;; romacs-agent.el ends here
