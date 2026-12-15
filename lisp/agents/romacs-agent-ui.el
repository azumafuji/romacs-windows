;;; romacs-agent-ui.el --- Connect agent sessions to chats and the board -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Install the session hooks and global prefix map.  Chat headers live in
;; romacs-agent-log-header.el and worker updates in romacs-agent-workers.el.

;;; Code:
(require 'romacs-truncate)
(require 'romacs-ui-faces)
(require 'cl-lib)
(require 'romacs-agent-session)
(require 'romacs-agent-summary)
(require 'romacs-agent-status)
(require 'romacs-agent-workers)
(require 'romacs-agent-glyphs)
(require 'romacs-agent-ui-marks)
(require 'romacs-key-hint)
(require 'romacs-agent-rows)
(require 'romacs-agent-ask)
(require 'romacs-markdown)
(require 'romacs-agent-log)
(require 'romacs-agent-log-queue)
(require 'romacs-agent-menu)

;;;###autoload
(defvar romacs-agents-map
  (let ((map (make-sparse-keymap)))
    (define-key map "n" #'romacs-agent-start)
    (define-key map "b" #'romacs-agent-switch)
    (define-key map "B" #'romacs-agent-switch-all)
    (define-key map "a" #'romacs-agents)
    map)
  "Global prefix map for starting and finding agent sessions.
\\{romacs-agents-map}")

;; Global, so under C-x (C-c C-<key> is a major mode's).  Its keys are plain
;; letters: gud's and edebug's under C-x C-a are control keys, and the
;; prefix maps merge.
;;;###autoload (define-key ctl-x-map "\C-a" romacs-agents-map)
;; gud binds its own global map on C-x C-a as it loads: the agents' map
;; goes under it, gud's keys first (LISP-GUD-PREFIX).
;;;###autoload (with-eval-after-load 'gud (unless (keymap-parent gud-global-map) (set-keymap-parent gud-global-map romacs-agents-map)))

(declare-function romacs-agents "romacs-agent-board" ())
(declare-function romacs-agent-switch "romacs-agent-switch" (&optional all))
(declare-function romacs-agent-switch-all "romacs-agent-switch" ())

;;; Faces

(defface romacs-agent-prompt '((t :inherit highlight :extend t))
  "A user's prompt in a chat: a band across the window, so what the user
said stands apart from what agents and sessions said.")
(defface romacs-agent-note '((t :inherit romacs-agent-dim :slant italic))
  "A note of what happened to the session (a compaction, a model switch, a
fork), said by no one: the quietest row.")
(defface romacs-agent-rule '((t :inherit romacs-ui-rule))
  "The rule closing a turn and above the composer: the kit's rule colour.")
;; `romacs-agent-dim' (`romacs-agent-ui-marks') derived with the chat's
;; other dim faces, now they are defined.
(romacs-agent-log--derive)
(defface romacs-agent-section '((t :inherit font-lock-function-name-face :weight bold))
  "A project heading on the home page.")
(defface romacs-agent-link '((t :inherit link))
  "Face of a link to a delegated task's thread.")
(defface romacs-agent-unread '((t :weight bold))
  "A session whose last turn ended since its chat was shown.")

;;; Session hooks

(require 'keymap-popup)
(require 'romacs-agent-diff)
(require 'romacs-agent-rollback)
(require 'romacs-agent-renew)
(require 'romacs-agent-handoff)
(require 'romacs-agent-idle)

(add-hook 'romacs-agent-loaded-functions #'romacs-agent-ui--restore-workers)
(add-hook 'romacs-agent-event-functions #'romacs-agent-ui--on-event)
(add-hook 'romacs-agent-caught-up-functions #'romacs-agent-ui--caught-up)
(add-hook 'romacs-agent-replay-aborted-functions #'romacs-agent-ui--caught-up)
(add-hook 'romacs-agent-event-functions #'romacs-agent-ui--reparented)
(add-hook 'romacs-agent-restored-hook #'romacs-agent-ui--batch)

(defun romacs-agent-ui--models-reported (instance)
  "Refresh the default effort in chats of INSTANCE."
  (let ((provider (plist-get instance :name)))
    (dolist (buffer (buffer-list))
      (when-let* ((session (buffer-local-value 'romacs-agent-log--session buffer))
                  ((equal (romacs-agent-provider session) provider)))
        (with-current-buffer buffer
          (setq romacs-agent-ui--header-default-effort nil)
          (romacs-agent-log--header-show))))))

(add-hook 'romacs-agent-models-changed-functions #'romacs-agent-ui--models-reported)

(add-hook 'after-setting-font-hook #'romacs-agent-ui--glyphs-changed)
(add-hook 'romacs-agent-glyph-alist-changed-hook #'romacs-agent-ui--glyphs-changed)

;;; Words rows share

(defun romacs-agent-ui--ago (time)
  "How long ago TIME was, compactly."
  (if (not (numberp time)) ""
    (let ((seconds (max 0 (- (float-time) time))))
      (cond ((< seconds 60) "now")
            ((< seconds 3600) (format "%dm" (/ seconds 60)))
            ((< seconds 86400) (format "%dh" (/ seconds 3600)))
            (t (format "%dd" (/ seconds 86400)))))))

;; Loaded into a running session, its open chats' headers are this file's:
;; an older version's form names functions this one has changed.
(romacs-agent-ui--headers-remake)

(provide 'romacs-agent-ui)
;;; romacs-agent-ui.el ends here
