;;; romacs-agent-codex-models.el --- Codex launch options and model probe -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Codex executable resolution (preferring Codex's auto-updated managed
;; app-server binary when using the default bare `codex' command) and
;; `model/list' probing/decoding.

;;; Code:

(require 'cl-lib)
(require 'json)
(require 'romacs-mcp)
(require 'romacs-agent-core)
(require 'romacs-agent-driver)
(require 'romacs-agent-providers)

(defcustom romacs-agent-codex-program "codex"
  "The Codex CLI executable.
When left at the bare \"codex\" name, Romacs prefers Codex's auto-updated
managed binary under `<codex-home>/packages/app-server-daemon/current/bin/codex'
when executable; set an explicit path to pin a specific binary."
  :type 'string :group 'romacs-agent)

(defcustom romacs-agent-codex-arguments nil
  "Further arguments for `codex app-server', passed through untouched, as
`romacs-agent-claude-arguments' are for Claude Code."
  :type '(repeat string) :group 'romacs-agent)

(defcustom romacs-agent-codex-background-compaction t
  "Whether Codex may compact context while a turn keeps working.
This is on by default because a single long turn can pause for minutes
at each of several compactions before Romacs has a chance to renew it.
This experimental Codex feature takes effect when Romacs next launches
the session's app-server.  Set this to nil for foreground compaction.
Explicit provider arguments take precedence."
  :type 'boolean :group 'romacs-agent)

(defun romacs-agent--codex-managed-program (home)
  "Managed Codex app-server executable under HOME, or nil if absent."
  (let ((path (expand-file-name "packages/app-server-daemon/current/bin/codex" home)))
    (when (file-executable-p path) path)))

(defun romacs-agent--codex-program (instance)
  "Executable for Codex INSTANCE.
When `:program' is the bare \"codex\" command and Codex's auto-updated
managed app-server binary exists under its home, return that path so
`app-server' matches the version the Codex CLI delegates to."
  (let ((program (plist-get instance :program)))
    (or (and (equal program "codex")
             (romacs-agent--codex-managed-program
              (romacs-agent--home 'codex (plist-get instance :config-dir))))
        program)))

(defun romacs-agent--codex-initialize (number)
  "Romacs's `initialize' request with id NUMBER."
  (romacs-agent-driver-rpc-request
   "initialize" number
   (romacs-mcp--object "clientInfo" (romacs-mcp--object "name" "romacs" "title" "Romacs" "version" emacs-version)
                       "capabilities" (romacs-mcp--object "experimentalApi" t "requestAttestation" :false
                                                          "optOutNotificationMethods" ["turn/diff/updated"]))))

(defun romacs-agent--codex-models (result)
  "Model rows from Codex `model/list' RESULT: each `(ID . PLIST)' with
`:label', `:default-model', `:efforts' and `:default-effort'."
  (cl-loop for model across (or (romacs-agent--value (gethash "data" result)) [])
           for id = (gethash "model" model)
           for efforts = (romacs-agent--value (gethash "supportedReasoningEfforts" model))
           when (stringp id)
           collect (cons id (list :label (or (romacs-agent--value (gethash "displayName" model)) id)
                                  :default-model (eq (gethash "isDefault" model) t)
                                  :efforts (cl-loop for option across (or efforts [])
                                                    collect (gethash "reasoningEffort" option))
                                  :default-effort (romacs-agent--value (gethash "defaultReasoningEffort" model))))))

(defun romacs-agent--codex-probed-models (line)
  "Decode LINE written by the Codex models probe into `(:models ROWS)',
`(:error TEXT)', or nil."
  (let ((err (romacs-agent-driver-rpc-error line)))
    (pcase (gethash "id" line)
      ("initialize:1" (and err (list :error err)))
      ("model/list:2" (if err (list :error err)
                        (list :models (romacs-agent--codex-models (gethash "result" line))))))))

(defun romacs-agent--codex-models-probe (instance)
  "Build the `:models-probe' spec for Codex INSTANCE: `initialize',
`initialized', and `model/list' against its resolved `app-server' binary."
  (list :argv (append (list (romacs-agent--codex-program instance) "app-server")
                      (plist-get instance :arguments))
        :input (mapconcat (lambda (object) (concat (json-serialize object) "\n"))
                          (list (romacs-agent--codex-initialize 1)
                                (romacs-mcp--object "method" "initialized")
                                (romacs-agent-driver-rpc-request "model/list" 2 (romacs-mcp--object)))
                          "")
        :read #'romacs-agent--codex-probed-models))

(provide 'romacs-agent-codex-models)
;;; romacs-agent-codex-models.el ends here
