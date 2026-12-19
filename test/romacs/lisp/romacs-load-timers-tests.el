;;; romacs-load-timers-tests.el --- Loading a library starts no timer  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; A library's load defines; what it serves starts in the command, mode
;; or option that starts it.  The server's and the agents' watch's loads
;; (help completion once loaded them by prefix) armed timers through
;; what they require: an MCP tools-changed notice with no client to tell,
;; and the idle-compaction tick of an option that is off.

;;; Code:

(require 'ert)
(require 'cl-lib)

(defvar romacs-mcp--peers)
(defvar romacs-mcp--tools-telling)
(defvar romacs-agent-idle--timer)

(defun romacs-load-timers-tests--all ()
  "Every timer armed now."
  (append timer-list timer-idle-list))

(defun romacs-load-timers-tests--new (thunk)
  "The timers THUNK arms."
  (let ((before (romacs-load-timers-tests--all)))
    (funcall thunk)
    (cl-set-difference (romacs-load-timers-tests--all) before)))

(defconst romacs-load-timers-tests--first-loads
  (mapcar (lambda (feature)
            (list feature (featurep feature) (romacs-load-timers-tests--new (lambda () (require feature)))))
          '(romacs-server romacs-agent-watch))
  "Each library, whether it was loaded before, and the timers its first
load armed: measured as this file loads, before any test loads more.")

(ert-deftest romacs-load-timers-server-and-watch-arm-none ()
  (should (equal romacs-load-timers-tests--first-loads '((romacs-server nil nil) (romacs-agent-watch nil nil))))
  ;; Again over what they require, with no notice pending to hide one.
  (dolist (feature '(romacs-server romacs-agent-watch))
    (let ((romacs-mcp--tools-telling nil))
      (should-not (romacs-load-timers-tests--new (lambda () (load (symbol-name feature) nil t)))))))

(ert-deftest romacs-load-timers-a-client-is-told-the-tools-changed ()
  (require 'romacs-mcp)
  (let ((romacs-mcp--peers (list 'peer)) (romacs-mcp--tools-telling nil))
    (let ((new (romacs-load-timers-tests--new
                (lambda () (romacs-mcp-register-tool "romacs_load_timers_test" "A test." (romacs-mcp--schema nil nil) #'ignore)))))
      (unwind-protect (should (equal (mapcar #'timer--function new) '(romacs-mcp--tell-tools-changed)))
        (mapc #'cancel-timer new)
        (setq romacs-mcp-tools (cl-remove "romacs_load_timers_test" romacs-mcp-tools :key #'car :test #'equal))))))

(ert-deftest romacs-load-timers-idle-compaction-ticks-while-on ()
  (require 'romacs-agent-idle)
  (should-not romacs-agent-idle--timer)
  ;; Off, a reload starts nothing either.
  (should-not (romacs-load-timers-tests--new (lambda () (load "romacs-agent-idle" nil t))))
  (unwind-protect
      (progn
        ;; A plain `setq' after the load starts and stops it, as `setopt' does.
        (setq romacs-agent-idle-compaction t)
        (should (memq romacs-agent-idle--timer timer-list))
        (setq romacs-agent-idle-compaction nil)
        (should-not romacs-agent-idle--timer)
        (setopt romacs-agent-idle-compaction t)
        (should (memq romacs-agent-idle--timer timer-list))
        (setopt romacs-agent-idle-compaction nil)
        (should-not romacs-agent-idle--timer)
        ;; A buffer-local binding is not the option.
        (with-temp-buffer (setq-local romacs-agent-idle-compaction t))
        (should-not romacs-agent-idle--timer))
    (setq romacs-agent-idle-compaction nil)))

;;; romacs-load-timers-tests.el ends here
