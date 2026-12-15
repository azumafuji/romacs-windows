;;; romacs-agent-kept.el --- Kept session state snapshots and restore -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Persisted session-state snapshots and
;; session reconstruction on startup (`romacs-agent--load').

;;; Code:

(require 'cl-lib)
(require 'json)
(require 'seq)
(require 'romacs-agent)
(require 'romacs-agent-record)
(require 'romacs-agent-events)

(defvar romacs-agent-loaded-functions)
(declare-function romacs-agent--to-load "romacs-agent-fold" (dirs &optional few))
(declare-function romacs-agent-index-session "romacs-agent-index" (id))
(declare-function romacs-agent-tools--woken "romacs-agent-wake" (session))
(declare-function romacs-agent-tools--wake-replayed "romacs-agent-reap" (session))
(declare-function romacs-agent-tools--owed-paid "romacs-agent-wake" (session))
(defvar romacs-agent--drain-turn)

;;; A new server

(defun romacs-agent--of-manifest (dir manifest)
  "The session MANIFEST, DIR's, records, as nothing of its journal is
folded yet."
  (let ((session
         (romacs-agent--make
          :id (gethash "id" manifest)
          ;; Its records from the first are read under the harness they began
          ;; in; each switch they hold moves it on (`romacs-agent-switch-harness').
          :harness (intern (or (gethash "startHarness" manifest) (gethash "harness" manifest)))
          ;; Sessions recorded before instances ran the harness's default.
          :provider (or (gethash "provider" manifest) (gethash "harness" manifest))
          :config-dir (gethash "configDir" manifest)
          :options (romacs-agent--options-of (gethash "options" manifest))
          :pending-selection (when-let* ((switch (romacs-agent--selection-of (gethash "switch" manifest))))
                               (append (list :state 'armed) switch))
          :imported (let ((imported (gethash "imported" manifest)))
                      (and (hash-table-p imported)
                           (list :path (gethash "path" imported) :size (gethash "size" imported)
                                 :harness (and (stringp (gethash "harness" imported)) (intern (gethash "harness" imported))))))
          :harness-session (gethash "harnessSession" manifest)
          :cancelled (file-exists-p (expand-file-name "cancelled" dir))
          ;; Should attaching fail, the journal is read from its start
          ;; (from where its kept state ends, once that is back).
          :journal-start 0
          :cwd (gethash "cwd" manifest) :title (gethash "title" manifest)
          ;; Earlier records named a session "<dir> <id>": generated.
          :title-auto (romacs-agent--title-auto-of (gethash "titleAuto" manifest :absent)
                                                   (gethash "id" manifest) (gethash "title" manifest))
          :dir dir :unit (gethash "unit" manifest)
          :seen-seq (let ((seen (gethash "seenSeq" manifest))) (and (integerp seen) seen))
          :settled-seq (let ((settled (gethash "settledSeq" manifest))) (and (integerp settled) settled))
          :host-socket (romacs-agent--host-socket (gethash "id" manifest)) :state 'detached)))
    (romacs-agent--set-segments session (romacs-agent--segments-of (gethash "segments" manifest)))
    session))

(defun romacs-agent--load-ring (session manifest)
  "Fast-load SESSION when its supervisor listens and is not replayed the
whole journal: one with a cold summary (`romacs-agent--cold-attach-host-p')
has its status read and is attached from seq 0, its seq left to the
summary; a legacy journal host's long journal is folded near its end
first (`romacs-agent--prefold-legacy'), and attached from there.  Either
way its turn ends are partial (`romacs-agent--ends-partial').  Non-nil
when loaded."
  (when (and (romacs-agent--supervisor-listens-p session)
             (if (romacs-agent--cold-attach-host-p session)
                 (progn (when-let* ((status (romacs-agent--read-status session)))
                          (romacs-agent--apply-status session status t))
                        t)
               (romacs-agent--prefold-legacy session manifest)))
    (puthash session t romacs-agent--ends-partial)
    (romacs-agent--load-rest session manifest)
    t))

(defconst romacs-agent--handshake-records 64
  "The most records after a run's note `romacs-agent--handshake' folds,
as many as a host's hot tail keeps of a run's handshake.")

(defconst romacs-agent--run-reach '(524288 . 65536)
  "How many bytes from a long journal's end, then from its start, are
looked into for its host's `run' note (`romacs-agent--handshake'): it is
never looked for further.")

(defun romacs-agent--run-note-at (journal start end started)
  "Where in JOURNAL, a file, between bytes START and END, the last `run'
note begins that its host STARTED (a time, within a minute), or nil."
  (with-temp-buffer
    (set-buffer-multibyte nil)
    (insert-file-contents-literally journal nil start end)
    (goto-char (point-max))
    (let ((found nil))
      (while (and (not found) (search-backward "\"type\":\"run\"" nil t))
        (let* ((line (line-beginning-position))
               ;; Begun before START: no record's start.
               (record (and (or (= start 0) (> line (point-min)))
                            (romacs-agent--parse-line
                             (decode-coding-string (buffer-substring line (line-end-position)) 'utf-8))))
               (time (and (hash-table-p record) (gethash "t" record))))
          (when (and (romacs-agent--note-p record "run") (numberp time) (<= (abs (- time started)) 60))
            (setq found (+ start line -1)))
          (goto-char line)))
      found)))

(defun romacs-agent--handshake (session journal size)
  "SESSION's live host's startup in JOURNAL, its file of SIZE bytes: its
`run' note and the records after it, up to its first prompt and at most
`romacs-agent--handshake-records' of them; nil when that note is not
near the journal's end or start (`romacs-agent--run-reach')."
  (when-let* ((meta (romacs-agent--read-json (expand-file-name "host.json" (romacs-agent-dir session))))
              (started (gethash "started" meta))
              ((numberp started))
              (at (or (romacs-agent--run-note-at journal (max 0 (- size (car romacs-agent--run-reach))) size started)
                      (romacs-agent--run-note-at journal 0 (min size (cdr romacs-agent--run-reach)) started)))
              (lines (car (romacs-agent--journal-lines journal at (min size (+ at 262144))))))
    (let ((records nil) (count 0))
      (while (and lines (< count romacs-agent--handshake-records))
        (let ((record (romacs-agent--parse-line (pop lines))))
          (cond ((not (hash-table-p record)))
                ((romacs-agent--record-request record) (setq lines nil))
                (t (cl-incf count) (push record records)))))
      (nreverse records))))

(defun romacs-agent--tail-whole-p (records status)
  "Whether RECORDS, a long journal's last, hold its last turn whole and
done: STATUS says it is idle, they hold a prompt, and none after the last
turn's end (`doneSeq')."
  (let ((done (gethash "doneSeq" status)))
    (and (equal (gethash "state" status) "idle") (integerp done)
         (cl-some #'romacs-agent--record-request records)
         (not (cl-some (lambda (record) (and (romacs-agent--record-request record)
                                             (> (or (gethash "seq" record) 0) done)))
                       records)))))

(defun romacs-agent--records-before (journal at bytes)
  "JOURNAL's whole records in the BYTES before its byte AT, the latest first."
  (let* ((start (max 0 (- at bytes)))
         (lines (let ((romacs-agent--journal-slice bytes)) (car (romacs-agent--journal-lines journal start at)))))
    ;; Begun inside a record: its part is none.
    (nreverse (seq-filter #'hash-table-p (mapcar #'romacs-agent--parse-line (if (> start 0) (cdr lines) lines))))))

(defun romacs-agent--tail-opens-turn-p (session records handshake)
  "Whether the first prompt in RECORDS, a long journal's last, opens a
turn: none under way before it, as those before it tell, the journal's
64 KiB before RECORDS among them (`romacs-agent--records-before'), or
none but HANDSHAKE's before them; so no steer's superseded prompt is
left out.  RECORDS' place is looked for in the journal's last 2 MiB alone."
  (let* ((probe (romacs-agent--scratch session))
         (journal (expand-file-name "journal.jsonl" (romacs-agent-dir session)))
         (first (or (gethash "seq" (car records)) 0))
         (whole (<= first (1+ (or (gethash "seq" (car (last handshake))) 0))))
         (at (and (not whole) (romacs-agent--journal-file-after session first (* 2 1024 1024) t)))
         (before (and (integerp at) (romacs-agent--records-before journal at 65536))))
    (cl-loop for record in records
             if (romacs-agent--record-request record)
             return (romacs-agent--turn-free-records-p session probe before whole)
             else do (push record before))))

(defun romacs-agent--prefold-legacy (session manifest)
  "Fold SESSION's long journal (over 256 KiB) near its end before its
legacy journal supervisor, which has no cold summary, is attached: its
host's startup (`romacs-agent--handshake'), then its last turns, then
its `status.json'.  The attach then replays from there, not from seq 1.
All is read before anything is folded, and nothing is when its startup
is not found or its last turn is not whole and done in what was read
\(`romacs-agent--tail-whole-p', `romacs-agent--tail-opens-turn-p'): a
host at work replays from the start, whatever its turn holds, as does a
session that switched harness.  Non-nil when folded."
  (when-let* (((not (romacs-agent-events-p session)))
              (status (romacs-agent--read-status session))
              (journal (expand-file-name "journal.jsonl" (romacs-agent-dir session)))
              (size (file-attribute-size (file-attributes journal)))
              ((> size 262144))
              (handshake (romacs-agent--handshake session journal size))
              (tail (romacs-agent--page-records (plist-get (romacs-agent--journal-page journal t) :items)))
              ((romacs-agent--tail-whole-p tail status))
              ((not (romacs-agent--switched-from session)))
              ((romacs-agent--tail-opens-turn-p session tail handshake)))
    (puthash session t romacs-agent--turns-partial)
    (when (stringp (gethash "harness" manifest))
      (setf (romacs-agent-harness session) (intern (gethash "harness" manifest))))
    (let ((romacs-agent-event-functions nil))
      (dolist (record (append handshake tail)) (romacs-agent--record session record)))
    (romacs-agent--apply-status session status)
    t))

(defvar romacs-agent--ends-partial (make-hash-table :test #'eq :weakness 'key)
  "Sessions whose turn ends were folded from their journal's end alone (a
cold summary, a long journal's last turns): an end they owe their parent
may be older (`romacs-agent--recover-owed-ends').")

(defun romacs-agent--owed-p (session)
  "Whether SESSION's `owed' mark says it has a turn end to give its parent."
  (file-exists-p (expand-file-name (format "%s.owed" (romacs-agent-id session)) (romacs-agent--marks-dir))))

(defun romacs-agent--recover-owed-ends (session)
  "SESSION, its ends partial (`romacs-agent--ends-partial'), takes back
the turn ends it owes its parent from before those it folded, its last
run's or an earlier one's: from its last delivered
\(`romacs-agent-tools--woken') on, read from its journal a slice at a
time (`romacs-agent--read-owed-ends').  Run at its replay's end, before
its ends go on, or when it was cut."
  (when (gethash session romacs-agent--ends-partial)
    (remhash session romacs-agent--ends-partial)
    (when (and (plist-get (romacs-agent-options session) :parent)
               (not (romacs-agent-events-p session)) (romacs-agent--owed-p session))
      (let* ((woken (romacs-agent-tools--woken session))
             (ends (romacs-agent-ends session))
             ;; Older than the oldest folded, else than all it has.
             (stop (if ends (caar (last ends))
                     (1+ (max (romacs-agent-done-seq session) (romacs-agent-seq session))))))
        (when (< (1+ woken) stop)
          (romacs-agent--read-owed-ends session woken stop))))))

(add-hook 'romacs-agent-caught-up-functions #'romacs-agent--recover-owed-ends -10)
(add-hook 'romacs-agent-replay-aborted-functions #'romacs-agent--recover-owed-ends -10)

(defun romacs-agent--read-owed-ends (session woken stop)
  "Read SESSION's turn ends after its record WOKEN and before STOP back
from its journal into a copy, `romacs-agent--drain-turn' at a time on a
timer: its ends and `owed' mark wait (`romacs-agent--recovering-ends-p').
Read, or failed, they join its own, and go on when not read at once.
The copy's harness is its start's, its run notes telling each switch."
  (let* ((probe (romacs-agent--scratch session))
         (journal (expand-file-name "journal.jsonl" (romacs-agent-dir session)))
         (switched (romacs-agent--switched-from session))
         ;; Its place looked for near the end alone; else read from the start.
         (after (and (> woken 0) (not switched) (romacs-agent--journal-file-after session woken (* 2 1024 1024))))
         (at (if (integerp after) after 0))
         (late nil) (step nil))
    (setf (romacs-agent-ends probe) nil)
    (romacs-agent--place probe (if switched (intern switched) (romacs-agent-harness session)))
    (setq step (lambda ()
                 (condition-case err
                     (when (setq at (romacs-agent--fold-slices probe journal at stop))
                       (puthash session t romacs-agent--recovering-ends)
                       (run-at-time 0 nil step))
                   (error (setq at nil)
                          (message "romacs-agent: reading back %s's owed ends failed: %s"
                                   (romacs-agent-id session) (error-message-string err))))
                 (unless at
                   (remhash session romacs-agent--recovering-ends)
                   (romacs-agent--merge-ends session woken (romacs-agent-ends probe))
                   (when late (romacs-agent-tools--wake-replayed session))
                   (romacs-agent-tools--owed-paid session))))
    (funcall step)
    (setq late t)))

(defun romacs-agent--fold-slices (probe journal at stop)
  "Fold JOURNAL's records from byte AT into PROBE, up to its record STOP,
a slice at a time for `romacs-agent--drain-turn', one at least: the byte
to go on from, or nil once done."
  (let ((deadline (+ (float-time) romacs-agent--drain-turn))
        (romacs-agent--journal-slice 65536)
        (romacs-agent-event-functions nil))
    (while (and (setq at (romacs-agent--fold-slice probe journal at stop)) (< (float-time) deadline)))
    at))

(defun romacs-agent--fold-slice (probe journal at stop)
  "Fold a slice of JOURNAL's records from byte AT into PROBE, up to its
record STOP: the byte after it, or nil once done."
  (when-let* ((page (romacs-agent--journal-lines journal at)))
    (catch 'stop
      (dolist (line (car page) (cdr page))
        (when-let* ((record (romacs-agent--parse-line line)) ((hash-table-p record)))
          (when (>= (or (gethash "seq" record) 0) stop) (throw 'stop nil))
          (romacs-agent--record probe record))))))

(defun romacs-agent--merge-ends (session woken found)
  "Join FOUND, turn ends, to SESSION's own: those after WOKEN it has not,
newest first, as its own are (ends that came meanwhile among them)."
  (let ((ends (romacs-agent-ends session)))
    (setf (romacs-agent-ends session)
          (sort (append ends (cl-remove-if (lambda (end) (or (<= (car end) woken) (assoc (car end) ends))) found))
                (lambda (a b) (> (car a) (car b)))))))

(defun romacs-agent--load (dir)
  "Load the session recorded in DIR, attaching when its supervisor runs."
  (let ((manifest (romacs-agent--read-json (expand-file-name "manifest.json" dir))))
    (when (and manifest (not (gethash (gethash "id" manifest) romacs-agent--sessions)))
      (let ((session (romacs-agent--of-manifest dir manifest)))
        (setf (romacs-agent-plan-offer session)
              (and-let* ((row (romacs-agent-index-session (romacs-agent-id session))))
                (romacs-agent-plan-offer row)))
        (puthash (romacs-agent-id session) session romacs-agent--sessions)
        (romacs-agent--index session)
        (condition-case err
            (unless (romacs-agent--load-ring session manifest)
              (romacs-agent--load-rest session manifest))
          ((error quit)
           (romacs-agent--unpublish session)
           (signal (car err) (cdr err))))
        session))))

(defun romacs-agent--unpublish (session)
  "Forget SESSION, whose load failed: out of the registry and its indexes."
  (let ((id (romacs-agent-id session)))
    (when (eq (gethash id romacs-agent--sessions) session) (remhash id romacs-agent--sessions))
    (romacs-agent--unindex session)))

(defvar romacs-agent-tools--held)

(defun romacs-agent--holds-p (session)
  "Whether SESSION holds anything only memory has: a connection, a chat,
work queued or dispatched, an approval asked, a renewal, a start or a
switch under way, state not yet kept, or an attach or relaunch going."
  (or (process-live-p (romacs-agent-connection session))
      (buffer-live-p (romacs-agent-buffer session))
      (memq (romacs-agent-state session) '(starting running))
      (romacs-agent-queue session) (romacs-agent-dispatch session)
      (> (hash-table-count (romacs-agent-approvals session)) 0)
      (romacs-agent-renewing session) (romacs-agent-startup-pending session)
      (eq (plist-get (romacs-agent-pending-selection session) :state) 'armed)
      (gethash session romacs-agent--reattaching) (gethash session romacs-agent--attempts)
      (gethash session romacs-agent--relaunching)
      (and (boundp 'romacs-agent-tools--held) (gethash session romacs-agent-tools--held))
      (romacs-agent--replay-copy-p session)))

(defun romacs-agent-unload-idle ()
  "Unload every loaded session a start would leave unloaded
\(`romacs-agent--to-load') that holds nothing only memory has
\(`romacs-agent--holds-p'): it is known by its row again, and loads
when next asked for.  Return how many were unloaded."
  (interactive)
  (let* ((idle (seq-remove #'romacs-agent--holds-p (hash-table-values romacs-agent--sessions)))
         (load (make-hash-table :test #'equal)))
    (dolist (dir (romacs-agent--to-load (mapcar #'romacs-agent-dir idle)))
      (puthash dir t load))
    (let ((gone (seq-remove (lambda (session) (gethash (romacs-agent-dir session) load)) idle)))
      (dolist (session gone)
        (romacs-agent--unpublish session)
        (remhash (romacs-agent-id session) romacs-agent--summaries))
      (when (called-interactively-p 'interactive)
        (message "Unloaded %d idle sessions, %d loaded" (length gone) (hash-table-count romacs-agent--sessions)))
      (length gone))))

(defun romacs-agent--unsupervised (session)
  "SESSION has no supervisor to attach to: unless its records' state
stands, it gives way to `romacs-agent--unsupervised-state''s, and its
views are told.  What is kept stays its records' state
\(`romacs-agent--keep-soon')."
  (when-let* ((state (romacs-agent--unsupervised-state session)))
    (setf (romacs-agent-state session) state)
    (romacs-agent--changed session)))

(defun romacs-agent--load-journal-tail (session manifest)
  "Restore ended SESSION from `journal.jsonl' via the Rust journal pager.
Reads the whole file when <= 256 KiB and only the last turn when larger.
An imported session's is read from SQLite's end on
\(`romacs-agent-events-journal-page'), and not here when no prompt is
there: SQLite's last turn is read first (`romacs-agent--load-events-tail').
Signals on an unreadable journal; returns non-nil when handled."
  (when-let* ((dir (romacs-agent-dir session))
              (journal (expand-file-name "journal.jsonl" dir))
              ((file-exists-p journal)))
    (let* ((attrs (file-attributes journal))
           (large (and attrs (integerp (file-attribute-size attrs)) (> (file-attribute-size attrs) 262144)))
           (page (romacs-agent--journal-page journal large))
           (romacs-agent-event-functions nil))
      (if (not page) t
        (let* ((journal (romacs-agent-events-journal-page session (plist-get page :items) (plist-get page :hole)))
               (records (romacs-agent--page-records (if journal (cdr journal) (plist-get page :items)))))
          (unless (and (car journal) (not (romacs-agent-events-journal-turn-p (cdr journal))))
            ;; Its turns before this page, or in SQLite, are counted when asked.
            (when (or large journal)
              (puthash session t romacs-agent--turns-partial))
            (when (and large (hash-table-p manifest) (stringp (gethash "harness" manifest)))
              (setf (romacs-agent-harness session) (intern (gethash "harness" manifest))))
            (dolist (rec records) (romacs-agent--record session rec))
            t))))))

(defconst romacs-agent--events-tail-seqs 500
  "Records past which an ended SQLite-backed session loads from its last
prompt on (`romacs-agent--load-events-tail'), not from its first.")

(defun romacs-agent--load-events-tail (session manifest)
  "Restore ended SQLite-backed SESSION from its last prompt on, when that
is more than `romacs-agent--events-tail-seqs' records in: one indexed
query finds it.  Non-nil when handled."
  (when-let* (((romacs-agent-events-p session))
              (from (romacs-agent-events-last-prompt session))
              ((> from romacs-agent--events-tail-seqs)))
    (puthash session t romacs-agent--turns-partial)
    (when (and (hash-table-p manifest) (stringp (gethash "harness" manifest)))
      (setf (romacs-agent-harness session) (intern (gethash "harness" manifest))))
    (let ((romacs-agent-event-functions nil))
      ;; Its journal's records past SQLite's after them (`romacs-agent--read-journal').
      (romacs-agent--read-journal session (lambda (rec) (romacs-agent--record session rec)) from))
    t))

(defun romacs-agent--load-rest (session manifest)
  "SESSION, made from MANIFEST and its kept state back: attached when its
supervisor runs, else its journal read on here."
  (if (romacs-agent--supervisor-listens-p session)
      (romacs-agent--attach session 0)
    ;; No supervisor: what the journal says is all there is, kept once
    ;; read.  Read or not, its state is not a supervisor's.
    (unwind-protect
        (progn
          (cond
           ((when-let* (((romacs-agent--ring-host-p session))
                        (status (romacs-agent--read-status session)))
              (let ((st (romacs-agent--apply-status session status)))
                (setf (romacs-agent-state session)
                      (if (or (eq st 'ended) (romacs-agent--host-pid-gone-p session))
                          'ended
                        (or st 'detached)))
                t)))
           ((romacs-agent--load-journal-tail session manifest))
           ((romacs-agent--load-events-tail session manifest))
           (t
            (let ((romacs-agent-event-functions nil))
              (romacs-agent--read-journal session (lambda (record) (romacs-agent--record session record))
                                          (romacs-agent-journal-start session))))))
      (romacs-agent--unsupervised session))
    ;; A cancelled or settled one's goes nowhere.
    ;; Nor one a journaled renewal, a switch to another harness say, replaces.
    (when (and (romacs-agent-pending-selection session) (not (romacs-agent-renewing session))
               (romacs-agent--goes-on-p session))
      (romacs-agent--settle session)))
  ;; Replayed already, unless attached (its replay ends `attached').
  (unless (romacs-agent-connection session) (romacs-agent--seen-caught-up session))
  (run-hook-with-args 'romacs-agent-loaded-functions session manifest))

(provide 'romacs-agent-kept)
;;; romacs-agent-kept.el ends here
