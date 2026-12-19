;;; romacs-agent-incoming.el --- What came to an agent from elsewhere, read back -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; A turn's text read back as what came from elsewhere: a delegated
;; task's wakes (`romacs-agent-tools--wakes-parse') and other sessions'
;; <romacs-message> envelopes (`romacs-agent-incoming-of').  Text alone,
;; as a harness's journal keeps it: pure functions, no session state.

;;; Code:

(defconst romacs-agent-tools--wake-head
  "Delegated task \\([0-9a-f-]\\{36\\}\\) (\\(.*\\)) \\[\\(completed\\|failed\\|waiting\\|sent\\)\\(?:, \\([0-9]+\\) chars\\)?\\(?:, re \\(m-[0-9a-f-]+\\)\\)?\\]:\n"
  "A wake's head: its task, title, state (\"sent\": a copy of its message to
another task of its parent; \"waiting\": a plan offered waits on its user),
when it says, its result's length, and the message the turn answered.")

(defun romacs-agent-tools--wakes-parse (text)
  "TEXT read back as the wakes it carries, in order, each a plist of :id
:title :state :reply-to (the message the turn answered) and :result, or
nil; after the last, the lines saying how to answer each.  A head's
length takes its result whatever it holds; one with none (a wake of
before) takes the rest of TEXT.  The harness takes wakes as a plain
message, so its journal keeps only this text.  It is read in a buffer,
each place where it is: nothing is searched for further on, nor reached
by counting characters from the start."
  (with-temp-buffer
    (insert text)
    (goto-char (point-min))
    (let ((wakes nil) (ok t))
      (while (and ok (not (eobp)))
        (cond
         ((looking-at romacs-agent-tools--wake-head)
          (let* ((from (match-end 0))
                 (size (match-string 4))
                 (to (if size (+ from (string-to-number size)) (point-max))))
            (if (> to (point-max)) (setq ok nil)
              (push (list :id (match-string 1) :title (match-string 2) :state (match-string 3)
                          :reply-to (match-string 5) :result (buffer-substring-no-properties from to))
                    wakes)
              (goto-char to)
              (unless (eobp) (if (looking-at "\n\n") (forward-char 2) (setq ok nil))))))
         ;; The lines saying how to answer each, after the last.
         ((and wakes (looking-at "\\(?:Reply to [^\n]*\\(?:\n\\|\\'\\)\\)+\\'"))
          (goto-char (point-max)))
         (t (setq ok nil))))
      (and ok (nreverse wakes)))))

(defconst romacs-agent--parent-reply-line
  "Your turn's reply answers this message from your parent."
  "The line after a message from the receiver's parent when the
receiver's turn's reply reaches it (`romacs-agent--turn-answers-p'): the
one channel that answers it, so no call is offered to answer it twice.
Beside the regexp that reads it back, which needs it as it loads.")

(defconst romacs-agent--reply-line-regexp
  (concat "\n\\(?:"
          "Reply to this message with SendMessage(to=\"[^\"\n]*\", message=\\.\\.\\.)\\."
          "\\|Reply to this \\(?:message\\|result\\) with romacs_task_reply(messageId=\"[^\"\n]*\", text=\\.\\.\\.)\\."
          "\\|Its sender is outside Romacs and has no reply route: it reads only your turn's reply\\."
          "\\|" (regexp-quote romacs-agent--parent-reply-line)
          "\\)[ \t]*\\(?:\n[ \t\n]*\\|\\'\\)")
  "The line `romacs-agent--message-reply-line' writes after an envelope,
each of its forms whole, and the space after it.")

(defun romacs-agent--envelope-at (text at)
  "The whole envelope of TEXT at AT, the line its sender wrote saying how
to answer it after it (`romacs-agent--message-reply-line'), as (MESSAGE
. END), MESSAGE a plist of :from, :state and :text; nil if none is
there.  An envelope without that line is a user's example."
  (when (eq (string-match "<romacs-message\\( [^>]*\\)?>\n?" text at) at)
    (let* ((attributes (or (match-string 1 text) ""))
           (open-end (match-end 0))
           (attribute (lambda (name)
                        (and (string-match (format " %s=\"\\([^\"]*\\)\"" name) attributes)
                             (match-string 1 attributes))))
           (from (funcall attribute "from"))
           (kind (funcall attribute "kind"))
           (close (string-search "</romacs-message>" text open-end))
           (body (and close (string-trim-right (substring text open-end close) "\n")))
           (after (and close (+ close (length "</romacs-message>")))))
      (when (and after (eq (string-match romacs-agent--reply-line-regexp text after) after))
        (cons (list :from (or from "a session") :state kind :text body) (match-end 0))))))

(defun romacs-agent--envelopes (text)
  "The messages of TEXT when it is whole envelopes and space alone, in
order; nil otherwise."
  (let ((at (progn (string-match "\\`[ \t\n]*" text) (match-end 0))) (found nil) (ok t))
    (while (and ok (< at (length text)))
      (if-let* ((envelope (romacs-agent--envelope-at text at)))
          (setq found (cons (car envelope) found) at (cdr envelope))
        (setq ok (string-match-p "\\`[ \t\n]*\\'" (substring text at)) at (length text))))
    (and ok found (nreverse found))))

(defun romacs-agent-incoming-of (text)
  "TEXT, written to an agent as a user's turn, read as what came from
elsewhere: other sessions' messages (whole <romacs-message> envelopes,
`romacs-agent--message-envelope', each with the line saying how to
answer it) or a delegated task's wakes.  A list of plists of :from
\(whom it came from), :state (the message's kind, or the task's state)
and :text (its body), one per message or wake; nil for anything else,
the user's own words among them."
  (cond ((not (stringp text)) nil)
        ((string-match-p "\\`[ \t\n]*<romacs-message[ >]" text) (romacs-agent--envelopes text))
        ((string-prefix-p "Delegated task " text)
         (mapcar (lambda (wake) (list :from (plist-get wake :title) :state (plist-get wake :state)
                                      :text (plist-get wake :result)))
                 (romacs-agent-tools--wakes-parse text)))))

(defun romacs-agent-tools--wake-parse (text)
  "TEXT read back as one wake (`romacs-agent-tools--wakes-parse'), or nil."
  (let ((wakes (romacs-agent-tools--wakes-parse text)))
    (and (= (length wakes) 1) (car wakes))))

(provide 'romacs-agent-incoming)
;;; romacs-agent-incoming.el ends here
