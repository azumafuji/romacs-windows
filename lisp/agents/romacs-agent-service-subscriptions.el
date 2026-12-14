;;; romacs-agent-service-subscriptions.el --- Live session events and pending requests  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Each connection's subscription to a session is its own: the seq its
;; live events follow from (CUTOFF: a unit at or below it, a replay's, is
;; never sent it) and the REVISION its notices are numbered by.  A live
;; unit carries its seq alone: it is a record past the open's cursor,
;; of the run the open saw; the epoch and adapter that history is read
;; under come with the open and each page.  Sending reads nothing.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'romacs-agent)
(require 'romacs-agent-rpc)
(require 'romacs-agent-events)
(require 'romacs-agent-wire)
(require 'romacs-agent-service-peer)

(defvar romacs-agent-service--units (make-hash-table :test #'equal)
  "Each subscribed session's record unit under way: its events, last first.")

(defvar romacs-agent-service--attributed (make-hash-table :test #'equal)
  "Who answered each request, by (SESSION . HARNESS-ID): its attributed
event, kept from its note until the request leaves.")

(defconst romacs-agent-service--string-limit (* 64 1024)
  "The most bytes of one string in an event as sent: the rest is cut, the
event saying how long it was (Framing).")

(defconst romacs-agent-service--unit-limit (* 256 1024)
  "The most bytes of one record unit's events as sent.")

(cl-defstruct (romacs-agent-service--subscription (:constructor romacs-agent-service--subscription-make)
                                                  (:copier nil))
  "A connection's subscription to a session: its CUTOFF seq, REVISION,
and the requests it was told are PENDING, by harness id."
  cutoff (revision 0) (pending (make-hash-table :test #'equal)))

(defun romacs-agent-service--subscriptions (id)
  "Each (RPC . SUBSCRIPTION) to session ID."
  (delq nil (mapcar (lambda (rpc)
                      (let ((subscription (gethash id (romacs-agent-service--peer-open (romacs-agent-rpc-data rpc)))))
                        (and subscription (cons rpc subscription))))
                    romacs-agent-service--peers)))

(defun romacs-agent-service--notify (rpc subscription id method params)
  "Send RPC, subscribed to session ID, METHOD with PARAMS (a table; the
session and the subscription's next revision put in it)."
  (puthash "session" id params)
  (puthash "revision" (cl-incf (romacs-agent-service--subscription-revision subscription)) params)
  (romacs-agent-rpc-send rpc (romacs-agent-rpc-notification method params)))

;;; Cursors

(defvar romacs-agent-service--adapters (make-hash-table :test #'eq)
  "Each harness's adapter version, made once (`romacs-agent-service--adapter').")

(defun romacs-agent-service--adapter (harness)
  "The adapter version of HARNESS: a digest of its driver's source and of
the event schema, so a client holding another's events reads them again
\(Cursors).  A driver with no source found says so in its version."
  (or (gethash harness romacs-agent-service--adapters)
      (puthash harness
               (let ((file (locate-library (format "romacs-agent-%s.el" harness) t)))
                 (if (and file (file-readable-p file))
                     (substring (secure-hash 'sha256 (concat (prin1-to-string romacs-agent-wire-events)
                                                             (with-temp-buffer (insert-file-contents file) (buffer-string))))
                                0 16)
                   (format "%s-unknown" harness)))
               romacs-agent-service--adapters)))

(defun romacs-agent-service--epoch (session)
  "SESSION's epoch: the run of its host its `status.json' names
\(`hostRun'), or 0 before any.  A new run's records go on from a ring or
a journal begun anew, not from what a reader of the last run held."
  (or (and-let* ((status (romacs-agent--read-status session))
                 (run (gethash "hostRun" status))
                 ((stringp run)))
        run)
      0))

(defun romacs-agent-service--cursor (session seq)
  "The cursor at SEQ of SESSION's records."
  (romacs-agent-rpc-object "seq" seq "epoch" (romacs-agent-service--epoch session)
                           "adapter" (romacs-agent-service--adapter (romacs-agent-harness session))))

(defun romacs-agent-service--last-seq (session)
  "The seq of SESSION's last record as kept, store, journal or ring: what an
open answers, whatever the editor has folded so far."
  (cond
   ((romacs-agent-events-p session)
    (1- (romacs-agent--journal-end session)))
   ((and-let* ((dir (romacs-agent-dir session))
               (journal (expand-file-name "journal.jsonl" dir))
               (seq (romacs-agent-store--last-seq journal)))
      seq))
   (t
    (max (or (and (integerp (romacs-agent-seq session)) (romacs-agent-seq session)) 0)
         (or (and-let* ((status (romacs-agent--read-status session))
                        (seq (gethash "seq" status))
                        ((integerp seq)))
               seq)
             0)))))

;;; Event size limits

(defun romacs-agent-service--pointer (path key)
  "PATH, a JSON Pointer, and KEY below it (~ and / escaped)."
  (concat path "/" (replace-regexp-in-string "/" "~1" (replace-regexp-in-string "~" "~0" key t t) t t)))

(defun romacs-agent-service--cut (value limit cut path)
  "VALUE, a sent event's or a part of one at PATH (a JSON Pointer), with
each string over LIMIT bytes cut to its first LIMIT; each cut's pointer
and length pushed to CUT, a cons whose car holds them."
  (cond ((and (stringp value) (> (string-bytes value) limit))
         (push (cons path (string-bytes value)) (car cut))
         (let ((end (min (length value) limit)))
           (while (> (string-bytes (substring value 0 end)) limit)
             (setq end (- end (max 1 (/ (- (string-bytes (substring value 0 end)) limit) 4)))))
           (substring value 0 end)))
        ((hash-table-p value)
         (let ((copy (make-hash-table :test #'equal :size (hash-table-count value))))
           (maphash (lambda (key item)
                      (puthash key (romacs-agent-service--cut item limit cut (romacs-agent-service--pointer path key)) copy))
                    value)
           copy))
        ((vectorp value)
         (let ((i -1))
           (vconcat (mapcar (lambda (item)
                              (romacs-agent-service--cut item limit cut (romacs-agent-service--pointer
                                                                       path (number-to-string (cl-incf i)))))
                            value))))
        (t value)))

(defun romacs-agent-service--sendable-p (events)
  "Whether EVENTS can be sent as a notification's: within the unit's limit,
and encodable where they stand in it (a harness's JSON may nest too deep)."
  (condition-case nil
      (<= (string-bytes (json-serialize (romacs-agent-rpc-notification
                                         "agents/event" (romacs-agent-rpc-object "events" events))))
          romacs-agent-service--unit-limit)
    (error nil)))

(defun romacs-agent-service--asked (session events)
  "EVENTS with what the protocol says of SESSION's requests: the run each
approval, answer and who gave it was asked in, and whether this editor's
policy answers an approval (the policy runs here alone)."
  (mapcar (lambda (event)
            (if (memq (plist-get event :type) '(approval answered attributed))
                (append event (list :run (plist-get (romacs-agent-driver-state session) :run))
                        (and (eq (plist-get event :type) 'approval)
                             (list :policy (romacs-agent--auto-answer-p session event))))
              event))
          events))

(defun romacs-agent-service--bounded (events &optional session)
  "EVENTS, SESSION's, as sent, a vector of wire objects, within the unit's
limit (`romacs-agent-service--asked' of SESSION when given): each
string cut to the string limit, then to less while the unit is over, an
event with a cut string naming each by its JSON Pointer under `truncated',
with the length it had.  A unit still over, or not encodable, is
`oversize': its events are not sent."
  (or (ignore-errors
        (let ((unit (romacs-agent-wire-unit (if session (romacs-agent-service--asked session events) events))))
          (cl-loop for limit in (list romacs-agent-service--string-limit 8192 1024)
                   for bounded = (vconcat (mapcar (lambda (event)
                                                    (let* ((cut (list nil))
                                                           (sent (romacs-agent-service--cut event limit cut "")))
                                                      (when (car cut)
                                                        (let ((lengths (make-hash-table :test #'equal)))
                                                          (pcase-dolist (`(,path . ,bytes) (car cut)) (puthash path bytes lengths))
                                                          (puthash "truncated" lengths sent)))
                                                      sent))
                                                  unit))
                   when (romacs-agent-service--sendable-p bounded)
                   return bounded)))
      'oversize))

;;; Live events

(defun romacs-agent-service--send-unit (rpc subscription id seq sent &optional gap)
  "Send RPC SENT (`romacs-agent-service--bounded''s) as session ID's record
unit at SEQ, with GAP, (AFTER . UPTO), when given; its cutoff moves to SEQ."
  (let ((params (romacs-agent-rpc-object "seq" seq)))
    (setf (romacs-agent-service--subscription-cutoff subscription) seq)
    (when gap (puthash "gap" (romacs-agent-rpc-object "after" (car gap) "upto" (cdr gap)) params))
    (if (eq sent 'oversize)
        (progn (puthash "events" [] params) (puthash "oversize" t params))
      (puthash "events" sent params))
    (romacs-agent-service--notify rpc subscription id "agents/event" params)))

(defun romacs-agent-service--unit-event (id session event)
  "Keep SESSION's EVENT for its record unit, sent once whole (its last
event) to each subscription past whose cutoff it is.  Only the session
the editor has loaded: a replay's copy shares its id, and is no live
event."
  ;; Who answered is said a unit before the answer: kept until it leaves.
  (when (and (eq (plist-get event :type) 'attributed) (eq session (romacs-agent-loaded id)))
    (puthash (cons id (plist-get event :request-id)) event romacs-agent-service--attributed))
  (when-let* (((eq session (romacs-agent-loaded id)))
              (seq (plist-get event :seq))
              (subscriptions (romacs-agent-service--subscriptions id)))
    (push event (gethash id romacs-agent-service--units))
    (when (plist-get event :last)
      (let ((events (nreverse (gethash id romacs-agent-service--units))))
        ;; Taken before it is encoded: a failure never leaves it for the next.
        (remhash id romacs-agent-service--units)
        (let ((sent (romacs-agent-service--bounded events session))
              (pending (romacs-agent-service--requests
                        session events (romacs-agent-service--subscription-pending (cdar subscriptions)))))
          (pcase-dolist (`(,rpc . ,subscription) subscriptions)
            (when (and (> seq (romacs-agent-service--subscription-cutoff subscription)) (not (equal sent [])))
              (romacs-agent-service--send-unit rpc subscription id seq sent))
            ;; What it waits on, whatever its cutoff: a request kept by the
            ;; open's cursor may be folded only now.
            (romacs-agent-service--pending-changed rpc subscription session pending events))))))
  (when (and (plist-get event :last) (> (hash-table-count romacs-agent-service--attributed) 0)
             (eq session (romacs-agent-loaded id)))
    (romacs-agent-service--attributed-gone session)))

(defun romacs-agent-service--attributed-gone (session)
  "Let go of who answered SESSION's requests it no longer waits on, at a
unit's end, after its subscribers were told: whoever follows it."
  (let ((id (romacs-agent-id session)) (approvals (romacs-agent-approvals session)))
    (maphash (lambda (key _)
               (when (and (equal (car key) id) (not (and (hash-table-p approvals) (gethash (cdr key) approvals))))
                 (remhash key romacs-agent-service--attributed)))
             (copy-hash-table romacs-agent-service--attributed))))

;;; Pending requests

(cl-defstruct (romacs-agent-service--request (:constructor romacs-agent-service--request-make)
                                             (:copier nil))
  "An approval's immutable RAW value, decoded EVENT, and bounded WIRE request."
  raw event wire)

(defun romacs-agent-service--request-project (session id raw events)
  "Project SESSION's approval ID with RAW content and any live EVENTS."
  (let* ((live (cl-find-if (lambda (event)
                            (and (eq (plist-get event :type) 'approval)
                                 (equal (plist-get event :request-id) id)))
                          events))
         (event (car (romacs-agent-service--asked
                      session (list (or live (romacs-agent-request-event session id raw)))))))
    (romacs-agent-service--request-make
     :raw raw :event event
     :wire (romacs-agent-service--bounded-request (romacs-agent-wire-request event)))))

(defun romacs-agent-service--request-kept (kept id raw)
  "The projection in KEPT of the approval ID with unchanged RAW content."
  (when-let* ((kept) (request (gethash id kept))
              ((eq raw (romacs-agent-service--request-raw request))))
    request))

(defun romacs-agent-service--requests (session &optional events kept)
  "Project SESSION's pending approvals, reusing the unchanged entries in KEPT.
Use EVENTS' own approval when available, with its time."
  (let* ((approvals (romacs-agent-approvals session))
         (unchanged (and kept (= (hash-table-count kept) (hash-table-count approvals))
                         (cl-loop for id being the hash-keys in approvals using (hash-values raw)
                                  always (romacs-agent-service--request-kept kept id raw)))))
    (if unchanged kept
      (let ((requests (make-hash-table :test #'equal)))
        (maphash (lambda (id raw)
                   (puthash id (or (romacs-agent-service--request-kept kept id raw)
                                   (romacs-agent-service--request-project session id raw events))
                            requests))
                 approvals)
        requests))))

(defun romacs-agent-service--bounded-request (request)
  "REQUEST as sent, within one message's limit: its strings cut as an
event's are, the cuts named under `truncated'; still over, its handle,
kind and since alone, `oversize'."
  (or (cl-loop for limit in (list romacs-agent-service--string-limit 8192 1024)
               for cut = (list nil)
               for sent = (romacs-agent-service--cut request limit cut "")
               when (car cut)
               do (let ((lengths (make-hash-table :test #'equal)))
                    (pcase-dolist (`(,path . ,bytes) (car cut)) (puthash path bytes lengths))
                    (puthash "truncated" lengths sent))
               when (ignore-errors (<= (string-bytes (json-serialize sent)) romacs-agent-service--unit-limit))
               return sent)
      (romacs-agent-rpc-object "handle" (gethash "handle" request) "kind" (gethash "kind" request)
                               "since" (gethash "since" request) "oversize" t)))

(defun romacs-agent-service--pending-page (rpc state)
  "STATE's requests, its :rest, as one reply's pending: whole requests
within a unit's budget, at least one, and a token continuing it."
  (let ((budget romacs-agent-service--unit-budget) (rest (plist-get state :rest)) (taken nil) (first t))
    (while (and rest (let ((bytes (string-bytes (json-serialize (car rest)))))
                       (when (or first (<= bytes budget)) (setq budget (- budget bytes) first nil) t)))
      (push (pop rest) taken))
    (romacs-agent-rpc-object
     "pending" (vconcat (nreverse taken))
     "more" (if rest (romacs-agent-service--token rpc (list :page #'romacs-agent-service--pending-page :rest rest)) :null))))

(defun romacs-agent-service--resolution (session id events)
  "How SESSION's request ID left, as EVENTS, the record unit it left in,
say, and who answered it, its note's (kept since it came):
`pending.resolved''s params but the session's and its revision's."
  (let ((answered (cl-find-if (lambda (event) (and (eq (plist-get event :type) 'answered) (equal (plist-get event :request-id) id)))
                              events))
        (attributed (or (cl-find-if (lambda (event) (and (eq (plist-get event :type) 'attributed) (equal (plist-get event :request-id) id)))
                                    events)
                        (gethash (cons (romacs-agent-id session) id) romacs-agent-service--attributed))))
    (romacs-agent-rpc-object
     "how" (cond ((and answered (plist-get answered :behavior)) "answered")
                 (answered "harness")
                 ((cl-find 'exit events :key (lambda (event) (plist-get event :type))) "exit")
                 ((cl-find 'done events :key (lambda (event) (plist-get event :type))) "turn-end")
                 (t "harness"))
     "actor" (let ((actor (plist-get attributed :actor)))
               ;; Who answered as recorded, else who settled it.
               (romacs-agent-rpc-object "kind" (cond ((plist-get actor :kind))
                                                     ((null answered) "harness")
                                                     ((plist-get answered :behavior) "unknown")
                                                     (t "harness"))
                                        "login" (or (plist-get actor :login) :null)
                                        "client" (or (plist-get actor :client) :null)))
     "decision" (or (plist-get attributed :decision) (plist-get answered :behavior) :null)
     "scope" (or (plist-get attributed :scope) :null)
     "reason" (or (plist-get attributed :reason) :null)
     "answers" (or (plist-get attributed :answers) (plist-get answered :answers) :null))))

(defun romacs-agent-service--request-handle (request)
  "The wire handle of a projected REQUEST."
  (gethash "handle" (romacs-agent-service--request-wire request)))

(defun romacs-agent-service--pending-changed (rpc subscription session now events)
  "Tell RPC what changed from SUBSCRIPTION's pending requests to NOW.
SESSION and EVENTS, if any, describe how a request was resolved."
  (let ((known (romacs-agent-service--subscription-pending subscription))
        (id (romacs-agent-id session)))
    (unless (eq known now)
      (maphash (lambda (harness-id asked)
                 (let ((next (gethash harness-id now))
                       (handle (romacs-agent-service--request-handle asked)))
                   (when (or (null next)
                             (not (equal (gethash "run" handle)
                                         (gethash "run" (romacs-agent-service--request-handle next)))))
                     (let ((params (romacs-agent-service--resolution session harness-id events)))
                       (puthash "handle" handle params)
                       (romacs-agent-service--notify rpc subscription id "agents/pending.resolved" params)))))
               known)
      (maphash (lambda (harness-id asked)
                 (unless (romacs-agent-service--request-kept known harness-id (romacs-agent-service--request-raw asked))
                   (romacs-agent-service--notify
                    rpc subscription id "agents/pending.added"
                    (romacs-agent-rpc-object "request" (romacs-agent-service--request-wire asked)))))
               now)
      (setf (romacs-agent-service--subscription-pending subscription) now))))

(defun romacs-agent-service--loaded (session _manifest)
  "SESSION is loaded, its records folded to its seq with no events raised
\(a worker's fold, a journal read with no supervisor): each subscription
whose cutoff is behind is sent that gap at once, an event of no events.
It reads nothing."
  (when-let* ((id (romacs-agent-id session))
              (seq (romacs-agent-seq session))
              ((integerp seq))
              (subscriptions (romacs-agent-service--subscriptions id))
              (pending (romacs-agent-service--requests
                        session nil (romacs-agent-service--subscription-pending (cdar subscriptions)))))
    (pcase-dolist (`(,rpc . ,subscription) subscriptions)
      (let ((cutoff (romacs-agent-service--subscription-cutoff subscription)))
        (when (> seq cutoff)
          (romacs-agent-service--send-unit rpc subscription id seq [] (cons cutoff seq)))
        ;; A fold may reach a request kept by the open's cursor only now.
        (romacs-agent-service--pending-changed rpc subscription session pending nil)))))

(defun romacs-agent-service--row-changed (row)
  "Tell the subscribers of ROW's session its row."
  (let ((id (gethash "id" row)))
    (pcase-dolist (`(,rpc . ,subscription) (romacs-agent-service--subscriptions id))
      (romacs-agent-service--notify rpc subscription id "agents/session.changed"
                                    (romacs-agent-rpc-object "row" row)))))

(defun romacs-agent-service--close (rpc params)
  "`agents/session.close': session ID's subscription let go."
  (let ((id (gethash "id" params)))
    (remhash id (romacs-agent-service--peer-open (romacs-agent-rpc-data rpc)))
    (unless (romacs-agent-service--subscriptions id) (remhash id romacs-agent-service--units))
    (romacs-agent-rpc-object)))

(provide 'romacs-agent-service-subscriptions)
;;; romacs-agent-service-subscriptions.el ends here
