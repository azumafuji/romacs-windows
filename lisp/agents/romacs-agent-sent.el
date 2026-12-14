;;; romacs-agent-sent.el --- What became of a message a session sent -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; A session's message to another (romacs_task_send, romacs_task_reply)
;; waits in the receiver's queue, reaches its harness, or leaves the queue
;; unsent.  Its sender reads which (romacs#408) from what the receiver
;; already keeps: its queue (queued), the messages its turns took
;; (`romacs-agent-received': delivered, in which turn), and the sender's
;; own messages and queue (replied, by a message answering it).  Only what
;; leaves a queue is recorded here, as it leaves: written (delivered, its
;; turn not yet journaled), superseded by a `replace', or dropped (a
;; cancel).  That record is this process's alone: a restart keeps what
;; the queue and the journal keep.  A session's summary carries what
;; became of the messages it was sent, as plain data
;; (`romacs-agent-sent-of'), and romacs_task_status reads a sender's
;; there (`romacs-agent-sent-messages').

;;; Code:

(require 'cl-lib)
(require 'romacs-mcp)
(require 'romacs-agent-state)

(defun romacs-agent-sent--own-p (message caller)
  "Whether MESSAGE is CALLER's own (a session id, or nil for outside
Romacs): sent by it, no task's result or copy."
  (and (not (plist-get message :wake))
       (equal (plist-get (plist-get message :from) :session) caller)))

(defun romacs-agent-tools--sent-by-p (item caller)
  "Whether ITEM, waiting, is CALLER's own messages (a session id, or nil
for outside Romacs) and nothing else: no task's result, no other sender's."
  (let ((messages (romacs-agent-item-messages item)))
    (and messages (cl-every (lambda (message) (romacs-agent-sent--own-p message caller)) messages))))

(defun romacs-agent-tools--waiting-from (target caller)
  "CALLER's messages waiting for TARGET that a `replace' takes the place
of: not one being written already."
  ;; A copy: the queue's tail, shared, grows as the replacement is queued.
  (cl-remove-if-not (lambda (item) (and (romacs-agent-tools--sent-by-p item caller)
                                        (not (memq (romacs-agent-item-held item) '(sending written)))))
                    (copy-sequence (romacs-agent-queue target))))

(defun romacs-agent-tools--same-sender-waiting-p (target caller)
  "Whether TARGET has a non-held, non-explicit-queue agent message from CALLER."
  (cl-some (lambda (item)
             (and (not (romacs-agent-item-held item))
                  (cl-some (lambda (message)
                             (and (not (plist-get message :explicit-queue))
                                  (not (plist-get (plist-get message :from) :by-user))))
                           (romacs-agent-item-messages item))))
           (romacs-agent-tools--waiting-from target caller)))

(defconst romacs-agent-tools--send-modes '("auto" "queue" "replace" "interrupt")
  "How romacs_task_send delivers, as its schema names them: auto (starts
an idle task, steers a running steerable turn, else queues), queue (next
turn), replace (in place of what the sender has waiting), or interrupt
\(cutting the turn short).  `steer' is taken as a mode too, as it was one.")

(defun romacs-agent-tools--send-mode (arguments)
  "The mode ARGUMENTS ask to deliver by: `auto' by default, `steer' when
steer is true (with mode omitted, auto, queue, or steer), `queue' when
steer is false with mode omitted or auto, else their mode."
  (let ((raw (gethash "mode" arguments))
        (steer (gethash "steer" arguments :absent)))
    (cond ((eq steer t)
           (unless (member raw '(nil "auto" "queue" "steer"))
             (user-error "steer goes with mode auto or mode queue, not %s" raw))
           "steer")
          ((memq steer '(:false nil))
           (when (equal raw "steer")
             (user-error "steer false conflicts with mode steer"))
           (if (member raw '(nil "auto")) "queue" raw))
          (t (or raw "auto")))))

(defun romacs-agent-tools--message (kind sender &optional in-reply-to by-user)
  "A new message (`romacs-agent-make-message'): from SENDER, a session (nil: one
outside Romacs), what it is to the receiver KIND, answering message
IN-REPLY-TO; BY-USER, its user wrote it in SENDER's chat."
  (romacs-agent-make-message (concat "m-" (romacs-agent--uuid)) kind
                             (and sender (list :session (romacs-agent-id sender)
                                               :name (or (romacs-agent-title sender) (romacs-agent-id sender))
                                               :by-user by-user))
                             in-reply-to))

(defun romacs-agent-tools--kind (sender target)
  "What SENDER, a session or nil (outside Romacs), is to TARGET: parent,
child, sibling, or external."
  (let ((parent-of (lambda (session) (plist-get (romacs-agent-options session) :parent))))
    (cond ((null sender) "external")
          ((equal (funcall parent-of target) (romacs-agent-id sender)) "parent")
          ((equal (funcall parent-of sender) (romacs-agent-id target)) "child")
          ((and (funcall parent-of target) (equal (funcall parent-of target) (funcall parent-of sender))) "sibling")
          (t "external"))))

;;; A parent's messages, numbered (romacs#169)

;; A task numbers the messages its parent sends it, 1, 2, 3, ...: its
;; parent tells whether a result answers its latest by the numbers the
;; result's turn had.  The last number given is kept in the task's
;; `numbered' file, so a message replaced, dropped or out of the journal's
;; tail read never gives its number again; nor does one its queue or its
;; turns still have, should that file be lost.

(defvar romacs-agent-sent--numbers (make-hash-table :test #'eq :weakness 'key)
  "Each task's last number given to its parent's messages, as its file was
read or written here.")

(defun romacs-agent-sent--number-file (session)
  "SESSION's file keeping the last number its parent's messages were given."
  (and (romacs-agent-dir session) (expand-file-name "numbered" (romacs-agent-dir session))))

(defun romacs-agent-sent--kept-number (file)
  "The number FILE keeps: 0 when there is no FILE, nil when it holds none
\(empty or unreadable, as a crash or a full disk leaves one)."
  (if (not (and file (file-exists-p file))) 0
    (let ((number (ignore-errors (json-parse-string (with-temp-buffer (insert-file-contents file) (buffer-string))))))
      (and (natnump number) number))))

(defun romacs-agent-sent--last-number (session)
  "The last number SESSION gave a message of its parent's, 0 for none:
never below one its queue or its turns have (`romacs-agent-sent-of')."
  (max (or (gethash session romacs-agent-sent--numbers)
           (puthash session
                    (or (romacs-agent-sent--kept-number (romacs-agent-sent--number-file session))
                        (progn (message "Session %s: its numbered file holds no number; numbering goes on from its messages"
                                        (romacs-agent-title session))
                               0))
                    romacs-agent-sent--numbers))
       (apply #'max 0 (delq nil (mapcar (lambda (entry) (plist-get entry :number)) (romacs-agent-sent-of session))))))

(defun romacs-agent-sent-numbered (target message)
  "MESSAGE (`romacs-agent-make-message'), sent to session TARGET now,
stamped :sent, its time; one from TARGET's parent (its kind \"parent\")
also :number, one past the last TARGET gave, kept before it goes."
  (let ((message (plist-put (copy-sequence message) :sent (float-time))))
    (if (not (equal (plist-get message :kind) "parent")) message
      (let ((number (1+ (romacs-agent-sent--last-number target)))
            (file (romacs-agent-sent--number-file target)))
        (when file (romacs-agent--write-json file number))
        (puthash target number romacs-agent-sent--numbers)
        (plist-put message :number number)))))

(defun romacs-agent-sent-acked (record message)
  "RECORD, the task record a message's send answers with, naming MESSAGE:
its messageId, and its messageNumber when its receiver numbered it."
  (puthash "messageId" (plist-get message :id) record)
  (when-let* ((number (plist-get message :number))) (puthash "messageNumber" number record))
  record)

(defun romacs-agent-sent-read (messages seq)
  "Of MESSAGES (`romacs-agent-sent-of'), the numbered ones, a task's
parent's, as the turn that ended at journal SEQ had them: (LAST . UNREAD),
LAST the highest number its harness had been given before then, 0 when
it had none, nil when none it had is known (those before the earliest
known, out of a journal's tail read or past `romacs-agent--received-limit',
may have been); UNREAD the numbers waiting for it or given it after,
ascending.  One superseded or dropped is neither.  Nil when none is
numbered."
  (let ((numbered nil) (first nil) (last nil) (unread nil))
    (dolist (entry messages)
      (when-let* ((number (plist-get entry :number)))
        (setq numbered t first (or first (eql number 1)))
        (pcase (plist-get entry :state)
          ('delivered (if (and (plist-get entry :at) (< (plist-get entry :at) (or seq 0)))
                          (setq last (max number (or last 0)))
                        (push number unread)))
          ('queued (push number unread)))))
    (and numbered (cons (or last (and first 0)) (sort unread #'<)))))

(defun romacs-agent-sent--numbers-text (numbers)
  "NUMBERS, a parent's messages', as prose: \"message 4\", \"messages 4, 5\"."
  (format "message%s %s" (if (cdr numbers) "s" "") (mapconcat #'number-to-string numbers ", ")))

(defun romacs-agent-sent-read-note (messages seq)
  "What a wake of the turn that ended at journal SEQ says of its parent's
messages among MESSAGES (`romacs-agent-sent-read'): the last its turn had,
when known, and those its result predates; nil when it knows neither."
  (when-let* ((read (romacs-agent-sent-read messages seq))
              (text (string-join
                     (delq nil (list (pcase (car read)
                                       ('nil nil)
                                       (0 "its turn had none of your messages")
                                       (last (format "its turn had your messages up to %d" last)))
                                     (and (cdr read) (format "this result predates your %s"
                                                             (romacs-agent-sent--numbers-text (cdr read))))))
                     "; "))
              ((not (string-empty-p text))))
    (format "\n[%s%s.]" (upcase (substring text 0 1)) (substring text 1))))

;;; What waits (romacs#171)

(defconst romacs-agent-sent--line-limit 200
  "The most of a waiting message's first line a task record shows.")

(defun romacs-agent-sent--waiting (text message)
  "A waiting message, TEXT, from another session's MESSAGE (nil: its
user's or Romacs's own), as plain data: its first line, cut at
`romacs-agent-sent--line-limit', its sender's name, its parent's number
for it and when it was sent."
  (let ((line (car (split-string (or text "") "\n"))))
    (list :line (substring-no-properties (truncate-string-to-width line romacs-agent-sent--line-limit nil nil "…"))
          :from (plist-get (plist-get message :from) :name)
          :number (plist-get message :number) :sent (plist-get message :sent))))

(defun romacs-agent-sent-queued (session)
  "What waits in SESSION's queue, oldest first, as its summary keeps it:
each message from another session, else each item, as
`romacs-agent-sent--waiting' says.  One being written waits no more."
  (cl-loop for item in (romacs-agent-queue session)
           unless (memq (romacs-agent-item-held item) '(sending written))
           append (if-let* ((messages (romacs-agent-item-messages item)))
                      (mapcar (lambda (message)
                                (romacs-agent-sent--waiting (or (plist-get message :text) (romacs-agent-item-text item))
                                                            message))
                              messages)
                    (list (romacs-agent-sent--waiting (romacs-agent-item-text item) nil)))))

(defun romacs-agent-sent-queued-json (queued)
  "QUEUED (`romacs-agent-sent-queued') as a task record's queued: a vector
of {firstLine, from, messageNumber, sentAt}, null where it has none."
  (vconcat (mapcar (lambda (entry)
                     (romacs-mcp--object "firstLine" (plist-get entry :line) "from" (or (plist-get entry :from) :null)
                                         "messageNumber" (or (plist-get entry :number) :null)
                                         "sentAt" (or (plist-get entry :sent) :null)))
                   queued)))

;;; What left a queue

(defvar romacs-agent-sent--left (make-hash-table :test #'eq :weakness 'key)
  "A session to the messages that left its queue, newest first, each
\(STATE . MESSAGE): STATE `delivered' (written), `superseded' or `dropped'.
At most `romacs-agent--received-limit' of them.")

(defun romacs-agent-sent-record (session item state)
  "Record ITEM's messages from other sessions, out of SESSION's queue, as
STATE; a message recorded already keeps what it was recorded as.  A
task's result is recorded too: as it answers a message, it says so."
  (let ((left (gethash session romacs-agent-sent--left)))
    (dolist (message (romacs-agent-item-messages item))
      (unless (cl-find (plist-get message :id) left :key (lambda (entry) (plist-get (cdr entry) :id)) :test #'equal)
        (push (cons state message) left)))
    (puthash session (seq-take left romacs-agent--received-limit) romacs-agent-sent--left)
    ;; Its summary carries them: at once, whenever a deferred hook runs.
    (romacs-agent--summary-stale (romacs-agent-id session))))

(defun romacs-agent-sent--dequeued (session item)
  "ITEM left SESSION's queue: its messages delivered when it was written,
else dropped."
  (when (romacs-agent-item-messages item)
    (romacs-agent-sent-record session item (if (eq (romacs-agent-item-held item) 'written) 'delivered 'dropped))))

(add-hook 'romacs-agent-dequeued-functions #'romacs-agent-sent--dequeued)

;;; What the sender reads

(defun romacs-agent-sent--entry (message state)
  "MESSAGE, in STATE, as plain data: its id, sender, turn, the id it
answers, whether it is a task's result, its parent's number for it
\(`romacs-agent-sent-numbered'), and the journal seq that gave it to its
harness (`romacs-agent--received')."
  (list :id (plist-get message :id) :from (plist-get (plist-get message :from) :session)
        :state state :turn (plist-get message :turn)
        :in-reply-to (plist-get message :in-reply-to) :wake (and (plist-get message :wake) t)
        :number (plist-get message :number) :at (plist-get message :at)))

(defun romacs-agent-sent-of (session)
  "The messages SESSION was sent by other sessions and what became of
each, as its summary keeps them (`romacs-agent-summary'): those waiting
first, newest first, `queued', then those its turns took, `delivered',
then those that left its queue unsent, each once."
  (let ((seen (make-hash-table :test #'equal)) (entries nil))
    (cl-flet ((add (message state)
                (unless (gethash (plist-get message :id) seen)
                  (puthash (plist-get message :id) t seen)
                  (push (romacs-agent-sent--entry message state) entries))))
      (dolist (item (reverse (romacs-agent-queue session)))
        (dolist (message (romacs-agent-item-messages item)) (add message 'queued)))
      (dolist (message (romacs-agent-received session)) (add message 'delivered))
      (pcase-dolist (`(,state . ,message) (gethash session romacs-agent-sent--left))
        (add message state)))
    (nreverse entries)))

(defun romacs-agent-sent--replies (target mine)
  "Of MINE, a session's messages (`romacs-agent-sent-of'), those from
session TARGET answering one, waiting or taken: a hash table of the id
each answers to its own id."
  (let ((replies (make-hash-table :test #'equal)))
    (dolist (entry mine)
      (when (and (plist-get entry :in-reply-to) (equal (plist-get entry :from) target)
                 (memq (plist-get entry :state) '(queued delivered)))
        (puthash (plist-get entry :in-reply-to) (plist-get entry :id) replies)))
    replies))

(defun romacs-agent-sent-messages (target messages caller mine)
  "CALLER's messages to session TARGET, as romacs_task_status's
sentMessages, from MESSAGES, TARGET's, and MINE, CALLER's own
\(`romacs-agent-sent-of').  CALLER is a session id, or nil for outside
Romacs.  Each says its messageId, its state (queued, delivered,
superseded, dropped or replied), turn, the turn of TARGET's that took
it, when known, and replyId, the message that answered it; one TARGET
numbered (a parent's) its messageNumber."
  (let ((replies (romacs-agent-sent--replies target mine)))
    (vconcat
     (cl-loop for entry in messages
              for id = (plist-get entry :id)
              for reply = (gethash id replies)
              when (and (not (plist-get entry :wake)) (equal (plist-get entry :from) caller))
              collect (let ((row (romacs-mcp--object
                                  "messageId" id "state" (if reply "replied" (symbol-name (plist-get entry :state)))
                                  "turn" (or (plist-get entry :turn) :null) "replyId" (or reply :null))))
                        (when (plist-get entry :number) (puthash "messageNumber" (plist-get entry :number) row))
                        row)))))

(provide 'romacs-agent-sent)
;;; romacs-agent-sent.el ends here
