;;; romacs-evil-repeat.el --- Keep agent actions out of Evil repeat  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Even when users enable Evil themselves, answering a new request
;; must be explicit.  Also guard keys recorded in a different buffer
;; where, for example, Return inserts a newline instead of sending.

;;; Code:

(require 'evil-common)

(defconst romacs-evil-agent--actions
  '(;; Answers
    romacs-agent-log-allow romacs-agent-log-allow-always romacs-agent-log-deny
    romacs-agent-log-proceed
    ;; Messages and turns
    romacs-agent-log-send romacs-agent-log-steer romacs-agent-log-queue
    romacs-agent-log-interrupt romacs-agent-log-interrupt-and-send
    romacs-agent-composer-send romacs-agent-composer-queue
    romacs-agent-composer-interrupt romacs-agent-composer-interrupt-and-send
    ;; Queued messages
    romacs-agent-log-queue-drop romacs-agent-log-queue-edit romacs-agent-log-queue-put-back
    romacs-agent-log-queue-sooner romacs-agent-log-queue-later
    ;; The session
    romacs-agent-chat-rollback romacs-agent-chat-stop romacs-agent-chat-settle
    romacs-agent-chat-new romacs-agent-chat-fork romacs-agent-chat-renew
    romacs-agent-chat-resume romacs-agent-chat-handoff romacs-agent-chat-next-account
    romacs-agent-chat-cancel-resume romacs-agent-chat-permission-mode romacs-agent-chat-plan
    romacs-agent-chat-effort romacs-agent-chat-model romacs-agent-chat-switch
    romacs-agent-composer-switch)
  "Commands that act on an agent, which dot repeat never repeats.")

;; Each ends the change being recorded, as Evil's own `save-buffer'.
(mapc #'evil-declare-abort-repeat romacs-evil-agent--actions)

(defun romacs-evil-agent-refuse-repeat ()
  "Stop a dot repeat whose replayed keys reached an agent action."
  (interactive nil romacs-agent-log-mode romacs-agent-composer-mode)
  (user-error "Repeat never acts on an agent"))

(defun romacs-evil-agent--guard-repeat ()
  "Refuse an agent action reached by keys a dot repeat replays.
Evil unbinds its repeat ring while it replays."
  (when (and (null evil-repeat-ring) (memq this-command romacs-evil-agent--actions))
    (setq this-command #'romacs-evil-agent-refuse-repeat)))

(defun romacs-evil-agent--protect-actions ()
  "Guard the agent buffer against keystrokes recorded in other buffers."
  (add-hook 'pre-command-hook #'romacs-evil-agent--guard-repeat nil t))

(add-hook 'romacs-agent-log-mode-hook #'romacs-evil-agent--protect-actions)
(add-hook 'romacs-agent-composer-mode-hook #'romacs-evil-agent--protect-actions)
(dolist (buffer (buffer-list))
  (with-current-buffer buffer
    (when (derived-mode-p 'romacs-agent-log-mode 'romacs-agent-composer-mode)
      (romacs-evil-agent--protect-actions))))

(provide 'romacs-evil-repeat)
;;; romacs-evil-repeat.el ends here
