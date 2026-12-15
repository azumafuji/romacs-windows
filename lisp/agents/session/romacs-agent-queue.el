;;; romacs-agent-queue.el --- Queued messages -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Admit, coalesce and dispatch queue items.  Keep the queue in sync
;; with its durable backing when the user holds, edits or reorders it.
;; Submission of a user's draft starts in romacs-agent-submit.el.

;;; Code:

(require 'cl-lib)
(require 'seq)
(require 'romacs-agent-launch)
(require 'romacs-mcp)
(require 'romacs-agent-delivery)
(require 'romacs-agent-store)

;;; Queue items, admission and dispatch

;; A message for a harness is an item of its queue, written by one
;; dispatcher when one predicate says it may be (romacs#308): whether a
;; message may go is never decided where it is sent.

(defvar romacs-agent--queue-quiet nil
  "Non-nil while a queue is rebuilt whole: its views are told once, after.")

(defun romacs-agent--renewal-item (session)
  "The fallback message of SESSION's automatic renewal, when it may go."
  (when-let* ((prompt (romacs-agent--pending-renewal-input session))
              (item (romacs-agent-item
                     prompt :kind 'next :own romacs-agent--renew-continuation
                     :valid (lambda ()
                              (and (not (romacs-agent-queue session))
                                   (equal prompt (romacs-agent--pending-renewal-input session))))))
              ((romacs-agent--may-write-p session item)))
    item))

(defun romacs-agent--next-item (session)
  "The first message SESSION may send now, or nil.
One that goes now (`romacs-agent--goes-p') may pass one that waits: a
steer passes a message waiting for a new turn.  A hold's own prompt
waits first.  An automatic renewal supplies a message
to an empty queue."
  (if-let* ((head (car (romacs-agent-queue session))))
      ;; Its gate asked first: a hold predicate may wait, and what waits
      ;; may change meanwhile, so the head is read again after.
      (when (and (romacs-agent--open-p session (romacs-agent-item-token head))
                 (eq head (car (romacs-agent-queue session))))
        (cond ((romacs-agent-item-held head) nil)
              ((romacs-agent--goes-p session head) head)
              ;; The first that goes passes what waits, never what its
              ;; user holds: that and what waits behind it wait.
              (t (cl-loop for item in (cdr (romacs-agent-queue session))
                          until (romacs-agent-item-held item)
                          when (romacs-agent--goes-p session item)
                          return item))))
    ;; Its directory gone, the run that follows takes it (`romacs-agent--stranded-p').
    (unless (romacs-agent--cwd-gone-p session) (romacs-agent--renewal-item session))))

(defun romacs-agent--check-item-input (session item)
  "Check ITEM's /compact command against SESSION's current harness and brief."
  (romacs-agent--compact-input session (romacs-agent-item-text item) (romacs-agent-item-images item)
                               (romacs-agent-item-own item) (romacs-agent-item-messages item)))

(defun romacs-agent--wanted-item-p (session item)
  "Whether ITEM is still wanted at dispatch time.
Renewing or switching harnesses can invalidate a queued /compact.
Report validation errors on SESSION and let the next message go."
  (let ((valid (romacs-agent-item-valid item)))
    (condition-case err
        (when (or (null valid) (funcall valid))
          (romacs-agent--check-item-input session item)
          t)
      (error (romacs-agent--raise session (list :type 'error :text (format "A message was not sent: %s"
                                                                          (error-message-string err))))
             nil))))

(defun romacs-agent--encodable-p (item)
  "Whether ITEM is text JSON carries: its text, images and messages as
its line and its record hold them.  One that is not (a raw byte, as a
Lisp caller's string can hold) goes to no harness and no store."
  (ignore-errors
    (json-serialize (vconcat (list (romacs-agent-item-text item)) (romacs-agent-item-images item)
                             (mapcar #'romacs-agent--message-json (romacs-agent-item-messages item))))
    t))

(defun romacs-agent--validate-queue-group (session head)
  "Group HEAD and validate its followers as (PARTS . STALE) in SESSION.
Start at HEAD so results passing a queued draft stay together."
  (let ((queue (memq head (romacs-agent-queue session))) (parts (list head)) (stale nil))
    (when (and queue (romacs-agent--joinable-p session head))
      (let ((results (romacs-agent--results-p head)))
        ;; A validator can reorder items farther down the queue.
        (cl-loop for item in (cdr queue)
                 while (romacs-agent--queue-group-follower-p session item results)
                 do (if (romacs-agent--wanted-item-p session item) (push item parts) (push item stale)))))
    (cons (nreverse parts) stale)))

(defvar romacs-agent--failed nil
  "While `romacs-agent--opened' dispatches a session: (SESSION . ITEMS),
ITEMS the ones of SESSION whose write or delivery failed, as that failure
leaves the dispatch (`romacs-agent--send-queue-group').  Nil otherwise.")

(defun romacs-agent--write-queue-group (session parts)
  "Write PARTS as one turn, restoring any uncommitted items on failure.
A journal records their IDs.  A memory-only ring cannot, so persist
the in-flight state before handing it the line.  Per-turn commands
take their single row off the queue before launching."
  (let ((early (romacs-agent--per-turn-p session))
        (connection (romacs-agent-connection session))
        (marked nil))
    (when early (romacs-agent--unkeep-items session parts))
    (condition-case err
        (progn
          (dolist (part parts) (setf (romacs-agent-item-held part) 'sending))
          (when (and (processp connection) (process-get connection 'ring-host))
            (apply #'romacs-agent-store-queued-update (romacs-agent-id session) parts)
            (setq marked t))
          (let ((romacs-agent--writing (cons session parts)))
            (romacs-agent--write session (romacs-agent--joined parts) (delq nil (mapcar #'romacs-agent-item-id (cdr parts))))
            ;; A driver can finish without going through `romacs-agent--sent'.
            (unless (eq (romacs-agent-item-held (car parts)) 'written) (romacs-agent--written nil))))
      ((error quit)
       (unless (eq (romacs-agent-item-held (car parts)) 'written)
         (dolist (part parts) (setf (romacs-agent-item-held part) nil))
         (when marked (apply #'romacs-agent-store-queued-update (romacs-agent-id session) parts))
         (when early (romacs-agent--keep-item session (car parts))))
       (signal (car err) (cdr err))))))

(defun romacs-agent--notify-delivered (parts)
  "Call each of PARTS' delivery callbacks and propagate the first failure."
  (let ((failed nil))
    (dolist (part parts)
      (when-let* ((delivered (romacs-agent-item-delivered part)))
        (condition-case err (funcall delivered)
          ((error quit) (setq failed (or failed err))))))
    (when failed (signal (car failed) (cdr failed)))))

(defun romacs-agent--send-queue-group (session next)
  "Write NEXT with its group and retire the accepted and stale entries:
once written, whatever follows the write.  Should the write or their
delivery fail, the group is what failed (`romacs-agent--failed')."
  (pcase-let ((`(,parts . ,stale) (romacs-agent--validate-queue-group session next)))
    (condition-case err
        (progn
          ;; A kept row restored after the write is skipped by its journaled id.  Every accepted
          ;; entry goes off the queue before a view or a quit can run, the write quittable as its caller's.
          (let ((caller inhibit-quit) (inhibit-quit t))
            (unwind-protect (let ((inhibit-quit caller)) (romacs-agent--write-queue-group session parts))
              (when (eq (romacs-agent-item-held (car parts)) 'written)
                (let ((romacs-agent--queue-quiet t))
                  (unwind-protect (romacs-agent--unkeep-items session parts)
                    (dolist (part parts) (romacs-agent--dequeue session part t))
                    (dolist (item stale) (romacs-agent--dequeue session item)))))))
          (romacs-agent--after-write "romacs-agent--changed" (lambda () (romacs-agent--changed session)))
          (romacs-agent--observe (lambda () (romacs-agent--notify-delivered parts))))
      ((error quit)
       (when (eq (car romacs-agent--failed) session) (setcdr romacs-agent--failed parts))
       (signal (car err) (cdr err))))))

(defun romacs-agent--dispatch-one (session)
  "Send or discard the next eligible item.  Return non-nil on progress:
an item written, or taken out of the queue.  A renewal's prompt let go
is none: in no queue, it would be the next item again.
A queued item is captured `sending' as it is chosen, before anything can
wait (its validator), so nothing takes it out of the queue or changes it
meanwhile; unwritten, it is let go again."
  (when (eq (car romacs-agent--failed) session) (setcdr romacs-agent--failed nil))
  (when-let* ((next (romacs-agent--next-item session)))
    (when (memq next (romacs-agent-queue session))
      (setf (romacs-agent-item-held next) 'sending))
    (unwind-protect
        (cond ((not (romacs-agent--wanted-item-p session next)) (romacs-agent--dequeue session next))
              ((romacs-agent--encodable-p next) (romacs-agent--send-queue-group session next) t)
              (t (prog1 (romacs-agent--dequeue session next)
                   (romacs-agent--raise session (list :type 'error :text "A message was not sent: its text is not UTF-8")))))
      (when (eq (romacs-agent-item-held next) 'sending) (setf (romacs-agent-item-held next) nil)))))

(defun romacs-agent--stranded-p (session)
  "Whether SESSION's live harness would take its next message now in a
directory removed since it started: it runs again first, elsewhere."
  (and (or (romacs-agent-queue session) (romacs-agent--pending-renewal-input session))
       (not (romacs-agent--per-turn-p session))
       (romacs-agent--cwd-gone-p session)
       (not (romacs-agent--turn-under-way-p session))
       (romacs-agent--open-p session nil)))

(defun romacs-agent--dispatch (session)
  "Drain SESSION's eligible messages, deferring reentrant dispatch requests.
A harness whose directory is gone runs again first, from another
\(`romacs-agent--stranded-p'): they go to that run."
  (cond ((romacs-agent-dispatch session) (setf (romacs-agent-dispatch session) 'again))
        ((romacs-agent--stranded-p session) (romacs-agent--relaunch session))
        (t (setf (romacs-agent-dispatch session) 'busy)
           (unwind-protect
               (let ((more t))
                 (while more
                   (setq more (or (romacs-agent--dispatch-one session)
                                  (eq (romacs-agent-dispatch session) 'again)))
                   (setf (romacs-agent-dispatch session) 'busy)))
             (setf (romacs-agent-dispatch session) nil)))))

;; Messages from other sessions that wait for a new turn go in one turn
;; (romacs#405): a turn each, a lane with a backlog would read its
;; parent's answers several turns late, each turn as long as its work.

(defun romacs-agent--joinable-p (session item)
  "Whether ITEM may go in one turn with others like it in SESSION's queue:
messages from other sessions waiting for a new turn, nothing else riding
on its write (no images, no hold's prompt, no row kept for a per-turn
harness, whose record names none), not sent first (an interrupt's), and
not held by its user; the dispatcher's own capture (`sending') is no hold."
  (and (eq (romacs-agent-item-kind item) 'next) (romacs-agent-item-messages item)
       (not (or (romacs-agent-item-images item) (romacs-agent-item-own item) (romacs-agent-item-token item)
                (romacs-agent-item-front item) (eq (romacs-agent-item-held item) t)
                (and (romacs-agent--keepable-p item) (romacs-agent--per-turn-p session))))))

(defun romacs-agent--queue-group-follower-p (session item results)
  "Whether ITEM can follow a queue head of SESSION's whose result flag is
RESULTS: one not encodable ends the group, let go as a head."
  (and (romacs-agent--joinable-p session item) (eq (romacs-agent--results-p item) results)
       (romacs-agent--encodable-p item)))

(defun romacs-agent--joined (parts)
  "PARTS, a queue group's wanted messages, as the one item written: the only
one as it is; else their texts and messages in order, each message with
its own text (results' text is the delivery's), named by the head's id."
  (if (null (cdr parts)) (car parts)
    (romacs-agent-item
     (mapconcat #'romacs-agent-item-text parts "\n\n")
     :kind 'next :id (romacs-agent-item-id (car parts))
     :messages (cl-loop for part in parts
                        append (mapcar (lambda (m) (if (plist-get m :text) m
                                                     (plist-put (copy-sequence m) :text (romacs-agent-item-text part))))
                                       (romacs-agent-item-messages part))))))

(defvar romacs-agent--dispatching nil
  "Sessions whose dispatch is due (`romacs-agent--dispatch-soon').")

(defun romacs-agent--dispatch-soon (session)
  "Dispatch SESSION's waiting messages once the editor is idle: after the
record being handled and the hooks it runs (a renewal taking its hold
first).  One timer for however many records come meanwhile."
  (when (and (or (romacs-agent-queue session) (romacs-agent--pending-renewal-input session))
             (not (memq session romacs-agent--dispatching)))
    (push session romacs-agent--dispatching)
    (run-at-time 0 nil (lambda ()
                         (setq romacs-agent--dispatching (delq session romacs-agent--dispatching))
                         (romacs-agent--dispatch session)))))

;;; Driver startup and queue progress

(defun romacs-agent--mark-ready (session)
  "Mark SESSION's driver ready and dispatch what was waiting for startup."
  (unless (plist-get (romacs-agent-driver-state session) :ready)
    (romacs-agent--apply-driver-state session '(:ready t))
    (let* ((before (romacs-agent-state session))
           (after (romacs-agent--ready-state before (romacs-agent-input-seq session)
                                             (romacs-agent-completed-seq session)))
           (became-idle (and (eq after 'idle) (not (eq before after)))))
      (when became-idle (setf (romacs-agent-state session) 'idle))
      (unwind-protect (romacs-agent--dispatch session)
        ;; The reply to startup and the first queued send share one view update.
        (when (and became-idle (eq (romacs-agent-state session) 'idle))
          (romacs-agent--changed session))))))

(defun romacs-agent--step (session)
  "Advance SESSION's driver after catch-up and the last line's journal echo."
  (when-let* (((romacs-agent--live-p session))
              (next (romacs-agent--harness-get session :next))
              ((not (romacs-agent-startup-pending session)))
              ((process-live-p (romacs-agent-connection session)))
              (step (funcall next session)))
    (if (eq step :ready)
        (romacs-agent--mark-ready session)
      (setf (romacs-agent-startup-pending session) (romacs-agent--step-id step))
      (romacs-agent--line session step))))

(defun romacs-agent--advance (session &optional attached)
  "Drive SESSION's startup and release its queue.
On a new record, give observers a chance to take a hold before sending.
On ATTACHED, replay has finished and messages can go immediately."
  (romacs-agent--step session)
  (cond (attached (romacs-agent--dispatch session))
        ((eq (romacs-agent-loaded (romacs-agent-id session)) session)
         (romacs-agent--dispatch-soon session))))

(defun romacs-agent--write (session item &optional joined)
  "Write ITEM, joining those of ids JOINED, to SESSION's harness: a per-turn
one's starts a turn."
  (if (romacs-agent--per-turn-p session)
      (romacs-agent--sent (lambda () (romacs-agent--turn session (romacs-agent-item-text item) (romacs-agent-item-images item)
                                                      (romacs-agent-item-messages item))))
    (romacs-agent--input session (romacs-agent-item-text item) (romacs-agent-item-images item)
                         (romacs-agent-item-messages item) (romacs-agent-item-own item) (romacs-agent-item-id item) joined)))

(defun romacs-agent--open (session)
  "Start what lets SESSION's waiting messages go: a supervisor still
running is attached; a stopped harness is resumed once it has gone
\(`romacs-agent--sentinel' resumes it otherwise).  An ended harness is
not resumed by a message: `user-error' says to resume it."
  (cond ((romacs-agent--per-turn-p session))
        ((romacs-agent-stopped session)
         (unless (process-live-p (romacs-agent-connection session)) (romacs-agent-resume session)))
        ((romacs-agent--ended-p session) (romacs-agent--message-ended session))
        ;; Its socket there: attached, else nothing listens on it.
        ((not (or (process-live-p (romacs-agent-connection session)) (eq (romacs-agent-state session) 'starting)
                  (processp (romacs-agent--attach session 0))))
         (romacs-agent--message-ended session))))

(defun romacs-agent-settle (session &optional undo)
  "Settle SESSION until explicitly brought back, or bring it back with UNDO.
Settled, it no longer goes on from a usage limit: that message goes."
  (romacs-agent--keep-settlement session undo)
  (unless undo
    (dolist (item (cl-remove romacs-agent--limit-continue (romacs-agent-queue session)
                             :key #'romacs-agent-item-own :test-not #'equal))
      (romacs-agent--dequeue session item)))
  (when (and (not undo) (not (eq (plist-get (romacs-agent-pending-selection session) :state) 'resuming)))
    (romacs-agent--cancel-select session)
    (setf (romacs-agent-pending-selection session) nil))
  ;; Its views follow, as they follow its events.
  (romacs-agent--raise session (list :type 'settled)))

(defun romacs-agent--admit (session item &optional first keep)
  "Put ITEM in SESSION's queue (FIRST: ahead of what waits), start what
lets it go, and dispatch.  Refused (`user-error', ITEM not kept) when
SESSION's harness ended: nothing sends it.  KEEP, for a message no sender
keeps (a tool's delivery): kept for the resume instead, the refusal said
on SESSION."
  (romacs-agent--check-item-input session item)
  ;; Sent into a turn under way: a steer of that turn alone.
  (when (and (eq (romacs-agent-item-kind item) 'now) (romacs-agent--turn-under-way-p session))
    (setf (romacs-agent-item-turn item) (romacs-agent-turns session)))
  (let ((kept (if first (romacs-agent--enqueue-first session item) (romacs-agent--enqueue session item))))
    (when (and (eq (car-safe kept) 'error) (romacs-agent-item-user item))
      (romacs-agent--dequeue session item t)
      (if (consp (cadr kept))
          (signal (caadr kept) (cdadr kept))
        (error "%s" (cadr kept)))))
  (if (not keep)
      (romacs-agent--opened session item)
    (condition-case err (romacs-agent--opened session)
      (error (romacs-agent--raise session (list :type 'error :text (error-message-string err))))))
  ;; A message to a settled session, from its user or another session,
  ;; brings it back: it is active again.  Romacs's own prompts do not.
  (when (and (or (romacs-agent-item-user item) (romacs-agent-item-messages item))
             (eql (romacs-agent-settled-seq session) romacs-agent--inactive-settlement))
    (romacs-agent-settle session t))
  item)

(defun romacs-agent--opened (session &optional item)
  "Start what lets SESSION's waiting messages go, and dispatch.  ITEM,
when given, is taken out of the queue should that fail, or its own write
or delivery fail: its sender keeps it, and sends it again.  Another
message's failure is not ITEM's: it is said on SESSION, a message whose
write failed stays first for its next chance, and ITEM waits behind it."
  (let ((romacs-agent--failed (list session)))
    (condition-case err
        (progn
          ;; Not while its selection changes or something holds it: that resumes it.
          (unless (or (romacs-agent-pending-selection session) (romacs-agent--held-p session))
            (romacs-agent--open session))
          (romacs-agent--dispatch session))
      (error
       (if (and (cdr romacs-agent--failed) (not (memq item (cdr romacs-agent--failed))))
           (romacs-agent--raise session (list :type 'error :text (error-message-string err)))
         (when item (romacs-agent--dequeue session item))
         (signal (car err) (cdr err)))))))

(defun romacs-agent-send (session text &optional delivered valid images messages user)
  "Send TEXT to SESSION's harness as the user's next message, then call
DELIVERED, when given: at once when it may go (`romacs-agent--may-write-p'),
into the turn under way when its harness takes that, else once it may.
VALID, when given, is asked as it goes: nil drops it.  IMAGES are the
files the user attached to it.  MESSAGES: it comes from other sessions
\(`romacs-agent--input').  USER: its user wrote it, theirs to change
while it waits.  `user-error' when its harness ended: resume it."
  (romacs-agent--admit session (romacs-agent-item text :images images :messages messages
                                                  :delivered delivered :valid valid :user user)))

(defun romacs-agent-send-later (session text &optional first images valid messages user)
  "Send TEXT to SESSION, with the attached IMAGES, as a turn of its own:
once the turn under way ends, now when none is; FIRST puts it ahead of
the messages already waiting.  VALID, when given, is asked before it
goes: nil drops it.  MESSAGES: from other sessions (`romacs-agent--input').
USER: its user wrote it, theirs to change while it waits."
  (romacs-agent--admit session (romacs-agent-item text :images images :messages messages :valid valid :kind 'next
                                                  :user user)
                       first))

(defun romacs-agent--enqueue-kept (session item)
  "Put ITEM first in SESSION's queue; return a function of THEN, which
calls THEN with the write's answer (`romacs-agent--keep-item') once ITEM
is kept, at once when it is already."
  (let ((answer nil) (waiting nil))
    (romacs-agent--enqueue-first session item (lambda (written)
                                                (setq answer written)
                                                (mapc (lambda (then) (funcall then written)) (nreverse waiting))))
    (lambda (then) (if answer (funcall then answer) (push then waiting)))))

(defun romacs-agent--go-on (session)
  "SESSION, moved on at its usage limit, goes on: what lets its
continuation go is started (`romacs-agent--opened'), a harness the move
stopped resumed, as when a restart applied the move as it loaded.  A
selection's restart under way brings it back itself."
  (when (and (eq (romacs-agent-loaded (romacs-agent-id session)) session)
             (romacs-agent--goes-on-p session))
    (condition-case err (romacs-agent--opened session)
      (error (romacs-agent--raise session (list :type 'error :text (error-message-string err)))))))

(defun romacs-agent--enqueue-first (session item &optional done)
  "Put ITEM ahead of what waits for SESSION's harness; DONE as
`romacs-agent--keep-item' says."
  (setf (romacs-agent-item-front item) t)
  (unless (romacs-agent-item-position item)
    (setf (romacs-agent-item-position item)
          (if (romacs-agent-queue session) (- (romacs-agent-item-position (car (romacs-agent-queue session))) 1e-3)
            (float-time))))
  (push item (romacs-agent-queue session))
  (cl-incf (romacs-agent-queue-length session))
  (unless (romacs-agent-queue-tail session) (setf (romacs-agent-queue-tail session) (romacs-agent-queue session)))
  (prog1 (romacs-agent--keep-item session item done)
    (unless romacs-agent--queue-quiet (romacs-agent--changed session))))

(defun romacs-agent--enqueue (session item)
  (unless (romacs-agent-item-position item)
    (setf (romacs-agent-item-position item)
          ;; The time it came, after the last one waiting whatever the clock says.
          (if (romacs-agent-queue session)
              (max (float-time) (+ (romacs-agent-item-position (car (romacs-agent-queue-tail session))) 1e-3))
            (float-time))))
  (cl-incf (romacs-agent-queue-length session))
  (let ((cell (list item)))
    (if (romacs-agent-queue session)
        (setcdr (romacs-agent-queue-tail session) cell)
      (setf (romacs-agent-queue session) cell))
    (setf (romacs-agent-queue-tail session) cell))
  (prog1 (romacs-agent--keep-item session item)
    (unless romacs-agent--queue-quiet (romacs-agent--changed session))))

(defun romacs-agent--restored-order (waiting kept)
  "Insert KEPT after front items in WAITING, assigning positions in order."
  (if (null waiting) kept
    (let* ((cut (1+ (or (cl-position-if #'romacs-agent-item-front waiting :from-end t) -1)))
           (order (append (seq-take waiting cut) kept (seq-drop waiting cut)))
           (place (- (apply #'min (mapcar #'romacs-agent-item-position order)) 1e-3)))
      (dolist (item order)
        (setf (romacs-agent-item-position item) (setq place (+ place 1e-3))))
      order)))

(defun romacs-agent--rebuild-queue (session order)
  "Put SESSION's messages back in ORDER and notify its views once."
  (setf (romacs-agent-queue session) nil
        (romacs-agent-queue-tail session) nil
        (romacs-agent-queue-length session) 0)
  (let ((romacs-agent--queue-quiet t))
    (dolist (item order) (romacs-agent--enqueue session item)))
  (romacs-agent--changed session))

(defun romacs-agent--dequeue (session item &optional skip-unkeep)
  "Take ITEM (by identity) out of SESSION's queue; non-nil when it was there.
When SKIP-UNKEEP is non-nil, the caller handles the durable record."
  (when (memq item (romacs-agent-queue session))
    (if (eq item (car (romacs-agent-queue session)))
        ;; The head, as a write takes it: at once.
        (unless (setf (romacs-agent-queue session) (cdr (romacs-agent-queue session)))
          (setf (romacs-agent-queue-tail session) nil))
      (setf (romacs-agent-queue session) (delq item (romacs-agent-queue session))
            (romacs-agent-queue-tail session) (last (romacs-agent-queue session))))
    (cl-decf (romacs-agent-queue-length session))
    (unless skip-unkeep (romacs-agent--unkeep-items session (list item)))
    (romacs-agent--draft-gone item)
    (romacs-agent--run-hook 'romacs-agent-dequeued-functions session item)
    (unless romacs-agent--queue-quiet (romacs-agent--changed session))
    t))

;;; The queue as its user changes it

(defun romacs-agent-queue-own-p (item)
  "Whether ITEM, waiting, is its user's own message, all data, not being
written: one they may edit, move or drop.  Only one its user wrote in a
chat (USER) is: another session's message, Romacs's own prompt or a
message it makes, or one a caller waits on (DELIVERED, VALID), is not."
  (and (romacs-agent-item-user item) (romacs-agent--keepable-p item)
       (not (romacs-agent-item-messages item)) (not (romacs-agent-item-own item))
       (not (memq (romacs-agent-item-held item) '(sending written)))))

(defun romacs-agent--queue-mine (session item)
  "Whether ITEM waits for SESSION and is its user's to change."
  (and (memq item (romacs-agent-queue session)) (romacs-agent-queue-own-p item)))

(defun romacs-agent-queue-hold (session item held)
  "Hold ITEM, waiting for SESSION, while its user edits it (HELD non-nil),
or let it go: held, it and what waits behind it wait.  Nil when ITEM is
no longer waiting, or not its user's to change."
  (when (romacs-agent--queue-mine session item)
    (setf (romacs-agent-item-held item) held)
    (unless held (romacs-agent--dispatch-soon session))
    (romacs-agent--changed session)
    t))

(defun romacs-agent-queue-edit (session item text)
  "Persist TEXT before changing ITEM in SESSION and releasing its hold.
Return nil if ITEM is gone or not editable.  Signal a storage error."
  (when (romacs-agent--queue-mine session item)
    (let ((updated (copy-sequence item)) (inhibit-quit t))
      (romacs-agent--compact-input session text (romacs-agent-item-images item))
      (setf (romacs-agent-item-text updated) text)
      (romacs-agent-store-queued-update (romacs-agent-id session) updated)
      (setf (romacs-agent-item-text item) text)
      (romacs-agent--draft-edited session item)
      (romacs-agent-queue-hold session item nil))))

(defun romacs-agent-queue-drop (session item &optional signal-failure)
  "Take ITEM out of SESSION's queue, unsent, its kept record with it.
Return nil if ITEM is gone, not editable or the delete failed.
With SIGNAL-FAILURE, signal a user error on a failed delete."
  (when (romacs-agent--queue-mine session item)
    (let ((unkept (romacs-agent--unkeep-items session (list item))))
      (if (eq (car-safe unkept) 'error)
          (progn
            (funcall (if signal-failure #'user-error #'message) "Message still queued: %s"
                     (if (consp (cadr unkept)) (error-message-string (cadr unkept)) (cadr unkept)))
            nil)
        (when (romacs-agent--dequeue session item t)
          (romacs-agent--dispatch-soon session)
          (romacs-agent--changed session)
          t)))))

(defun romacs-agent--swap-places (item other)
  "Exchange the queue positions and front flags of ITEM and OTHER."
  (cl-rotatef (romacs-agent-item-position item) (romacs-agent-item-position other))
  (cl-rotatef (romacs-agent-item-front item) (romacs-agent-item-front other)))

(defun romacs-agent-queue-move (session item delta)
  "Move ITEM by DELTA in SESSION's queue, saving both positions together.
Return nil if ITEM is gone, not editable or the new place is out of bounds.
Signal a storage error before changing the queue."
  (let* ((queue (romacs-agent-queue session))
         (at (and (romacs-agent--queue-mine session item) (cl-position item queue)))
         (to (and at (+ at delta))))
    (when (and at (<= 0 to) (< to (length queue)))
      (let* ((other (nth to queue)) (a (copy-sequence item)) (b (copy-sequence other))
             (inhibit-quit t))
        (romacs-agent--swap-places a b)
        (romacs-agent-store-queued-update (romacs-agent-id session) a b)
        (romacs-agent--swap-places item other)
        (setf (nth at queue) other (nth to queue) item)
        (romacs-agent--dispatch-soon session)
        (romacs-agent--changed session)
        t))))

(defun romacs-agent--clear-queue (session)
  "Take every message out of SESSION's queue, and every one kept for it,
loaded or not."
  ;; One being written goes as it is.
  (dolist (item (romacs-agent-queue session))
    (unless (eq (romacs-agent-item-held item) 'sending) (romacs-agent--dequeue session item)))
  (romacs-agent-store-queued-clear (romacs-agent-id session))
  (romacs-agent-mark (romacs-agent-id session) 'queued nil))

;; What waits in a queue is kept across a restart (romacs#287): the user's
;; prompts and every other item that is all data.  One with a function
;; (a tool's delivery, a send's check) has its own keeping, or none
;; worth having after a restart.

(defun romacs-agent--keepable-p (item)
  "Whether ITEM is all data, so kept across a restart: not a hold's own
prompt either, written at once or not at all."
  (not (or (romacs-agent-item-delivered item) (romacs-agent-item-valid item) (romacs-agent-item-token item))))

(defun romacs-agent--keep-item (session item &optional done)
  "Keep ITEM, waiting in SESSION's queue, across a restart in `DIR/queued.json'
when the agents' state root exists.  Marks the session (`romacs-agent-mark')
and sets ITEM kept only once the durable write succeeds.  DONE, when given,
receives `(ok VALUE)' or `(error ERR)', or `(ok nil)' when nothing is written;
returns that same answer."
  (if (not (and (romacs-agent--keepable-p item) (not (romacs-agent-item-kept item))
                (file-directory-p (romacs-agent--state-root)) (romacs-agent--encodable-p item)))
      (progn (when done (funcall done '(ok nil))) '(ok nil))
    (setf (romacs-agent-item-id item) (or (romacs-agent-item-id item) (romacs-agent--uuid)))
    (let ((result nil))
      (romacs-agent-store-queued-put
       (romacs-agent-id session) item
       (lambda (answer)
         (setq result answer)
         (when (eq (car answer) 'ok)
           (romacs-agent-mark (romacs-agent-id session) 'queued t)
           (setf (romacs-agent-item-kept item) t))
         (when done (funcall done answer))))
      (or result '(ok t)))))

(defun romacs-agent--unkeep-items (session items)
  "Remove ITEMS from SESSION's saved queue in one write.
Clear their kept flags only on success.  Leave the mark while any
message remains on disk, including those of uncertain delivery."
  (let* ((id (romacs-agent-id session))
         (ids (cl-loop for item in items for key = (romacs-agent-item-id item)
                       when (and key (or (romacs-agent-item-kept item)
                                         (and (romacs-agent--keepable-p item)
                                              (file-directory-p (romacs-agent--state-root)))))
                       collect key)))
    (if (null ids) '(ok nil)
      (romacs-agent-store-queued-delete
       id ids
       (lambda (answer)
         (when (eq (car answer) 'ok)
           (dolist (item items) (setf (romacs-agent-item-kept item) nil))
           (unless (or (cl-some #'romacs-agent-item-kept (romacs-agent-queue session))
                       (condition-case nil (romacs-agent-store-queued id)
                         (romacs-agent-store-unread t)))
             (romacs-agent-mark id 'queued nil))))))))

(setq romacs-agent--advance-function #'romacs-agent--advance)

(provide 'romacs-agent-queue)
;;; romacs-agent-queue.el ends here
