;;; romacs-agent-headless.el --- The agents service with no frame  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; The headless agents service (doc/agent-protocol.org, Transports): a
;; batch Romacs that serves this machine's agent sessions and nothing
;; else, for a machine no editor runs them on.
;;
;;   romacs-vm-gui --batch -l romacs-agent-headless -f romacs-agent-headless-run
;;
;; `romacs-relay stdio' starts it so, as the user unit
;; `romacs-agents-service', when nothing answers at the service's socket.
;; A batch start reads no init file, so it takes the GUI's steps first
;; (saved settings, packages, the init): the service runs the user's
;; approval policy, providers and options, as their editor would.

;;; Code:

(require 'romacs-agent)
(require 'romacs-agent-service)
;; A session's remote file names, which the editor's bundled autoloads
;; register and a batch start does not: a session's remote working
;; directory is then its own project, not one gone.
(require 'romacs-remote)

(defconst romacs-agent-headless--wait 1
  "Seconds one wait for input lasts before the loop waits again.")

(require 'romacs-init-load)

(defconst romacs-agent-headless--failure-most 4096
  "The most characters of what failed that hello tells: a welcome stays
far below the protocol's message limit.")

(defun romacs-agent-headless--failed (what said)
  "Say that WHAT failed, SAID why, on stderr and to every client of the
service (`romacs-agent-service-init-failure', cut to
`romacs-agent-headless--failure-most' characters)."
  (let* ((line (format "%s: %s" what said))
         (all (if romacs-agent-service-init-failure (concat romacs-agent-service-init-failure "\n" line) line)))
    (message "romacs-agent-headless: %s" line)
    (setq romacs-agent-service-init-failure
          (substring all 0 (min (length all) romacs-agent-headless--failure-most)))))

;;;###autoload
(defun romacs-agent-headless-run ()
  "Serve this machine's agent sessions with no frame, until killed.
Load the user's init files (`romacs-init-load-for-batch'), start
the agents service on its sockets unless the init did
\(`romacs-agent-service-start'), restore the recorded sessions a turn at
a time, attaching to each whose host runs (`romacs-agent-restore-soon';
a failure is reported and serving goes on), then wait for input forever,
so that connections, hosts and timers are served.  A socket a kill left
is replaced as stale at the next start."
  (romacs-init-load-for-batch #'romacs-agent-headless--failed)
  (unless romacs-agent-service--listeners
    (romacs-agent-service-start))
  (message "romacs-agent-headless: serving %s" (romacs-agent-service-socket))
  ;; A restore that fails is reported; the service goes on serving.
  (with-demoted-errors "romacs-agent-headless: restoring the sessions: %S" (romacs-agent-restore-soon))
  (while t (accept-process-output nil romacs-agent-headless--wait)))

(provide 'romacs-agent-headless)
;;; romacs-agent-headless.el ends here
