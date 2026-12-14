;;; romacs-agent-service-list.el --- Session rows, revisions and watchers  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; An event or store write checks a session's summary and its parent's;
;; when it comes, goes or moves, it also checks its children's summaries.
;; Once a minute at idle, the service checks every session.  A row is
;; made again when its summary changes or a child joins or leaves it.

;;; Code:

(require 'cl-lib)
(require 'romacs-agent)
(require 'romacs-agent-rpc)
(require 'romacs-agent-board)
(require 'romacs-agent-summary)
(require 'romacs-agent-index)
(require 'romacs-agent-service-peer)
(require 'romacs-agent-service-subscriptions)

(defconst romacs-agent-service--text-limit 1024
  "The most characters of each string in a row: a row stays small, and a
session's full title comes with the session.")

(cl-defstruct (romacs-agent-service--list (:constructor romacs-agent-service--list-make) (:copier nil))
  "The session list as served: its REVISION; each id's ROW, and in TEXTS
the (SUMMARY . JSON) it was made from and compared by; the revision
each last changed at (SINCE); the ids REMOVED, each with the revision
it went at; and the CHILDREN of each parent id, a table of their ids."
  (revision 0)
  (rows (make-hash-table :test #'equal))
  (texts (make-hash-table :test #'equal))
  (since (make-hash-table :test #'equal))
  (removed (make-hash-table :test #'equal))
  (children (make-hash-table :test #'equal)))

(defvar romacs-agent-service--list nil "The list as served (`romacs-agent-service--list').")

(defvar romacs-agent-service--refresh-timer nil "Makes the rows that may have changed again, soon.")
(defvar romacs-agent-service--dirty nil "The ids of the sessions whose rows may have changed.")
(defvar romacs-agent-service--store-place nil "Where the store's rows were last looked at (`romacs-agent-rows-since').")
(defvar romacs-agent-service--whole-at 0 "When every session was last checked.")

;;; Rows

(defvar romacs-agent-service--projects (make-hash-table :test #'equal)
  "Each working directory's project name (`romacs-agent-board--project'),
made once: a name is abbreviated through the file system, and a list's
rows share few directories.")

(defun romacs-agent-service--project (cwd)
  (or (gethash cwd romacs-agent-service--projects)
      (puthash cwd (romacs-agent-board--project cwd) romacs-agent-service--projects)))

(defun romacs-agent-service--number (value)
  (if (numberp value) value :null))

(defun romacs-agent-service--text (value)
  "VALUE, a string cut to `romacs-agent-service--text-limit' characters, or null."
  (if (not (stringp value)) :null (if (> (length value) romacs-agent-service--text-limit) (substring value 0 romacs-agent-service--text-limit) value)))

(defun romacs-agent-service-row (summary)
  "The session SUMMARY says (`romacs-agent-summary') as a row (Protocol v1,
The session list), its key the one every view shows; its children are
counted where the rows are kept."
  (romacs-agent-rpc-object
   "id" (romacs-agent-summary-id summary)
   "title" (romacs-agent-service--text (romacs-agent-summary-title summary))
   "cwd" (romacs-agent-service--text (romacs-agent-summary-cwd summary))
   "project" (romacs-agent-service--text (romacs-agent-service--project (romacs-agent-summary-cwd summary)))
   "parent" (romacs-agent-service--text (romacs-agent-summary-parent summary))
   "harness" (symbol-name (romacs-agent-summary-harness summary))
   "provider" (romacs-agent-service--text (romacs-agent-summary-provider summary))
   "model" (romacs-agent-service--text (romacs-agent-summary-model summary))
   "effort" (romacs-agent-service--text (romacs-agent-summary-effort summary))
   "state" (symbol-name (romacs-agent-summary-state summary))
   "key" (symbol-name (romacs-agent-summary-state-key summary))
   "pending" (or (romacs-agent-summary-waiting-count summary) 0)
   "queued" (or (romacs-agent-summary-queue-length summary) 0)
   "activity" (romacs-agent-service--text (romacs-agent-summary-active-tool summary))
   "turn_start" (romacs-agent-service--number (romacs-agent-summary-turn-start summary))
   "input_seq" (or (romacs-agent-summary-input-seq summary) 0)
   "done_seq" (or (romacs-agent-summary-done-seq summary) 0)
   "seen_seq" (or (romacs-agent-summary-seen-seq summary) :null)
   "settled_seq" (or (romacs-agent-summary-settled-seq summary) :null)
   "failed" (if (romacs-agent-summary-failed summary) t :false)
   "last_time" (romacs-agent-service--number (romacs-agent-summary-last-time summary))
   "cost" (romacs-agent-service--number (romacs-agent-summary-cost summary))
   "context_used" (romacs-agent-service--number (romacs-agent-summary-context-used summary))
   "context_window" (romacs-agent-service--number (romacs-agent-summary-context-window summary))
   "workers" (romacs-agent-service--workers summary)
   "children" 0))

(defconst romacs-agent-service--no-workers (romacs-agent-rpc-object "seq" 0 "running" [])
  "Shared `workers' object for loaded sessions at seq 0 with no running workers.")
(defun romacs-agent-service--workers (summary)
  "Running harness work for SUMMARY's session (`seq' and `running'), or `:null'."
  (if-let* ((session (gethash (romacs-agent-summary-id summary) romacs-agent--sessions)))
      (let ((seq (romacs-agent-seq session)) (running (romacs-agent-ui-running-workers session)))
        (if (and (eql seq 0) (null running)) romacs-agent-service--no-workers
          (romacs-agent-rpc-object "seq" seq "running" (if running (vconcat running) []))))
    :null))

(defun romacs-agent-service--parent (row)
  (let ((parent (and row (gethash "parent" row)))) (and (stringp parent) parent)))

(defun romacs-agent-service--rows-of (list ids)
  "Check IDS for updates to LIST, as (ID . SUMMARY), nil for a session gone.
Check each one's parent, whose key follows its workers, and, for one that
came, went or moved, its children, whose keys follow their parent, and
its old parent, whose count changed."
  (let ((rows (romacs-agent-service--list-rows list))
        (children (romacs-agent-service--list-children list))
        (texts (romacs-agent-service--list-texts list))
        (seen (make-hash-table :test #'equal)) (updates nil) (todo ids))
    (while todo
      (let ((id (pop todo)))
        (unless (gethash id seen)
          (puthash id t seen)
          (let* ((summary (romacs-agent-summary id))
                 (parent (and summary (romacs-agent-summary-parent summary)))
                 (was (gethash id rows)) (old (romacs-agent-service--parent was)))
            (when (if summary (not (eq summary (car-safe (gethash id texts)))) was)
              (push (cons id summary) updates))
            (when (stringp parent) (push parent todo))
            (unless (and summary was (equal parent old))
              (when old (push old todo))
              (when-let* ((kids (gethash id children)))
                (maphash (lambda (kid _) (push kid todo)) kids)))))))
    (nreverse updates)))

(defun romacs-agent-service--index-child (children id old new)
  "Move ID from OLD to NEW in the CHILDREN index; either parent may be nil."
  (when-let* ((kids (and old (gethash old children))))
    (remhash id kids)
    (when (zerop (hash-table-count kids)) (remhash old children)))
  (when new
    (puthash id t (or (gethash new children)
                      (puthash new (make-hash-table :test #'equal) children)))))

(defun romacs-agent-service--index-updates (list updates)
  "Build rows from UPDATES to LIST and index their child moves.
UPDATES are (ID . SUMMARY) pairs, with nil summaries for sessions gone.
Return (ID SUMMARY ROW) triples, including affected parents from kept
summaries."
  (let ((rows (romacs-agent-service--list-rows list))
        (children (romacs-agent-service--list-children list))
        (texts (romacs-agent-service--list-texts list))
        (parents (make-hash-table :test #'equal))
        (moves nil)
        (built (cl-loop for (id . summary) in updates
                        collect (list id summary (and summary (romacs-agent-service-row summary))))))
    (pcase-dolist (`(,id ,_ ,row) built)
      (let ((old (romacs-agent-service--parent (gethash id rows)))
            (new (romacs-agent-service--parent row)))
        (unless (equal old new)
          (push (list id old new) moves)
          (when old (puthash old t parents))
          (when new (puthash new t parents)))))
    (dolist (update built)
      (remhash (car update) parents))
    (maphash (lambda (id _)
               (when-let* ((summary (car-safe (gethash id texts))))
                 (push (list id summary (romacs-agent-service-row summary)) built)))
             parents)
    (pcase-dolist (`(,id ,old ,new) (nreverse moves))
      (romacs-agent-service--index-child children id old new))
    built))

(defun romacs-agent-service--apply (list updates)
  "Apply UPDATES, each (ID . SUMMARY), to LIST and count each row's children.
Keep rows whose text changed under a new revision.  Return (REVISION
CHANGED REMOVED), or nil when nothing changed."
  (when updates
    (let ((built (romacs-agent-service--index-updates list updates))
          (rows (romacs-agent-service--list-rows list))
          (texts (romacs-agent-service--list-texts list))
          (children (romacs-agent-service--list-children list))
          (rendered nil)
          (changed nil) (removed nil))
      (pcase-dolist (`(,id ,summary ,row) built)
        (if (null row)
            (when (gethash id rows) (push id removed))
          (let ((kids (gethash id children)))
            (puthash "children" (if kids (hash-table-count kids) 0) row)
            (let ((text (json-serialize row))
                  (previous (gethash id texts)))
              (push (cons id (cons summary text)) rendered)
              (unless (equal text (if (consp previous) (cdr previous) previous))
                (push row changed))))))
      (prog1
          (when (or changed removed)
            (let ((revision (cl-incf (romacs-agent-service--list-revision list))))
              (dolist (row changed)
                (let ((id (gethash "id" row)))
                  (puthash id row rows)
                  (puthash id revision (romacs-agent-service--list-since list))
                  (remhash id (romacs-agent-service--list-removed list))))
              (dolist (id removed)
                (remhash id rows)
                (remhash id texts)
                (remhash id (romacs-agent-service--list-since list))
                (puthash id revision (romacs-agent-service--list-removed list)))
              (list revision changed removed)))
        (dolist (entry rendered)
          (puthash (car entry) (cdr entry) texts))))))

(defun romacs-agent-service--whole-updates (list)
  "Check every session for updates to LIST, as (ID . SUMMARY) pairs.
A served id that is gone has a nil summary."
  (let* ((summaries (romacs-agent-summary nil))
         (texts (romacs-agent-service--list-texts list))
         (seen (make-hash-table :test #'equal :size (length summaries)))
         (updates nil))
    (dolist (summary summaries)
      (let ((id (romacs-agent-summary-id summary)))
        (unless (gethash id seen)
          (puthash id t seen)
          (unless (eq summary (car-safe (gethash id texts)))
            (push (cons id summary) updates)))))
    (maphash (lambda (id _) (unless (gethash id seen) (push (cons id nil) updates)))
             (romacs-agent-service--list-rows list))
    updates))

;;; Refresh and notify

(defun romacs-agent-service--refresh (&optional whole)
  "Check dirty sessions, or every session when WHOLE, for row changes.
Tell watchers what changed and each session's subscribers its row."
  (when (timerp romacs-agent-service--refresh-timer) (cancel-timer romacs-agent-service--refresh-timer))
  (setq romacs-agent-service--refresh-timer nil)
  (when romacs-agent-service--list
    (let* ((list romacs-agent-service--list)
           (taken (prog1 romacs-agent-service--dirty (setq romacs-agent-service--dirty nil)))
           (result (condition-case err
                       (romacs-agent-service--apply
                        list (if whole (romacs-agent-service--whole-updates list)
                               (romacs-agent-service--rows-of list (delete-dups (copy-sequence taken)))))
                     ((error quit)
                      (setq romacs-agent-service--dirty (append taken romacs-agent-service--dirty))
                      (signal (car err) (cdr err))))))
      (pcase-let ((`(,revision ,changed ,removed) result))
        (when whole (setq romacs-agent-service--whole-at (float-time)))
        (when (and revision (romacs-agent-service--listening-p))
          (romacs-agent-service--tell revision changed removed)
          (mapc #'romacs-agent-service--row-changed changed))))))

(defun romacs-agent-service--tell (revision changed removed)
  "Tell the watchers the list's REVISION: the rows CHANGED, the ids REMOVED;
too big for one message, that it is stale, and they ask for what changed."
  (let ((message (romacs-agent-rpc-notification
                  "agents/sessions.changed"
                  (romacs-agent-rpc-object "revision" revision "rows" (vconcat changed)
                                           "removed" (vconcat removed)))))
    (when (> (string-bytes (json-serialize message)) romacs-agent-rpc-message-limit)
      (setq message (romacs-agent-rpc-notification
                     "agents/sessions.changed" (romacs-agent-rpc-object "revision" revision "stale" t))))
    (dolist (rpc romacs-agent-service--peers)
      (when (romacs-agent-service--peer-watching (romacs-agent-rpc-data rpc))
        (romacs-agent-rpc-send rpc message)))))

(defun romacs-agent-service--listening-p ()
  "Whether a peer watches the list or has a session open."
  (cl-loop for rpc in romacs-agent-service--peers
           for peer = (romacs-agent-rpc-data rpc)
           thereis (or (romacs-agent-service--peer-watching peer)
                       (not (hash-table-empty-p (romacs-agent-service--peer-open peer))))))

(defun romacs-agent-service--catch-up ()
  "Refresh the kept rows before answering the first reader after a gap."
  (unless (romacs-agent-service--listening-p)
    (let ((place (and romacs-agent-rows-since
                      (if romacs-agent-rows-place
                          (funcall romacs-agent-rows-place)
                        (cdr (funcall romacs-agent-rows-since nil))))))
      (romacs-agent-service--refresh t)
      (setq romacs-agent-service--store-place place))))

(defun romacs-agent-service--refresh-soon ()
  (unless romacs-agent-service--refresh-timer
    (setq romacs-agent-service--refresh-timer
          (run-at-time 0.1 nil (lambda ()
                                (setq romacs-agent-service--refresh-timer nil)
                                (when (romacs-agent-service--listening-p)
                                  (romacs-agent-service--refresh)))))))

(defun romacs-agent-service--reconcile-ids ()
  "Queue ids whose membership or summary changed outside the event stream."
  (let* ((ids (romacs-agent-index-ids))
         (list romacs-agent-service--list)
         (texts (romacs-agent-service--list-texts list))
         dirty)
    (romacs-agent-summary--still)
    (maphash (lambda (id _) (puthash id t ids)) romacs-agent--sessions)
    (maphash (lambda (id _)
               (let* ((kept (gethash id romacs-agent--summaries))
                      (stamp (car kept))
                      (loaded (gethash id romacs-agent--sessions)))
                 (unless (and kept
                              (eq (cddr kept) (car-safe (gethash id texts)))
                              (if loaded (eq loaded stamp)
                                (and (consp stamp)
                                     (not (member (nth 8 stamp) '("starting" "running" "waiting-approval"))))))
                   (push id dirty))))
             ids)
    (maphash (lambda (id _) (unless (gethash id ids) (push id dirty))) texts)
    (setq romacs-agent-service--dirty (append dirty romacs-agent-service--dirty)
          romacs-agent-service--whole-at (float-time))
    (when romacs-agent-service--dirty (romacs-agent-service--refresh-soon))))

;;; Watching, paging

(defun romacs-agent-service--watch (rpc params)
  "`agents/sessions.watch': every row, or, with SINCE a revision of this
generation (GENERATION names the one it is of), those changed after it
and the ids removed after it."
  (romacs-agent-service--catch-up)
  (let* ((list romacs-agent-service--list)
         (since (gethash "since" params))
         (since (and (integerp since) (equal (gethash "generation" params) romacs-agent-service--generation)
                     (<= since (romacs-agent-service--list-revision list))
                     since))
         (rows nil) (removed nil))
    (maphash (lambda (id row)
               (when (or (null since) (> (gethash id (romacs-agent-service--list-since list) 0) since))
                 (push row rows)))
             (romacs-agent-service--list-rows list))
    (when since
      (maphash (lambda (id revision) (when (> revision since) (push id removed)))
               (romacs-agent-service--list-removed list)))
    (setf (romacs-agent-service--peer-watching (romacs-agent-rpc-data rpc)) t)
    (romacs-agent-service--paged rpc (list :revision (romacs-agent-service--list-revision list)
                                           :reset (null since) :rows rows :removed removed))))

(defun romacs-agent-service--paged (rpc state)
  "STATE, a list reply's (:revision :reset :rows :removed), as one reply:
whole units (rows, then removed ids) up to the budget, at least one, and
a token continuing it."
  (let ((budget romacs-agent-service--unit-budget)
        (rows (plist-get state :rows)) (removed (plist-get state :removed))
        (taken-rows nil) (taken-removed nil) (first t))
    (cl-flet ((fits (unit) (let ((bytes (string-bytes (json-serialize unit))))
                             (when (or first (<= bytes budget))
                               (setq budget (- budget bytes) first nil)
                               t))))
      (while (and rows (fits (car rows))) (push (pop rows) taken-rows))
      (unless rows
        (while (and removed (fits (car removed))) (push (pop removed) taken-removed))))
    (romacs-agent-rpc-object
     "revision" (plist-get state :revision) "reset" (if (plist-get state :reset) t :false)
     "rows" (vconcat (nreverse taken-rows))
     "removed" (vconcat (nreverse taken-removed))
     ;; The rest continues this reply: no reset again.
     "more" (if (or rows removed)
                (romacs-agent-service--token rpc (list :revision (plist-get state :revision) :reset nil
                                                       :rows rows :removed removed))
              :null))))

(defun romacs-agent-service--page (rpc params)
  "`agents/page': the rest of a paged reply, by its token."
  (let* ((peer (romacs-agent-rpc-data rpc))
         (token (gethash "more" params))
         (entry (assoc token (romacs-agent-service--peer-tokens peer))))
    (setf (romacs-agent-service--peer-tokens peer) (delq entry (romacs-agent-service--peer-tokens peer)))
    (if (or (null entry) (> (- (float-time) (cadr entry)) romacs-agent-service--token-life))
        (romacs-agent-service--fail -32017 "stale" "The token expired: start the call again")
      (let ((state (cddr entry)))
        (funcall (or (plist-get state :page) #'romacs-agent-service--paged) rpc state)))))

(provide 'romacs-agent-service-list)
;;; romacs-agent-service-list.el ends here
