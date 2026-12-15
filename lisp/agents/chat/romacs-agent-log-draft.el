;;; romacs-agent-log-draft.el --- Agent chat draft editing, submission, and prompt recall  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Fifth layer of the `romacs-agent-log' DAG
;; (core -> blocks -> render -> source -> draft -> log).
;; Owns composer draft editing and locking, draft submission and answer
;; handling and prompt recall.  `romacs-agent-composer' owns edit hooks.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'romacs-agent-composer)
(require 'romacs-agent-log-core)
(require 'romacs-agent-log-blocks)
(require 'romacs-agent-log-render)
(require 'romacs-agent-log-source)

(declare-function romacs-agent--uuid "romacs-agent-rpc" ())
(declare-function romacs-agent--per-turn-p "romacs-agent-drivers" (session))
(declare-function romacs-agent--steer-deferred-p "romacs-agent-drivers" (session))

(defvar-local romacs-agent-log--recalled nil
  "The cells of `romacs-agent-log--prompts' M-p went through, the one the
composer shows first; nil when it shows the draft.")
(defvar-local romacs-agent-log--draft-kept nil
  "The composer's text as M-p first found it, given back past the newest.")

(cl-defun romacs-agent-log--edit-draft (fn &key show replaced)
  "Run FN in this chat's composer draft buffer.
When REPLACED is non-nil, run `romacs-agent-log-draft-replaced-hook' once
in this chat (and any buffer-local hooks in a separate draft buffer).
SHOW controls the floating composer when active: `open' opens and focuses
it, `ensure' opens it if not already visible, `hide' hides it (without
stealing focus if the user switched away)."
  (let* ((chat (current-buffer))
         (draft-buf (romacs-agent-log--draft-buffer))
         (result (with-current-buffer draft-buf
                   (prog1 (funcall fn)
                     (when (and replaced (not (eq draft-buf chat))
                                (local-variable-p 'romacs-agent-log-draft-replaced-hook))
                       (dolist (hook (copy-sequence romacs-agent-log-draft-replaced-hook))
                         (unless (eq hook t) (funcall hook))))))))
    (when replaced (run-hooks 'romacs-agent-log-draft-replaced-hook))
    (when romacs-agent-log--floating
      (pcase show
        ('open (romacs-agent-composer-open chat))
        ('ensure (unless (romacs-agent-composer-visible-p chat)
                   (romacs-agent-composer-open chat)))
        ('hide (romacs-agent-composer-hide chat nil))))
    result))

(defun romacs-agent-log--draft-raw ()
  "Untrimmed composer text of this chat, wherever its composer lives."
  (if romacs-agent-log--floating
      (if (buffer-live-p romacs-agent-log--composer)
          (with-current-buffer romacs-agent-log--composer
            (save-restriction (widen) (buffer-substring-no-properties (point-min) (point-max))))
        "")
    (save-restriction
      (widen)
      (buffer-substring-no-properties romacs-agent-log--input (point-max)))))

(defun romacs-agent-log--draft ()
  "The composer's text, trimmed, all of it however the chat is narrowed."
  (string-trim (romacs-agent-log--draft-raw)))

(declare-function romacs-agent-log-queue-put-back "romacs-agent-log-queue" ())

(defun romacs-agent-log--lock (on)
  "Make the composer's draft read-only when ON, else writable again, all
of it however the chat is narrowed: no undo kept, no edit of the user's."
  (romacs-agent-log--edit-draft
   (lambda ()
     (save-restriction
       (widen)
       (with-silent-modifications
         (if on
             (add-text-properties romacs-agent-log--input (point-max)
                                  '(read-only romacs-agent-log-sending front-sticky (read-only) rear-nonsticky nil))
           (remove-text-properties romacs-agent-log--input (point-max)
                                   '(read-only nil front-sticky nil rear-nonsticky nil)))))))
  (when romacs-agent-log--floating
    (romacs-agent-composer-refresh-header (current-buffer))))

(defun romacs-agent-log--sent ()
  "Empty the composer of the draft its session accepted, all of it however
the chat is narrowed, as an edit undo can take back, and forget its id
and what M-p went through."
  (setq romacs-agent-log--draft-id nil romacs-agent-log--recalled nil)
  (romacs-agent-log--edit-draft
   (lambda ()
     (save-restriction (widen) (delete-region romacs-agent-log--input (point-max)))
     (set-buffer-modified-p nil))
   :replaced t :show 'hide)
  ;; Sent: nothing typed is left.
  (when romacs-agent-log--floating (set-buffer-modified-p nil)))

(defun romacs-agent-log--not-sent (answer)
  "Say what ANSWER, not an acceptance, means for its draft: why a refusal
did not send it, in the error face; or that it is unconfirmed (a remote
send unanswered, `romacs-agent-remote--unconfirmed'), and how it goes."
  (pcase (plist-get answer :status)
    ('refused (message "%s" (propertize (plist-get answer :message) 'face 'error)))
    ('unconfirmed (message "%s" (propertize (plist-get answer :message) 'face 'warning)))))

(defun romacs-agent-log--sending-ended ()
  "The composer sends no more: its draft writable, its prompt as before."
  (setq romacs-agent-log--sending nil)
  (romacs-agent-log--lock nil)
  (romacs-agent-log--separator t))

(defun romacs-agent-log--draw-sent (answer slash-name steer)
  "Draw the draft ANSWER accepted as written, at once: its record, which
names its draft id, comes once its supervisor keeps it, and is not drawn
again.  Not one waiting in the queue (its row shows it), a slash command
\(SLASH-NAME), a followed chat's (its item has another id) or a per-turn
harness's (its prompt's record names no item).  STEER: sent into a
turn under way."
  (let ((session romacs-agent-log--session))
    (unless (or (plist-get answer :queued) (plist-get answer :command) slash-name
                (not (romacs-agent-log--commands-p)) (romacs-agent--per-turn-p session)
                (and steer (romacs-agent--steer-deferred-p session)))
      (let ((start (copy-marker romacs-agent-log--end)))
        (romacs-agent-log--prompt-own (list :text (romacs-agent-log--draft) :steer steer))
        (push (cons (plist-get answer :draft-id) (cons start (copy-marker romacs-agent-log--end)))
              romacs-agent-log--drawn-ahead)))))

(defun romacs-agent-log--draft-answered (chat answer &optional slash-name steer)
  "CHAT's draft has ANSWER (`romacs-agent-submit'), when it is still the
one CHAT sends: writable again, and emptied once accepted, else kept,
the refusal or its being unconfirmed said (`romacs-agent-log--not-sent').
It keeps its id, so a retry is the same draft, but
for a `conflict': its id's earlier text was sent, so this text takes a
new one.  SLASH-NAME names a recognized slash command sent directly;
STEER, that it was sent into a turn under way."
  (when (buffer-live-p chat)
    (with-current-buffer chat
      (when (and romacs-agent-log--sending (equal romacs-agent-log--sending (plist-get answer :draft-id)))
        (romacs-agent-log--sending-ended)
        (when (eq (plist-get answer :reason) 'conflict) (setq romacs-agent-log--draft-id nil))
        (if (eq (plist-get answer :status) 'accepted)
            (progn (romacs-agent-log--draw-sent answer slash-name steer)
                   (romacs-agent-log--sent)
                   (when-let* ((cmd (or (plist-get answer :command) slash-name))
                               ((romacs-agent-composer-slash-spec cmd)))
                     (let ((said (plist-get answer :message)))
                       (romacs-agent-composer-slash-start
                        chat cmd
                        :deferred (and (stringp said) (string-search "turn ends" said)))))
                   ;; A slash command says what it did.
                   (when-let* ((said (plist-get answer :message))) (message "%s" said)))
          (romacs-agent-log--not-sent answer))))))

(defun romacs-agent-log--submit (kind)
  "Submit the composer's draft as KIND (`romacs-agent-submit'), under its
draft id, read-only until its answer comes, or until its source signals
instead of answering.  Nothing while one is sent, or when it is empty; a
queued message the composer holds to edit goes back in its place instead
\(`romacs-agent-log-queue-put-back')."
  (if romacs-agent-log-queue--editing
      (romacs-agent-log-queue-put-back)
    (when-let* (((not romacs-agent-log--sending))
                (text (romacs-agent-log--draft))
                ((not (string-empty-p text))))
      (let ((chat (current-buffer))
            (slash-name (and (eq kind 'send) (car (romacs-agent-composer-slash-match text))))
            asked)
        (setq romacs-agent-log--draft-id (or romacs-agent-log--draft-id (romacs-agent--uuid))
              romacs-agent-log--sending romacs-agent-log--draft-id)
        (romacs-agent-log--lock t)
        (romacs-agent-log--separator t)
        (unwind-protect
            (let ((intent (list :draft-id romacs-agent-log--draft-id :kind kind
                                :text text :attachments nil))
                  (steer (romacs-agent-log--running-p)))
              (romacs-agent-log--act
               #'romacs-agent-log-source-submit intent
               (lambda (answer) (romacs-agent-log--draft-answered chat answer slash-name steer)))
              (setq asked t))
          (unless asked (romacs-agent-log--sending-ended)))))))

(defun romacs-agent-log--recall (cells)
  "Show the prompt of the first of CELLS in the composer, or the draft;
nothing while the draft is sent (`romacs-agent-log--sending')."
  (unless romacs-agent-log--sending
    (unless romacs-agent-log--recalled
      (setq romacs-agent-log--draft-kept (romacs-agent-log--draft-raw)))
    (setq romacs-agent-log--recalled cells)
    (let ((text (if cells (caar cells) (or romacs-agent-log--draft-kept "")))
          (romacs-agent-log--recalling t))
      (romacs-agent-log--edit-draft
       (lambda ()
         (delete-region romacs-agent-log--input (point-max))
         (goto-char (point-max))
         (insert text))
       :replaced t :show 'ensure))))

(defun romacs-agent-log-history-previous ()
  "Put the previous prompt in the composer."
  (interactive nil romacs-agent-log-mode)
  (let ((cell (if romacs-agent-log--recalled (cdr (car romacs-agent-log--recalled)) romacs-agent-log--prompts)))
    (unless cell (user-error "No earlier prompt"))
    (romacs-agent-log--recall (cons cell romacs-agent-log--recalled))))

(defun romacs-agent-log-history-next ()
  "Recall the next prompt, restoring the unsent draft past the newest."
  (interactive nil romacs-agent-log-mode)
  (unless romacs-agent-log--recalled (user-error "No later prompt"))
  (romacs-agent-log--recall (cdr romacs-agent-log--recalled)))

(provide 'romacs-agent-log-draft)
;;; romacs-agent-log-draft.el ends here
