;;; romacs-agent-events.el --- Read session records from the journal and SQLite  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; An earlier build moved sessions' records (what a journal.jsonl holds:
;; the harness's output, what was written to it, Romacs's notes, its
;; exits) into the `events' table of the agents' sessions.sqlite, a row a
;; record: its session, seq, time, kind and the record itself as JSON;
;; those it moved have a row in `imported'.  Nothing writes them now: a
;; session's host writes its journal or keeps a ring, numbering on past
;; them, and this reads what is there, read-only, for the chats that
;; begin in it.  Readers name places in a session's records the same way
;; for a journal and for SQLite: for a journal a byte, for SQLite a seq,
;; FROM inclusive and END exclusive, and pass them on without looking
;; inside.  A read that spans more than one statement is one read
;; transaction, so what it reads does not change under it.

;;; Code:

(require 'cl-lib)
(require 'json)
(require 'seq)
(require 'romacs-agent-journal)
(require 'romacs-agent-journal-file)
(require 'romacs-agent-store)

(defun romacs-agent-events--db ()
  "The store, opened to read, when it holds imported records; else nil.
Whether it does is asked once for each version of its files
\(`romacs-agent-store--ids-in')."
  (and (romacs-agent-store--ids-in 'imported) (romacs-agent-store--open)))

(defun romacs-agent-events-p (session)
  "Whether SESSION's records are read from SQLite: it has been imported.
The sessions imported are read once for each version of the store's
files (`romacs-agent-store--ids-in'): one not among them asks no query,
and a store replaced or gone is asked anew."
  (when-let* ((ids (romacs-agent-store--ids-in 'imported)))
    (and (gethash (romacs-agent-id session) ids) t)))

(defmacro romacs-agent-events--reading (db &rest body)
  "BODY in one snapshot of DB's records: a savepoint, so a read within a
read nests."
  (declare (indent 1))
  `(progn (sqlite-execute ,db "savepoint reading")
          (unwind-protect (progn ,@body) (ignore-errors (sqlite-execute ,db "release reading")))))

(defconst romacs-agent-events--page 500 "The records a page of `romacs-agent-events-pager' holds.")

(defun romacs-agent-events-pager (session &optional from)
  "Imported SESSION's records a page at a time: (FETCH . CLOSE), FETCH
called with a place, 0 for the first page, giving (LINES . NEXT) as
`romacs-agent--journal-lines' does: SQLite's before its seam
\(`romacs-agent-events-seam'), all from one snapshot, then its journal's
from there; a reader from seq FROM on is let skip the journal's records
before it.  The snapshot is a read transaction on a connection of its
own; CLOSE ends it."
  (pcase-let* ((`(,end . ,at) (romacs-agent-events-seam session))
               (journal (expand-file-name "journal.jsonl" (romacs-agent-dir session)))
               (size (file-attribute-size (file-attributes journal)))
               (at (or (and at from (> from end) (romacs-agent--journal-file-after session (1- from))) at))
               (db (and (file-exists-p (romacs-agent-store--file)) (ignore-errors (sqlite-open (romacs-agent-store--file) t))))
               (id (romacs-agent-id session)))
    (if (not db) (cons #'ignore #'ignore)
      (sqlite-pragma db "busy_timeout = 200")
      (sqlite-execute db "begin")
      ;; SQLite's cursor is the last row read, (SEQ . ROWID): two records
      ;; of one seq are never split from each other by a page's end.  The
      ;; journal's is (journal . BYTE).
      (cl-labels ((fetch (place)
                    (if (eq (car-safe place) 'journal)
                        (pcase (and size (romacs-agent--journal-lines journal (cdr place) size))
                          (`(,lines . ,next) (cons lines (and next (cons 'journal next)))))
                      (let* ((seq (if (consp place) (car place) -1)) (rowid (if (consp place) (cdr place) -1))
                             ;; seq >= ? bounds the index seek: the OR alone reads
                             ;; the session's records from its first on every page.
                             (rows (sqlite-select db (concat "select seq, record, rowid from events where session = ? and seq < ?"
                                                             " and seq >= ? and (seq > ? or (seq = ? and rowid > ?))"
                                                             " order by seq, rowid limit ?")
                                                  (list id end seq seq seq rowid romacs-agent-events--page)))
                             (journal (and at (cons 'journal at))))
                        (cond ((null rows) (and journal (fetch journal)))
                              ((= (length rows) romacs-agent-events--page)
                               (let ((last (car (last rows)))) (cons (mapcar #'cadr rows) (cons (nth 0 last) (nth 2 last)))))
                              (t (cons (mapcar #'cadr rows) journal)))))))
        (cons #'fetch
              (lambda () (ignore-errors (sqlite-execute db "commit")) (ignore-errors (sqlite-close db))))))))

;;; Reading

(defun romacs-agent-events-read (session function &optional from end skip)
  "Call FUNCTION with each of SESSION's records, in order, from seq FROM
\(inclusive) to seq END (exclusive) when given, but for those SKIP passes
over (`romacs-agent--read-journal'): with it they are all held at once."
  (when-let* ((db (romacs-agent-events--db)))
    (romacs-agent-events--reading db
      (let ((rows (sqlite-select db "select record from events where session = ? and seq >= ? and seq < ? order by seq, rowid"
                                 (list (romacs-agent-id session) (or from 0) (or end most-positive-fixnum)) 'set)))
        (unwind-protect
            (let (row)
              (if skip
                  (with-temp-buffer
                    (while (setq row (sqlite-next rows)) (insert (car row) "\n"))
                    (romacs-agent--read-lines function skip))
                (while (setq row (sqlite-next rows))
                  (when-let* ((record (romacs-agent--parse-line (car row))))
                    (when (hash-table-p record) (funcall function record))))))
          (sqlite-finalize rows))))))

(defun romacs-agent-events-after (session seq &optional limit)
  "The place after SESSION's record SEQ, or nil when it has none: before
its seam (`romacs-agent-events-seam') in SQLite, past it in its journal,
`beyond' with LIMIT as `romacs-agent--journal-file-after' says."
  (pcase-let ((`(,end . ,at) (romacs-agent-events-seam session)))
    (cond ((< seq end)
           (when-let* ((db (romacs-agent-events--db))
                       ((sqlite-select db "select 1 from events where session = ? and seq = ?" (list (romacs-agent-id session) seq))))
             (1+ seq)))
          (at (let ((after (romacs-agent--journal-file-after session seq limit)))
                (if (integerp after) (1+ seq) after))))))

(defun romacs-agent-events-end (session)
  "The place after SESSION's last record (1 when it has none)."
  (if-let* ((db (romacs-agent-events--db))
            (last (caar (sqlite-select db "select max(seq) from events where session = ?" (list (romacs-agent-id session))))))
      (1+ last)
    1))

(defun romacs-agent-events-last-prompt (session)
  "The seq of SESSION's last prompt, or nil: one indexed query."
  (when-let* ((db (romacs-agent-events--db)))
    (caar (sqlite-select db (concat "select seq from events where session = ? and kind = 'in'"
                                    " and json_extract(record, '$.in.romacsRequest') is not null"
                                    " order by seq desc limit 1")
                         (list (romacs-agent-id session))))))

(defun romacs-agent-events-turns (session &optional end)
  "The turns SESSION's records before seq END saw end, as
`romacs--journal-turn-count' counts a journal's
\(crates/romacs-agent-log/src/journal.rs), or nil."
  (when-let* ((db (romacs-agent-events--db)))
    (caar (sqlite-select
           db (concat "select count(*) from events where session = ? and seq < ? and kind = 'out' and ("
                      "instr(record, '\"id\":\"session/prompt:') or instr(record, '\"method\":\"turn/completed\"')"
                      " or instr(record, '\"type\":\"result\"') or instr(record, '\"type\":\"turn.completed\"')"
                      " or instr(record, '\"type\":\"turn.failed\"')"
                      " or (instr(record, '\"id\":\"turn/start:') and instr(record, '\"error\":')))")
           (list (romacs-agent-id session) (or end most-positive-fixnum))))))

(defvar romacs-agent-events--seams (make-hash-table :test #'equal)
  "Each seam found (`romacs-agent-events-seam') whose journal goes past
SQLite's records, by its journal's file and SQLite's end: an appended
journal moves it no more.")

(defun romacs-agent-events-seam (session)
  "Where SESSION's records in SQLite and in its journal meet, the one
place each reader of both asks: (END . AT), SQLite's records before seq
END, then its journal's from byte AT on (nil when none is there yet); or
nil when SESSION was never imported.  A journal begun anew is read from
its start; one its import kept that runs on from SQLite's last record
is read whole, SQLite's copy of it not at all; else the journal is read
from its first record past SQLite's.  Signals when the journal is there
but cannot be read."
  (when (romacs-agent-events-p session)
    (let* ((journal (expand-file-name "journal.jsonl" (romacs-agent-dir session)))
           (end (romacs-agent-events-end session))
           (key (cons journal end)))
      (or (gethash key romacs-agent-events--seams)
          (let* ((first (and (file-exists-p journal) (romacs-agent-events--first-seq journal)))
                 (last (and first (romacs-agent-store--last-seq journal)))
                 (seam (cond ((not (file-exists-p journal)) (cons end nil))
                             ((>= (or first 0) end) (cons end 0))
                             ;; Its last record read alone says, but for one past SQLite's.
                             ((eql last (1- end)) (cons first 0))
                             ((and last (< last end)) (cons end nil))
                             (t (pcase-let ((`(,at . ,before) (romacs-agent-events--past journal end)))
                                  (if (and first (eql before (1- end))) (cons first 0) (cons end at)))))))
            (when (cdr seam) (puthash key seam romacs-agent-events--seams))
            seam)))))

(defun romacs-agent-events--line-at (journal size from)
  "(START . SEQ): JOURNAL's first line from byte FROM on (SIZE its bytes),
the byte it starts at and its record's seq (nil when its line says
none); nil when no whole line starts there.  A record's line starts with
its seq or ends with its seq and time; only its ends are read."
  (with-temp-buffer
    (set-buffer-multibyte nil)
    (let ((base (max 0 (1- from))) (span 16384) (found nil))
      (while (not found)
        (erase-buffer)
        (insert-file-contents-literally journal nil base (min size (+ base span)))
        (goto-char (point-min))
        (let* ((start (if (= from 0) (point-min) (and (search-forward "\n" nil t) (point))))
               (end (and start (progn (goto-char start) (search-forward "\n" nil t)))))
          (cond
           (end (setq found (cons (+ base start -1)
                                  (and (progn (goto-char start)
                                              (or (looking-at "{\"seq\":\\([0-9]+\\),")
                                                  (progn (goto-char (max start (- end 80)))
                                                         (re-search-forward "\"seq\":\\([0-9]+\\),\"t\":[-+.0-9eE]+}$" end t))))
                                       (string-to-number (match-string 1))))))
           ((>= (+ base span) size) (setq found 'none))
           (t (setq span (* 4 span))))))
      (and (consp found) found))))

(defun romacs-agent-events--past (journal end)
  "(AT . BEFORE): the byte of JOURNAL's first record from seq END on, or
nil, and the seq of the record before it.  Its seqs rise through it, so
that record is found by halves, a few short reads however long it is."
  (let* ((size (file-attribute-size (file-attributes journal))) (lo 0) (hi size))
    (while (< lo hi)
      (let* ((mid (/ (+ lo hi) 2)) (line (romacs-agent-events--line-at journal size mid)))
        (if (or (null line) (>= (or (cdr line) end) end)) (setq hi mid) (setq lo (1+ mid)))))
    (let ((at (car (romacs-agent-events--line-at journal size lo))))
      (cons at (romacs-agent-store--last-seq journal at)))))

(defun romacs-agent-events-journal-page (session items more)
  "SESSION's journal page ITEMS, MORE when the journal goes on above them,
cut at its seam (`romacs-agent-events-seam'): (FROM . PAST), PAST those
of ITEMS past it, FROM the seq SQLite's records are drawn up to above
them once the page reaches it (nil when SQLite has none there, or while
the journal goes on above it); nil when SESSION was never imported."
  (when-let* ((seam (romacs-agent-events-seam session)))
    (let* ((at (cdr seam))
           (past (and at (seq-filter (lambda (item) (>= (nth 2 item) at)) items))))
      (if (and more at items (> (nth 2 (car items)) at))
          (cons nil past)
        ;; SQLite's records are numbered from 1.
        (cons (and (> (car seam) 1) (car seam)) past)))))

(defun romacs-agent-events--first-seq (journal)
  "The seq of JOURNAL's first record, read from its first line alone when
that is short, or nil."
  (with-temp-buffer
    (insert-file-contents-literally journal nil 0 65536)
    (goto-char (point-min))
    (when-let* (((search-forward "\n" nil t))
                (record (ignore-errors (json-parse-string (buffer-substring (point-min) (1- (point))))))
                ((hash-table-p record))
                (seq (gethash "seq" record))
                ((integerp seq)))
      seq)))

(defun romacs-agent-events-journal-records (items)
  "`journal.jsonl' Rust page ITEMS (`romacs--harness-log-fill') as records
to replay: a line's JSON hash table, a record too long to read its
`large' event."
  (delq nil (mapcar (lambda (item)
                      (pcase item
                        (`(line ,_ ,_ ,text)
                         (let ((rec (ignore-errors
                                      (json-parse-string text :object-type 'hash-table
                                                         :null-object :null :false-object :false))))
                           (and (hash-table-p rec) rec)))
                        (`(large ,seg ,off ,bytes) (list :type 'large :bytes bytes :at (cons seg off)))))
                    items)))

(defun romacs-agent-events-journal-turn-p (items)
  "Whether journal page ITEMS hold a prompt: an imported session's first
page read alone shows a turn (`romacs-agent-events-journal-page'), else
SQLite's last turns are read first, then its journal past them."
  (cl-some (lambda (item)
             (and (eq (car-safe item) 'line) (string-search "\"romacsRequest\"" (nth 3 item))
                  (let ((record (ignore-errors (json-parse-string (nth 3 item)))))
                    (and (hash-table-p record) (romacs-agent--record-request record)))))
           items))

(defun romacs-agent-events-notes (session type &optional end)
  "SESSION's notes of TYPE (a string) before place END, oldest first.
Uses the `events_kind' index, bounded by SESSION's note count."
  (when-let* ((db (romacs-agent-events--db)))
    (delq nil (mapcar (lambda (row) (let ((record (romacs-agent--parse-line (car row))))
                                      (and (hash-table-p record) (gethash "note" record))))
                      (sqlite-select db (concat "select record from events indexed by events_kind"
                                                " where session = ? and kind = 'note' and seq < ?"
                                                " and json_extract(record, '$.note.type') = ? order by seq, rowid")
                                     (list (romacs-agent-id session) (or end most-positive-fixnum) type))))))

(defun romacs-agent-events-last-note (session type end)
  "SESSION's last note of TYPE (a string) before seq END, or nil: one row
read and parsed, newest first by the `events_kind' index, however many
come before it."
  (when-let* ((db (romacs-agent-events--db))
              (row (car (sqlite-select db (concat "select record from events indexed by events_kind"
                                                  " where session = ? and kind = 'note' and seq < ?"
                                                  " and json_extract(record, '$.note.type') = ?"
                                                  " order by seq desc, rowid desc limit 1")
                                       (list (romacs-agent-id session) end type))))
              (record (romacs-agent--parse-line (car row)))
              ((hash-table-p record)))
    (gethash "note" record)))

(defun romacs-agent-events-note-seq (session type end)
  "The seq of SESSION's last note of TYPE (a string) before seq END, or nil."
  (when-let* ((db (romacs-agent-events--db)))
    (caar (sqlite-select db (concat "select max(seq) from events where session = ? and kind = 'note' and seq < ?"
                                    " and json_extract(record, '$.note.type') = ?")
                         (list (romacs-agent-id session) end type)))))

(defun romacs-agent-events-tail (session turns &optional end)
  "As `romacs-agent--journal-tail', in places that are seqs: its last
TURNS prompts before END looked for in its journal past its seam
\(`romacs-agent-events-seam') first, then in SQLite before it for those
still wanted.  Its journal is read back as far as those turns go, no
window standing in for them; none is cut at its journal's first prompt
there: what came before that prompt is SQLite's."
  (pcase-let* ((`(,seam . ,at) (romacs-agent-events-seam session))
               (journal (expand-file-name "journal.jsonl" (romacs-agent-dir session)))
               (size (file-attribute-size (file-attributes journal)))
               (stop (and at size (or (null end) (> end seam))
                          (or (and end (car (romacs-agent-events--past journal end))) size)))
               (`(,cut . ,seen) (if stop (romacs-agent--journal-file-tail session turns stop at 'none) (cons nil 0))))
    (if cut (cons (cdr (romacs-agent-events--line-at journal size cut)) seen)
      (pcase-let ((`(,from . ,prompts)
                   (romacs-agent-events--sqlite-tail session (max 1 (- turns seen)) (if end (min end seam) seam))))
        (cons from (+ prompts seen))))))

(defun romacs-agent-events--sqlite-tail (session turns end)
  "As `romacs-agent-events-tail', of SQLite's records before seq END alone."
  (if-let* ((db (romacs-agent-events--db)))
      (romacs-agent-events--reading db
        (let* ((id (romacs-agent-id session)) (probe (romacs-agent--scratch session))
               (prompts (mapcar #'car (sqlite-select
                                       db (concat "select seq from events where session = ? and kind = 'in' and seq < ?"
                                                  " and json_extract(record, '$.in.romacsRequest') is not null order by seq desc limit ?")
                                       (list id end (+ turns 16)))))
               (seen 0) (found nil))
          (while (and prompts (not found))
            (let ((seq (pop prompts)))
              (setq seen (1+ seen))
              (when (and (>= seen turns)
                         (let ((before (mapcar (lambda (row) (romacs-agent--parse-line (car row)))
                                               (sqlite-select db (concat "select record from events where session = ?"
                                                                         " and seq < ? order by seq desc limit ?")
                                                              (list id seq romacs-agent--turn-free-reach)))))
                           ;; Fewer than it looks at: it reached their start.
                           (romacs-agent--turn-free-records-p
                            session probe before (< (length before) romacs-agent--turn-free-reach))))
                ;; With no prompt before it, it is no cut.
                (setq found (and prompts (cons seq seen))))))
          (or found (cons nil (+ seen (length prompts))))))
    (cons nil 0)))

;; What a journal's readers find from its ends, from SQLite.

(defun romacs-agent-events-last (session needles predicate &optional end)
  "As `romacs-agent--journal-last': SESSION's last record before seq END
that PREDICATE holds for, only a record holding one of NEEDLES (strings)
parsed."
  (when-let* ((db (romacs-agent-events--db)))
    (romacs-agent-events--reading db
      (let ((rows (sqlite-select db (concat "select record from events where session = ? and seq < ? and ("
                                            (mapconcat (lambda (_) "instr(record, ?) > 0") needles " or ")
                                            ") order by seq desc, rowid desc")
                                 (cl-list* (romacs-agent-id session) (or end most-positive-fixnum) needles) 'set))
            (found nil))
        (unwind-protect
            (let (row)
              (while (and (not found) (setq row (sqlite-next rows)))
                (let ((record (romacs-agent--parse-line (car row))))
                  (when (and (hash-table-p record) (funcall predicate record)) (setq found record)))))
          (sqlite-finalize rows))
        found))))

(defun romacs-agent-events-ends (ids)
  "How far the records of the sessions IDS names go, in one read: each
\(ID . PLACE), PLACE the seq after its last (as `romacs-agent-events-end')."
  (when-let* ((db (romacs-agent-events--db)))
    ;; Each session's last seq by its own look into the index, not every
    ;; seq of it (a `group by' reads them all); a query for each 200, well
    ;; inside SQLite's limit on a compound select.
    (romacs-agent-events--reading db
      (mapcan (lambda (chunk)
              (delq nil (mapcar (lambda (row) (and (cadr row) (cons (car row) (1+ (cadr row)))))
                                (sqlite-select db (mapconcat (lambda (_) "select ?, (select max(seq) from events where session = ?)")
                                                             chunk " union all ")
                                               (mapcan (lambda (id) (list id id)) chunk)))))
              (seq-partition ids 200)))))

;;; Records across both sources

(defun romacs-agent--journal-records (session)
  "SESSION's journal records, oldest first."
  (let ((records nil))
    (romacs-agent--read-journal session (lambda (record) (push record records)))
    (nreverse records)))

(defun romacs-agent--journal-last (session needles predicate)
  "The last record of SESSION's records that PREDICATE holds for, or nil.
Only a record holding one of NEEDLES, strings, is parsed: from SQLite
\(`romacs-agent-events-last') or a journal (`romacs-agent--journal-file-last')."
  (if-let* ((seam (romacs-agent-events-seam session)))
      (or (and (cdr seam) (romacs-agent--journal-file-last session needles predicate (cdr seam)))
          (romacs-agent-events-last session needles predicate (car seam)))
    (romacs-agent--journal-file-last session needles predicate)))

(defun romacs-agent--read-journal (session function &optional from end skip)
  "Call FUNCTION with each of SESSION's records, in order, from place FROM
\(a record's) when given, to place END (after a record) when given:
places as its records' readers give them (bytes of a journal, seqs of
SQLite, `romacs-agent-events-p'), passed on without looking inside.
SKIP, called in a buffer of the records read, one a line, returns a
function of a line's start and end, or nil: the lines it says yes to are
passed over, unparsed."
  (if-let* ((seam (romacs-agent-events-seam session)))
      ;; SQLite's records before its seam, then its journal's, places seqs still.
      (let ((floor (max (or from 0) (car seam))))
        (romacs-agent-events-read session function from (if end (min end (car seam)) (car seam)) skip)
        (when (and (cdr seam) (or (null end) (< floor end)))
          (romacs-agent--read-journal-file
           session (lambda (record)
                     (let ((seq (gethash "seq" record)))
                       (when (and (integerp seq) (>= seq floor) (or (null end) (< seq end))) (funcall function record))))
           (cdr seam) nil skip)))
    (romacs-agent--read-journal-file session function from end skip)))

(defun romacs-agent--harness-at (session seq)
  "The harness SESSION's record SEQ ran under: the one its last run note
up to SEQ names, else the one its records began in; for a session that
never switched harness (`romacs-agent-switch-harness'), its own."
  (if-let* ((start (romacs-agent--switched-from session)))
      (or (when-let* ((record (romacs-agent--journal-last
                               session '("\"type\":\"run\"")
                               (lambda (record)
                                 (and (<= (gethash "seq" record 0) seq) (romacs-agent--note-p record "run")
                                      (stringp (gethash "harness" (gethash "note" record))))))))
            (intern (gethash "harness" (gethash "note" record))))
          (intern start))
    (romacs-agent-harness session)))

(defun romacs-agent--recorded-p (session)
  "Whether SESSION has any record: a supervisor ran it."
  (or (file-exists-p (expand-file-name "status.json" (romacs-agent-dir session)))
      (if (romacs-agent-events-p session) (> (romacs-agent-events-end session) 1)
        (file-exists-p (expand-file-name "journal.jsonl" (romacs-agent-dir session))))))

(defun romacs-agent--journal-end (session)
  "The place after SESSION's last record (`romacs-agent--read-journal'):
an imported session's, SQLite's or its journal's past them."
  (let ((journal (expand-file-name "journal.jsonl" (romacs-agent-dir session))))
    (if (romacs-agent-events-p session)
        (max (romacs-agent-events-end session) (1+ (or (romacs-agent-store--last-seq journal) 0)))
      (or (file-attribute-size (file-attributes journal)) 0))))

(defun romacs-agent--journal-after (session seq &optional limit)
  "The place after SESSION's record SEQ, or nil when it has none; with
LIMIT, as `romacs-agent--journal-file-after' says, of whichever holds it."
  (if (romacs-agent-events-p session) (romacs-agent-events-after session seq limit)
    (romacs-agent--journal-file-after session seq limit)))

(defconst romacs-agent--turn-free-reach 400
  "How many records before a prompt are looked at to tell whether a turn
was under way when it came.")

(defun romacs-agent--turn-free-p (session probe from-start &optional memo base)
  "Whether the records before point (a line's start in a buffer of
SESSION's journal, decoded or bytes) leave no turn under way
\(`romacs-agent--turn-free-records-p'), FROM-START saying the buffer
starts at the journal's start.  MEMO, a table one scan of the journal
keeps, holds each record parsed, by the byte of the journal its line
starts at: point's position byte less one, plus BASE, the byte the
buffer starts at.  A record is parsed once per scan, however many
prompts after it are looked at.  Each walk tells it again, in the
walk's order, since what the harness makes of it depends on what PROBE
was told before (`romacs-agent--record-tell').  The walk back ends at
the first record that tells."
  (let ((memo (or memo (make-hash-table :test #'eql))) (base (or base 0))
        (verdict nil) (driver nil) (looked 0))
    (cl-flet ((driver-at (seq) (or driver (setq driver (romacs-agent--probe-driver session probe seq)))))
      (save-excursion
        (while (and (not verdict) (not (bobp)) (< looked romacs-agent--turn-free-reach))
          (forward-line -1)
          (setq looked (1+ looked))
          (let* ((at (+ base (1- (position-bytes (point)))))
                 (record (gethash at memo :unread)))
            (when (eq record :unread)
              (setq record (puthash at (ignore-errors
                                         (json-parse-string
                                          (let ((line (buffer-substring (point) (line-end-position))))
                                            (if enable-multibyte-characters line (decode-coding-string line 'utf-8)))
                                          :object-type 'hash-table :null-object :null :false-object :false))
                                    memo)))
            (setq verdict (romacs-agent--record-tell probe record #'driver-at))))
        (eq (or verdict (if (and (bobp) from-start) 'free 'busy)) 'free)))))

(defun romacs-agent--record-tell (probe record driver-at)
  "What RECORD, one before a prompt, tells of a turn under way: `free'
when it ends a turn or its harness, `busy' when it is another prompt or
part of a turn, nil when it tells neither.  PROBE, a scratch copy of the
session (`romacs-agent--scratch'), is what the harness parses it in, by
the driver DRIVER-AT gives for a seq: the run's, the same for every
record after the last renewal, since a walk back stops at that renewal.
A driver's :decode reads RECORD and never changes it, so RECORD may be
shared."
  (when (hash-table-p record)
    (let ((out (gethash "out" record)) (in (gethash "in" record)))
      (cond ((gethash "exit" record) 'free)
            ;; A renewal, a switch to another harness too, begins anew.
            ((romacs-agent--note-p record "renew") 'free)
            ;; Another prompt and no end between: this one came into its turn.
            ((and (hash-table-p in) (gethash "romacsRequest" in)) 'busy)
            ((hash-table-p out)
             (let ((types (mapcar (lambda (event) (plist-get event :type))
                                  (ignore-errors
                                    (romacs-agent--decode-driver-record
                                     probe 'out out (funcall driver-at (gethash "seq" record)))))))
               (cond ((memq 'done types) 'free)
                     ((seq-intersection types '(delta thinking tool message-end approval)) 'busy))))))))

(defun romacs-agent--turn-free-records-p (session probe records all)
  "Whether RECORDS, those before a prompt in SESSION's records, the latest
first, leave no turn under way: the last one telling either ends a turn
or its harness, or none tells and ALL says they are all there are
\(`romacs-agent--record-tell').  PROBE, a scratch copy of SESSION
\(`romacs-agent--scratch'), is what the harness parses them in."
  (let ((verdict nil) (driver nil))
    (cl-flet ((driver-at (seq) (or driver (setq driver (romacs-agent--probe-driver session probe seq)))))
      (while (and (not verdict) records)
        (setq verdict (romacs-agent--record-tell probe (pop records) #'driver-at)))
      (eq (or verdict (if all 'free 'busy)) 'free))))

(defun romacs-agent--probe-driver (session probe seq)
  "The driver of the run SESSION's record SEQ is of, PROBE (a copy) made
to read it: under another harness than the live one, with no conversation
of the live one's."
  (let ((harness (romacs-agent--harness-at session seq)))
    (unless (eq harness (romacs-agent-harness session))
      (setf (romacs-agent-harness-session probe) nil))
    (romacs-agent--driver-of harness)))

(defconst romacs-agent-journal-tail-bytes (* 3 1024 1024)
  "How far back from a journal's end its tail is looked for: a chat whose
last turns go further back starts at the earliest turn within it, so no
first show reads or replays more; a last turn longer than that is all
read.")

(defun romacs-agent--journal-tail (session turns &optional end)
  "Where to replay SESSION's records from to draw its last TURNS prompts
before place END: (FROM . PROMPTS), as `romacs-agent--journal-file-tail'
says, of whichever holds them: a journal's tail is read from its end."
  (if (romacs-agent-events-p session)
      (romacs-agent-events-tail session turns end)
    (romacs-agent--journal-file-tail session turns end)))

(defun romacs-agent-tail-start (session turns records &optional end)
  "Where a reader of SESSION's last TURNS turns before place END, its end
by default, begins: the place of the TURNSth latest turn's start
\(`romacs-agent--journal-tail'), nil for its start; but no more than
RECORDS of an imported session's records before END (`romacs-agent-events-p'),
within a turn longer than that.  A chat begins there, and so does the
history the agents service reads for one."
  (let ((from (car (romacs-agent--journal-tail session turns end))))
    (if-let* (((romacs-agent-events-p session))
              (end (or end (romacs-agent--journal-end session)))
              ((> (- end (or from 0)) records)))
        (- end records)
      from)))

(defun romacs-agent--journal-file-tail (session turns &optional end begin budget)
  "Where to replay SESSION's journal from to draw its last TURNS prompts
between bytes BEGIN and END (its start and end by default): (FROM .
PROMPTS), FROM the byte of a prompt that started its turn with none
under way, at least TURNS back, or nil to replay all of it, PROMPTS
then the prompts in the bytes read (all of them when those reach its
start).  Within BUDGET bytes of END (by default
`romacs-agent-journal-tail-bytes'; `none', no bound, for turns asked
for by hand): further back, the earliest such prompt within them, fewer
turns; none within them (one turn longer than that), all of it.
A prompt's record is told from its line's end
\(`romacs-agent--prompt-line-end'), looked for from END in growing
spans, so a long journal is read only as far back as its last turns
go."
  (let* ((journal (expand-file-name "journal.jsonl" (romacs-agent-dir session)))
         (end (or end (file-attribute-size (file-attributes journal))))
         (probe (romacs-agent--scratch session))
         (begin (or begin 0))
         (budget (cond ((eq budget 'none) most-positive-fixnum) (budget) (t romacs-agent-journal-tail-bytes)))
         (span 262144) (found nil)
         ;; Each record parsed, by its byte: one parse a record, across the spans.
         (memo (make-hash-table :test #'eql)))
    (if (not (and end (file-readable-p journal))) (cons nil 0)
      (with-temp-buffer
        (while (not found)
          (let* ((reach (min span budget))
                 (start (romacs-agent--journal-span journal (max begin (- end reach)) end))
                 (last (or (= start begin) (>= reach budget)))
                 (seen 0) (cut nil) (at nil) (earliest nil))
            ;; Begun inside a record: its part is no line's start.
            (when (> start begin)
              (goto-char (point-min))
              (narrow-to-region (min (point-max) (1+ (line-end-position))) (point-max)))
            ;; Back to the TURNSth prompt, then on to one that came with
            ;; no turn under way: a replay from it parses nothing begun
            ;; before it.  With no prompt before it, it is no cut.
            (let ((prompts (romacs-agent--prompt-lines)))
              (while (and prompts (not (and cut (> seen cut))))
                (goto-char (pop prompts))
                (setq seen (1+ seen))
                (when (and (not cut) (>= seen turns) (romacs-agent--turn-free-p session probe (= start begin) memo start))
                  (setq cut seen at (+ start (1- (position-bytes (point))))))
                ;; At the budget, the earliest such prompt within it will do.
                (when (and last (not cut) (> start begin) (romacs-agent--turn-free-p session probe nil memo start))
                  (setq earliest (cons (+ start (1- (position-bytes (point)))) seen)))))
            (setq found (cond ((and cut (> seen cut)) (cons at cut))
                              ((= start begin) (cons nil seen))
                              ;; At the budget, the journal goes on before it.
                              ((and last cut) (cons at cut))
                              (last (or earliest (cons nil seen)))))
            (setq span (* 4 span))))
        found))))

(defun romacs-agent--journal-notes (session type &optional end)
  "SESSION's notes of TYPE (a string) before place END, oldest first."
  (if-let* ((seam (romacs-agent-events-seam session)))
      (append (romacs-agent-events-notes session type (if end (min end (car seam)) (car seam)))
              (when-let* (((null end)) (from (cdr seam)))
                (romacs-agent--journal-file-notes session type nil from)))
    (romacs-agent--journal-file-notes session type end)))

;;; Delivery records

(defun romacs-agent-events--ere-quote (text)
  "TEXT as a POSIX extended regexp matching it alone, as grep -E reads one."
  (replace-regexp-in-string "[][\\.*^$+?(){}|]" "\\\\\\&" text t))

(defun romacs-agent--sent-queued (session ids)
  "What SESSION's records say of IDS, kept messages of its: (SENT . UNSURE),
those an input record names (romacsQueued, or romacsJoined among those
written with it; written as an editor ended, its kept row not yet let go)
and those whose lookup failed.  Looked for as they are written, never by
reading its records here: in SQLite by a query of its own inputs, an old
chat's, which joins none, and in its journal by grep."
  ;; Its id a UUID: as JSON, itself in quotes.
  (let* ((key (lambda (id) (format "\"romacsQueued\":\"%s\"" id)))
         (joined (lambda (id) (format "\"romacsJoined\":\\[[^]]*\"%s\"" (romacs-agent-events--ere-quote id))))
         ;; Whether its records are in SQLite too; not known, every lookup is unsure.
         (imported (condition-case nil (romacs-agent-events-p session) (error 'unknown)))
         (db (and imported (ignore-errors (romacs-agent-events--db))))
         ;; Each: t sent, nil not, `unsure' its lookup failed.
         (in-store
          (lambda (id)
            (cond ((null imported) nil)
                  ((or (eq imported 'unknown) (null db)) 'unsure)
                  (t (condition-case nil
                         (and (sqlite-select db "select 1 from events where session = ? and kind = 'in' and instr(record, ?) > 0 limit 1"
                                             (list (romacs-agent-id session) (funcall key id)))
                              t)
                       (error 'unsure))))))
         (journal (and (romacs-agent-dir session) (expand-file-name "journal.jsonl" (romacs-agent-dir session))))
         (in-journal
          (lambda (id)
            ;; No directory, or no journal in one it can read: never written.
            (cond ((null journal) nil)
                  ((file-exists-p journal)
                   (let ((status (condition-case nil (call-process "grep" nil nil nil "-qE" "-e" (romacs-agent-events--ere-quote (funcall key id))
                                                                 "-e" (funcall joined id) journal)
                                   (error 2))))
                     (cond ((eql status 0) t) ((eql status 1) nil) (t 'unsure))))
                  ((file-accessible-directory-p (romacs-agent-dir session)) nil)
                  (t 'unsure))))
         ;; An old chat resumed has its inputs past SQLite's in its journal.
         (look (lambda (id)
                 (let ((stored (funcall in-store id)))
                   (if (eq stored t) t
                     (let ((journaled (funcall in-journal id)))
                       (if (eq journaled t) t (and (or stored journaled) 'unsure)))))))
        (sent nil) (unsure nil))
    (dolist (id ids)
      (let ((said (funcall look id)))
        (cond ((eq said t) (push id sent))
              ((eq said 'unsure) (push id unsure)))))
    (cons sent unsure)))

(provide 'romacs-agent-events)
;;; romacs-agent-events.el ends here
