;;; romacs-agent.el --- Agent sessions that outlive the editor -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; An agent session is a harness (Claude Code's stream-json CLI, or Codex's
;; JSON-RPC `codex app-server') run by its own supervisor, `romacs-agent-host', which owns the harness's stdio and
;; journals every line under $XDG_STATE_HOME/romacs/agents/ID/.  The
;; supervisor is nobody's child (a transient user unit), so the harness
;; and its turn survive a closed window, a server stop and a new build: the
;; next server attaches to the supervisor's socket and replays the journal.
;; The harness reaches Romacs's tools through `romacs-mcp --reconnect', which
;; keeps the harness's MCP session across server restarts.
;;
;; The harness runs with the user's own configuration and permission mode:
;; Romacs passes none.  When the harness asks the user to approve a tool
;; (Claude Code's `can_use_tool' request, Codex's approval requests), the session raises an `approval' event and
;; writes back exactly what the user answered.
;;
;; Events are plists with a :type (session status delta thinking tool
;; compacted approval done error input exit unknown), the session and the journal
;; :seq; `romacs-agent-event-functions' receive them (romacs-agent-ui.el
;; renders them).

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
    "Schedule a restore at GUI startup when supervisors or obligations exist."
    (unless noninteractive
      (let ((root (romacs-agent--runtime-root)) (marks (romacs-agent--marks-dir)))
        (when (or (and (file-directory-p root) (file-expand-wildcards (concat root "*/host.sock")))
                  (and (file-directory-p marks) (romacs-agent--mark-files marks 1)))
          (run-at-time 0 nil (lambda () (require 'romacs-agent) (romacs-agent-restore-soon)))))))

  (add-hook 'after-init-hook #'romacs-agent--restore-at-startup))

;;; Attaching a relay

(defun romacs-agent--ensure-attached (id)
  "Attach session ID to its supervisor if available.
Return non-nil if there is an attachment connection after the attempt."
  (when-let* ((session (romacs-agent-loaded id)))
    (and (not (romacs-agent-cancelled session))
         (file-exists-p (romacs-agent-host-socket session))
         (processp (romacs-agent--attach session 0)))))

;;; One question

(defvar romacs-agent--asks (make-hash-table :test #'equal)
  "A one-shot session's id to its `romacs-agent-ask' handler.")

(defun romacs-agent-ask (prompt resolve reject &rest options)
  "Ask PROMPT of a one-shot session; call RESOLVE with its reply, or
REJECT with why it has none, once.  OPTIONS: :provider (an instance of
`romacs-agent-providers'), :model and :effort (the instance's and the
harness's own defaults when absent), :cwd (default a private empty
directory, removed after) and :title.  The session stops once its first
turn ends.  Return a function that cancels: it stops the session, and
neither callback runs after it."
  (let* ((own (not (plist-get options :cwd)))
         (cwd (or (plist-get options :cwd) (make-temp-file "romacs-agent-ask-" t)))
         (session nil) (settled nil))
    (cl-flet ((settle (function value)
                (unless settled
                  (setq settled t)
                  (when session
                    (remhash (romacs-agent-id session) romacs-agent--asks)
                    (ignore-errors (romacs-agent-stop session)))
                  (when own (ignore-errors (delete-directory cwd t)))
                  (when function (funcall function value)))))
      (let ((handler (lambda (event)
                       (pcase (plist-get event :type)
                         ('done (if (or (plist-get event :error) (not (stringp (plist-get event :text))))
                                    (settle reject (or (plist-get event :text) "the harness answered nothing"))
                                  (settle resolve (plist-get event :text))))
                         ('exit (settle reject (format "the harness exited (%s) before answering"
                                                       (plist-get event :status))))))))
        (condition-case err
            (romacs-agent-start cwd prompt (or (plist-get options :title) "ask") (plist-get options :provider)
                                (list :model (plist-get options :model) :effort (plist-get options :effort)
                                      :role "ask")
                                ;; Known before it launches: a fast run's end is not missed.
                                (lambda (new)
                                  (setq session new)
                                  (puthash (romacs-agent-id new) handler romacs-agent--asks)))
          (error (settle nil nil) (signal (car err) (cdr err)))))
      (lambda () (settle nil nil)))))

(defun romacs-agent--ask-event (session event)
  "Forward EVENT to SESSION's one-shot `romacs-agent-ask' handler, if any."
  (when-let* ((handler (gethash (romacs-agent-id session) romacs-agent--asks)))
    (funcall handler event)))

(autoload 'romacs-agent-settle--written "romacs-agent-settle")
(autoload 'romacs-agent-tools--settle "romacs-agent-settle")
(add-hook 'romacs-agent-dequeued-functions #'romacs-agent-settle--written)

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
(add-hook 'romacs-agent-event-functions #'romacs-agent--ask-event)
(require 'romacs-agent-pools)
(require 'romacs-agent-kept)
(require 'romacs-agent-fold)
(require 'romacs-agent-session)

(require 'romacs-agent-ui)
(require 'romacs-agent-tools)
(require 'romacs-agent-limits-view)
(require 'romacs-agent-watch)

(provide 'romacs-agent)
;;; romacs-agent.el ends here
