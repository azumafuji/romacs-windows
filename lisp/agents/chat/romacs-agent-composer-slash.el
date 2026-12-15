;;; romacs-agent-composer-slash.el --- Slash commands in the agent composer  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Recognize slash commands for submission and the composer header.
;; Highlight the command token in a floating draft.

;;; Code:

(defface romacs-agent-composer-slash-compact '((t :inherit (romacs-agent-mode-plan bold)))
  "Highlight face for the /compact slash command."
  :group 'romacs-agent)

(defface romacs-agent-composer-slash-clear '((t :inherit (romacs-working-waiting bold)))
  "Highlight face for the /clear slash command."
  :group 'romacs-agent)

(defvar romacs-agent-composer-slash-commands nil
  "UI metadata for slash commands recognized by the floating composer.
Alist of NAME (string without leading `/') to a plist:
  :verb            action word shown in the RET key hint
  :summary         short description shown in the composer header
  :face            face for the /NAME token and header badge
  :rim             face for the floating card rim and outer glow
  :queueable       non-nil when the C-c C-q queue hint applies
  :status          label while the command runs in-flight
  :deferred-status label when queued to run after the current turn
  :done            label on completion settle
  :fail            label on failure settle")

(defun romacs-agent-composer-define-slash (name &rest spec)
  "Register UI recognition SPEC for slash command /NAME."
  (setf (alist-get name romacs-agent-composer-slash-commands nil nil #'equal) spec))

(romacs-agent-composer-define-slash
 "compact"
 :verb "compact"
 :summary "compress context"
 :face 'romacs-agent-composer-slash-compact
 :rim 'romacs-agent-mode-plan
 :queueable t
 :status "compacting context"
 :done "context compacted"
 :fail "compaction failed")

(romacs-agent-composer-define-slash
 "clear"
 :verb "clear"
 :summary "new conversation"
 :face 'romacs-agent-composer-slash-clear
 :rim 'romacs-working-waiting
 :queueable nil
 :status "clearing conversation"
 :deferred-status "clears after this turn"
 :done "fresh conversation"
 :fail "clear failed")

(defun romacs-agent-composer-slash-spec (name)
  "UI plist registered for slash command NAME, or nil."
  (and (stringp name)
       (alist-get name romacs-agent-composer-slash-commands nil nil #'equal)))

(defun romacs-agent-composer-slash-match (text-or-buffer)
  "Match a registered slash command at the start of TEXT-OR-BUFFER.
Returns (NAME BEG END . SPEC) where BEG..END bounds the `/NAME' token
\(buffer positions for a buffer, 0-based indices for a string), or nil."
  (cond
   ((bufferp text-or-buffer)
    (when (buffer-live-p text-or-buffer)
      (with-current-buffer text-or-buffer
        (save-excursion
          (save-restriction
            (widen)
            (goto-char (point-min))
            (skip-chars-forward " \t\n\r")
            (when (eq (char-after) ?/)
              (let ((beg (point)))
                (forward-char 1)
                (let ((name-beg (point)))
                  (skip-chars-forward "[:alnum:]-")
                  (let ((end (point)))
                    (when (and (> end name-beg)
                               (or (eobp) (memq (char-after) '(?\s ?\t ?\n ?\r))))
                      (let* ((name (buffer-substring-no-properties name-beg end))
                             (spec (romacs-agent-composer-slash-spec name)))
                        (when spec (cons name (cons beg (cons end spec)))))))))))))))
   ((stringp text-or-buffer)
    (when (string-match "\\`[ \t\n\r]*\\(/\\([[:alnum:]-]+\\)\\)\\(?:[ \t\n\r]\\|\\'\\)" text-or-buffer)
      (let* ((name (match-string 2 text-or-buffer))
             (spec (romacs-agent-composer-slash-spec name)))
        (when spec
          (cons name (cons (match-beginning 1) (cons (match-end 1) spec)))))))))

(defvar-local romacs-agent-composer--slash-overlay nil
  "Overlay highlighting a recognized leading `/command' token in the composer.")

(defvar-local romacs-agent-composer--last-slash nil
  "Last matched slash command name in this composer buffer.")

(defun romacs-agent-composer--sync-slash-overlay (slash)
  "Highlight SLASH and return non-nil if the recognized command changed."
  (prog1 (not (equal (car slash) romacs-agent-composer--last-slash))
    (setq romacs-agent-composer--last-slash (car slash))
    (if slash
        (let ((beg (nth 1 slash))
              (end (nth 2 slash))
              (face (or (plist-get (cdddr slash) :face) 'romacs-input-header)))
          (if (overlayp romacs-agent-composer--slash-overlay)
              (move-overlay romacs-agent-composer--slash-overlay beg end)
            (setq romacs-agent-composer--slash-overlay (make-overlay beg end nil t nil)))
          (overlay-put romacs-agent-composer--slash-overlay 'face face))
      (when (overlayp romacs-agent-composer--slash-overlay)
        (delete-overlay romacs-agent-composer--slash-overlay)
        (setq romacs-agent-composer--slash-overlay nil)))))

(provide 'romacs-agent-composer-slash)
;;; romacs-agent-composer-slash.el ends here
