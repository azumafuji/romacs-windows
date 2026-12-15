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
(require 'romacs-agent-launch)
(require 'romacs-agent-selection)
(require 'romacs-agent-ends)
(require 'romacs-agent-index)
(require 'romacs-agent-record)
(require 'romacs-agent-events)

(defvar romacs-agent-loaded-functions nil
  "Functions called with each session a server loads and its manifest (a
hash table), once it is known: what is kept there besides the session's
own fields is taken back.")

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
