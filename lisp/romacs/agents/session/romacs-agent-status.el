;;; romacs-agent-status.el --- State and rank of sessions and their workers  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; The board, chat header and task summaries all classify sessions here.
;; Read worker rows as the last event batch left them.

;;; Code:

(require 'cl-lib)
(require 'romacs-agent-drivers)
(require 'romacs-agent-watch-state)

(defvar romacs-agent-ui--unloaded-waiting (make-hash-table :test #'equal)
  "Persisted session IDs with live descendants, updated by the worker batch.")

(defun romacs-agent-ui--put-unloaded-waiting (id live)
  "Say whether session ID, not loaded, waits on a worker LIVE
\(`romacs-agent-ui--unloaded-waiting'): its summary's state follows."
  (if live (puthash id t romacs-agent-ui--unloaded-waiting) (remhash id romacs-agent-ui--unloaded-waiting))
  (romacs-agent--summary-stale id))

(defconst romacs-agent-ui--states
  (seq-map-indexed
   (lambda (state rank) (append state (list rank)))
   '((approval approval "Needs approval" romacs-agent-approval)
     (question question "Asks you" romacs-agent-approval)
     (failed failure "Failed" romacs-agent-error)
     (working working "Working" romacs-agent-running)
     (waiting waiting "Waiting on its workers" romacs-agent-running)
     (queued message "Waiting on its queued messages" romacs-agent-running)
     (watching watching "Waiting on job" romacs-agent-running)
     (limited limited "At its usage limit" romacs-agent-limited)
     (completed completed "Completed" romacs-agent-done)
     ;; Nothing to say: no glyph.
     (idle nil "Idle" romacs-agent-dim)
     (detached detached "Detached" romacs-agent-dim)
     (unstarted failure "Never started" romacs-agent-error)
     (ended ended "Ended" romacs-agent-dim)
     (history history "History" romacs-agent-dim)
     (settled nil "Settled" romacs-agent-dim)))
  "Every state a session or its worker is in, as (KEY GLYPH WORD FACE
RANK), GLYPH its mark's role (`romacs-agent-glyph-alist'), RANK its
place here.")

(defconst romacs-agent-ui--live-keys '(approval question working waiting queued watching)
  "The states something still goes on in.")

(defun romacs-agent-ui--state-of (key &optional unit)
  "The state KEY names, with words for UNIT when watching it."
  (let ((state (assq key romacs-agent-ui--states)))
    (if (and (eq key 'watching) unit)
        (pcase-let ((`(,name ,glyph ,_ ,face ,rank) state))
          (list name glyph (romacs-agent-watch-label unit) face rank))
      state)))

(defun romacs-agent-ui--rank (key)
  (nth 4 (romacs-agent-ui--state-of key)))

(defun romacs-agent-ui--news-p (key)
  "Whether state KEY reports news about a turn or its workers."
  (and (not (memq key '(queued watching)))
       (< (romacs-agent-ui--rank key) (romacs-agent-ui--rank 'idle))))

(defun romacs-agent-ui--live-rows-p (rows)
  "Whether a ranked worker row in ROWS is live."
  (let ((last (romacs-agent-ui--rank 'watching)))
    (cl-loop for row in rows
             while (<= (romacs-agent-ui--row-rank row) last)
             thereis (memq (plist-get row :key) romacs-agent-ui--live-keys))))

(defun romacs-agent-ui--workers-live-p (session)
  "Whether one of SESSION's workers still goes on."
  (or (romacs-agent-ui--live-rows-p (romacs-agent-children-rows session))
      (and (not (gethash (romacs-agent-id session) romacs-agent--sessions))
           (gethash (romacs-agent-id session) romacs-agent-ui--unloaded-waiting))))

(defun romacs-agent-ui--state-key (session)
  "SESSION's state key (`romacs-agent-ui--states'), from its data alone:
its workers' as their rows were last made.  What goes on comes first,
then a settled session says nothing more.  A delegated session's
completion went to its parent: not news to the user."
  (let* ((state (romacs-agent-state session))
         (next (not (or (eq state 'ended) (romacs-agent-failed session) (romacs-agent-cancelled session)))))
    (cond ((eql (romacs-agent-settled-seq session) romacs-agent--inactive-settlement) 'settled)
          ((eq state 'waiting-approval)
           (let ((questions (romacs-agent-questions session)))
             (if (and questions (not (seq-difference (romacs-agent-asks session) questions))) 'question 'approval)))
          ;; Its turn ended failed at the limit: the limit says more.
          ((and (romacs-agent-limited session) (not (memq state '(starting running)))
                (not (romacs-agent-cancelled session)) (not (romacs-agent-settled-p session)))
           'limited)
          ;; Cancelled, its failure is the user's own doing.
          ((and (romacs-agent-failed session) (romacs-agent-unseen-p session) (not (romacs-agent-cancelled session)))
           'failed)
          ((and (memq state '(starting running)) (romacs-agent--background-waiting-p session))
           (if (romacs-agent-watch-unit session) 'watching 'waiting))
          ((memq state '(starting running)) 'working)
          ((romacs-agent-plan-offer-waits session) 'question)
          ((eq state 'history) 'history)
          ;; Failed or cancelled, what its next turns wait on says less.
          ((and next (> (or (romacs-agent-queue-length session) 0) 0)) 'queued)
          ((and next (romacs-agent-watch-waits session)) 'watching)
          ((romacs-agent-ui--workers-live-p session) 'waiting)
          ((romacs-agent-settled-p session) 'settled)
          ((romacs-agent-cancelled session) 'ended)
          ((eq state 'detached) 'detached)
          ((eq state 'unstarted) 'unstarted)
          ((and (romacs-agent-unseen-p session) (not (romacs-agent-failed session))
                (not (plist-get (romacs-agent-options session) :parent)))
           'completed)
          ((eq state 'ended) 'ended)
          (t 'idle))))

(defun romacs-agent-ui--shown-key (key parent done failed)
  "A session's state KEY (`romacs-agent-ui--state-key') as every view shows
it: a delegated one whose PARENT is known and whose turn ended well
\(DONE past 0, not FAILED) is done, where its parent's user reads it."
  (if (and (eq key 'idle) parent (> done 0) (not failed)) 'completed key))

(defun romacs-agent-ui--status-key (word)
  "A task's status WORD, as `romacs-agent-tools--status' or a harness
task's row says it, as a state key."
  (pcase word
    ((or "running" "starting") 'working)
    ("waiting" 'approval)
    ("limited" 'limited)
    ("failed" 'failed)
    ("completed" 'completed)
    ((or "idle" "detached") (intern word))
    (_ 'ended)))

;; A row's :key is its state's (`romacs-agent-ui--states'), made with
;; the rows: drawing, ranking and its parent's state only read it.

(defun romacs-agent-ui--child-row (child)
  "Delegated session CHILD as a row: its state's :key, and the one it
shows once nothing goes on in it, :inactive."
  (let* ((key (if (romacs-agent-settled-p child) 'settled (romacs-agent-ui--state-key child)))
         (unit (and (eq key 'watching) (romacs-agent-watch-unit child))))
    (list :session child :key key :inactive (romacs-agent-ui--inactive-key child key)
          :title (romacs-agent-title child) :time (romacs-agent-last-time child)
          :unit unit :activity (and unit (nth 2 (romacs-agent-ui--state-of key unit))))))

(defun romacs-agent-ui--inactive-key (session key)
  "The state SESSION, whose state is KEY, shows once nothing goes on in it."
  (cond ((or (memq key '(failed unstarted)) (romacs-agent-failed session)) 'failed)
        ((> (romacs-agent-done-seq session) 0) 'completed)
        (t 'idle)))

(defun romacs-agent-ui--row-key (row)
  "Harness task ROW's state key, by its status: a failure is news until a
turn of its session starts, a completion never (its session's turn tells it)."
  (let ((key (romacs-agent-ui--status-key (plist-get row :state))))
    (if (or (eq key 'completed) (and (eq key 'failed) (not (plist-get row :unseen)))) 'idle key)))

(defun romacs-agent-ui--row-rank (row)
  (romacs-agent-ui--rank (plist-get row :key)))

(provide 'romacs-agent-status)
;;; romacs-agent-status.el ends here
