;;; romacs-evil-agent.el --- Vim keys in agent chats  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Under a modal editing style a floating agent chat is a Vim view: its
;; transcript in Normal state, its composer opening in Insert.
;;
;; A transcript's keys are a `keymap' text property, which outranks
;; every Evil map.  While enabled, its plain character keys yield to
;; Evil in a chat's navigation states through a `menu-item' filter, so
;; motions, search and the leader work on its text; RET and TAB stay the
;; chat's.  Approval actions keep their explicit control chords so
;; yanking never answers a request.  Inline chats, questions and
;; other agent views keep their Emacs state and keys.
;;
;; Dot repeat never acts on an agent: an action is not recorded, and
;; keys a repeat replays in a chat or composer never reach one.

;;; Code:

(require 'evil)

(declare-function romacs-agent-log-composer "romacs-agent-log" ())
(declare-function romacs-agent-log-attach-yank "romacs-agent-log-attach" (&optional arg))
(declare-function romacs-agent-composer-dismiss "romacs-agent-composer" ())
(declare-function romacs-agent-composer-send "romacs-agent-composer" ())
(declare-function romacs-agent-composer-floating-p "romacs-agent-composer" (chat))
(declare-function romacs-agent-composer-refresh-header "romacs-agent-composer" (chat &optional width))
(declare-function romacs-input-buffer-session "romacs-input" (&optional buffer))
(declare-function romacs-input-session-owner "romacs-input" (cl-x))
(declare-function romacs-pane-header-editing-state "romacs-pane-header" ())
(defvar romacs-agent-composer-editing-state-function)
(declare-function romacs-agent-log-refresh-approval-keys "romacs-agent-log-render" ())
(defvar romacs-agent-log-navigation-predicate)
(defvar romacs-agent-composer-open-functions)
(defvar romacs-agent-composer-resume-hint)

(defvar-keymap romacs-evil-agent-chat-map
  :doc "Normal-state keys of a floating agent chat: Vim's insert keys
open its composer."
  "a" #'romacs-agent-log-composer
  "I" #'romacs-agent-log-composer
  "A" #'romacs-agent-log-composer
  "o" #'romacs-agent-log-composer
  "O" #'romacs-agent-log-composer
  ;; Last, so hints name it.
  "i" #'romacs-agent-log-composer)

(defvar-keymap romacs-evil-agent-composer-visual-map
  :doc "Visual-state keys of the floating composer: Space moves, as in Vim,
since leader commands would act on the floating window."
  "SPC" #'evil-forward-char)

(defvar-keymap romacs-evil-agent-composer-normal-map
  :doc "Normal-state keys of the floating composer."
  :parent romacs-evil-agent-composer-visual-map
  "RET" #'romacs-agent-composer-send
  "<escape>" #'romacs-agent-composer-dismiss)

(defvar-keymap romacs-evil-agent-composer-insert-map
  :doc "Insert-state keys of the floating composer: paste an image or text."
  "C-y" #'romacs-agent-log-attach-yank)

(defconst romacs-evil-agent--resume-hint
  " · \\<romacs-evil-agent-chat-map>\\[romacs-agent-log-composer] to resume "
  "The draft pill's hint in a chat in Normal state.")

;;; Yielding the transcript's keys

(defun romacs-evil-agent--leaving-emacs ()
  "Show explicit approval chords when leaving Emacs state for navigation."
  ;; Returning to the previous state exits before Evil sets evil-next-state.
  (let ((romacs-agent-log-navigation-predicate (and evil-local-mode #'always)))
    (romacs-agent-log-refresh-approval-keys)))

(defun romacs-evil-agent--editing-p ()
  "Return non-nil during an edit or selection that must stay with its owner."
  (memq evil-state '(visual insert replace)))

(define-minor-mode romacs-evil-agent-chat-mode
  "Vim navigation in a floating agent chat, in Normal state."
  :lighter nil
  (pcase-dolist (`(,hook . ,fn)
                 '((evil-emacs-state-entry-hook . romacs-agent-log-refresh-approval-keys)
                   (evil-emacs-state-entry-hook . romacs-evil-agent--user-chose-state)
                   (evil-emacs-state-exit-hook . romacs-evil-agent--leaving-emacs)))
    (if romacs-evil-agent-chat-mode (add-hook hook fn nil t) (remove-hook hook fn t)))
  (if romacs-evil-agent-chat-mode
      (progn
        (setq-local romacs-agent-composer-resume-hint romacs-evil-agent--resume-hint
                    romacs-agent-log-navigation-predicate #'romacs-evil-agent--navigating-p)
        (unless (romacs-evil-agent--editing-p)
          (evil-change-state 'normal)))
    (kill-local-variable 'romacs-agent-composer-resume-hint)
    (kill-local-variable 'romacs-agent-log-navigation-predicate)
    (romacs-evil-agent--restore-state))
  (evil-normalize-keymaps)
  (romacs-agent-log-refresh-approval-keys))

(defun romacs-evil-agent--navigating-p ()
  ;; State exit hooks run while the old state is still current.
  (let ((state (or evil-next-state evil-state)))
    (and state (not (eq state 'emacs)))))

;;; Composer

(define-minor-mode romacs-evil-agent-composer-mode
  "Vim editing in a floating agent composer, which opens in Insert state."
  :lighter nil
  (dolist (hook '(evil-insert-state-entry-hook evil-normal-state-entry-hook
                  evil-visual-state-entry-hook evil-replace-state-entry-hook
                  evil-emacs-state-entry-hook))
    (if romacs-evil-agent-composer-mode
        (add-hook hook #'romacs-evil-agent--refresh-header nil t)
      (remove-hook hook #'romacs-evil-agent--refresh-header t)))
  (if romacs-evil-agent-composer-mode
      (add-hook 'evil-emacs-state-entry-hook #'romacs-evil-agent--user-chose-state nil t)
    (remove-hook 'evil-emacs-state-entry-hook #'romacs-evil-agent--user-chose-state t))
  (if romacs-evil-agent-composer-mode
      (when (fboundp 'romacs-pane-header-editing-state)
        (setq-local romacs-agent-composer-editing-state-function
                    #'romacs-pane-header-editing-state))
    (kill-local-variable 'romacs-agent-composer-editing-state-function)
    (romacs-evil-agent--restore-state))
  (evil-normalize-keymaps)
  (romacs-evil-agent--refresh-header))

(defun romacs-evil-agent--refresh-header ()
  "Redraw the composer's header, whose key hints follow the state.
A failure is only reported: it must never stop a state change."
  (when-let* ((session (romacs-input-buffer-session)))
    (with-demoted-errors "Composer header: %S"
      (romacs-agent-composer-refresh-header (romacs-input-session-owner session)))))

(defun romacs-evil-agent--composer-opened (buffer)
  "Start composer BUFFER in Insert state as it opens."
  (with-current-buffer buffer
    (when (and romacs-evil-agent-composer-mode (bound-and-true-p evil-local-mode))
      ;; Escape backs up from the insertion point.  Undo just that step
      ;; on resume, without moving a cursor the user has since navigated.
      (let ((resume (and (eq evil-state 'normal)
                         (equal (evil-get-marker ?^) (1+ (point))))))
        (evil-insert-state)
        (when (and resume (not (eolp))) (forward-char))))))

;;; Buffers

(defvar romacs-editing-style--prior-state)
(defvar-local romacs-evil-agent--saved-state nil
  "The state and previous state to restore on teardown, or `user'.")

(defun romacs-evil-agent--user-chose-state ()
  "Leave the chat's state to the user, who chose Emacs state in it."
  (setq romacs-evil-agent--saved-state 'user))

(defun romacs-evil-agent--restore-state ()
  "Restore an existing chat's prior state or a new chat's initial state,
unless the user has chosen its state since."
  (let ((saved romacs-evil-agent--saved-state))
    (kill-local-variable 'romacs-evil-agent--saved-state)
    (when (and (bound-and-true-p evil-local-mode) (not (eq saved 'user)))
      (evil-change-state (or (car saved) (evil-initial-state-for-buffer)))
      (when saved (setq evil-previous-state (cdr saved))))))

(defun romacs-evil-agent--setup ()
  "Give the current floating chat or composer its Vim keys.
A failure is only reported: the buffer keeps its Emacs keys."
  (when (bound-and-true-p evil-local-mode)
    (with-demoted-errors "Vim keys in agent chat: %S"
      (cond ((and (derived-mode-p 'romacs-agent-log-mode)
                  (romacs-agent-composer-floating-p (current-buffer)))
             (romacs-evil-agent-chat-mode 1))
            ((derived-mode-p 'romacs-agent-composer-mode)
             (romacs-evil-agent-composer-mode 1))))))

(defun romacs-evil-agent--teardown ()
  "Remove the Vim keys from the current buffer."
  (when romacs-evil-agent-chat-mode (romacs-evil-agent-chat-mode -1))
  (when romacs-evil-agent-composer-mode (romacs-evil-agent-composer-mode -1)))

(defun romacs-evil-agent--install-maps ()
  "Make this module's maps Evil's for its minor modes."
  (pcase-dolist (`(,state ,mode ,map)
                 `((normal romacs-evil-agent-chat-mode ,romacs-evil-agent-chat-map)
                   (motion romacs-evil-agent-chat-mode ,romacs-evil-agent-chat-map)
                   (normal romacs-evil-agent-composer-mode ,romacs-evil-agent-composer-normal-map)
                   (visual romacs-evil-agent-composer-mode ,romacs-evil-agent-composer-visual-map)
                   (insert romacs-evil-agent-composer-mode ,romacs-evil-agent-composer-insert-map)))
    (set-keymap-parent (evil-get-minor-mode-keymap state mode) map)))

(defun romacs-evil-agent-enable (&optional preserve)
  "Give floating agent chats Vim keys in current and future buffers.
PRESERVE names buffers whose Evil states to restore, or t for all."
  (romacs-evil-agent--install-maps)
  (add-hook 'romacs-agent-composer-open-functions #'romacs-evil-agent--composer-opened)
  (add-hook 'after-change-major-mode-hook #'romacs-evil-agent--setup 90)
  (dolist (buffer (buffer-list))
    (with-current-buffer buffer
      (let ((saved (when (and (or (eq preserve t) (memq buffer preserve))
                              (bound-and-true-p evil-local-mode))
                     ;; Style setup may have just moved a view to Emacs state.
                     (if-let* ((prior (bound-and-true-p romacs-editing-style--prior-state)))
                         (cons prior nil)
                       (if (romacs-evil-agent--editing-p) 'user
                         (cons evil-state evil-previous-state))))))
        (romacs-evil-agent--setup)
        (when (and saved (or romacs-evil-agent-chat-mode romacs-evil-agent-composer-mode))
          (setq romacs-evil-agent--saved-state saved))))))

(defun romacs-evil-agent-disable ()
  "Restore agent chats' own keys and Evil's states for them everywhere."
  (remove-hook 'romacs-agent-composer-open-functions #'romacs-evil-agent--composer-opened)
  (remove-hook 'after-change-major-mode-hook #'romacs-evil-agent--setup)
  (dolist (buffer (buffer-list))
    (with-current-buffer buffer (romacs-evil-agent--teardown))))

(provide 'romacs-evil-agent)
;;; romacs-evil-agent.el ends here
