;;; romacs-agent-journal-file.el --- Read records by byte offset in journal.jsonl  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Scan a supervisor's file for whole records, prompts and notes.
;; The session reader in romacs-agent-events.el also handles records
;; imported into SQLite, whose positions are sequence numbers.

;;; Code:

(require 'cl-lib)
(require 'json)
(require 'romacs-agent-core)

(declare-function romacs--journal-inputs "crates/romacs-vm/src/prims/agent_log.rs" (path ids))
(declare-function romacs--harness-log-open "crates/romacs-vm/src/prims/agent_log.rs" (logs &optional harness))
(declare-function romacs--harness-log-fill "crates/romacs-vm/src/prims/agent_log.rs" (handle direction lines bytes scan))
(declare-function romacs--harness-log-close "crates/romacs-vm/src/prims/agent_log.rs" (handle))

(defun romacs-agent--journal-file-inputs (session ids)
  "Return (COMPLETE . FOUND) for IDS named by inputs in SESSION's journal.
A session with no journal has no matches.  An inaccessible journal
leaves delivery uncertain."
  (condition-case nil
      (let* ((dir (romacs-agent-dir session))
             (file (and dir (expand-file-name "journal.jsonl" dir))))
        (cond ((null file) '(t))
              ((file-regular-p file) (romacs--journal-inputs file ids))
              ((or (file-exists-p file) (file-symlink-p file)) nil)
              ((file-accessible-directory-p dir) '(t))))
    (error nil)))

(defconst romacs-agent--journal-slice (* 1024 1024)
  "The bytes of a journal read at a time by `romacs-agent--journal-lines'.")

(defun romacs-agent--journal-lines (file offset &optional end)
  "FILE's whole lines from byte OFFSET, about `romacs-agent--journal-slice'
bytes of them (more when one line is longer), as (LINES . NEXT): LINES
decoded, NEXT the byte after the last, or nil when none follows; nil when
no whole line is left.  Bytes from END on, when given, are not read: what
was written since a reading began.  Its bytes are read as they are and
each line is decoded, so offsets are the file's own."
  (let ((size (min (or end most-positive-fixnum) (or (file-attribute-size (file-attributes file)) 0)))
        (slice romacs-agent--journal-slice) (found nil))
    (when (< offset size)
      (with-temp-buffer
        (set-buffer-multibyte nil)
        (while (not found)
          (erase-buffer)
          (insert-file-contents-literally file nil offset (min size (+ offset slice)))
          (goto-char (point-max))
          (cond ((search-backward "\n" nil t) (setq found (point)))
                ;; The file's last line, unended: it waits for its end.
                ((>= (+ offset slice) size) (setq found 'none))
                (t (setq slice (* 2 slice)))))
        (unless (eq found 'none)
          (cons (mapcar (lambda (line) (decode-coding-string line 'utf-8))
                        (split-string (buffer-substring-no-properties (point-min) found) "\n" t))
                (and (< (+ offset found) size) (+ offset found))))))))

(defun romacs-agent--parse-line (line)
  "LINE, a journal's, as its record, or nil."
  (ignore-errors (json-parse-string line :object-type 'hash-table :null-object :null :false-object :false)))

(defun romacs-agent--journal-page (journal large)
  "JOURNAL's last turns as the Rust journal pager reads them, all of it
when not LARGE: its page (:items :hole), or nil when it cannot be read."
  (when-let* ((handle (romacs--harness-log-open (list journal) 'journal)))
    (unwind-protect
        (if large
            (romacs--harness-log-fill handle 'up 2 262144 1048576)
          (romacs--harness-log-fill handle 'up 100000 524288 1048576))
      (romacs--harness-log-close handle))))

(defun romacs-agent--page-records (items)
  "The journal records a page's ITEMS hold, in order."
  (delq nil (mapcar (lambda (item)
                      (when (eq (car-safe item) 'line)
                        (let ((record (romacs-agent--parse-line (nth 3 item))))
                          (and (hash-table-p record) record))))
                    items)))

(defun romacs-agent--journal-file-last (session needles predicate &optional from)
  "The last record of SESSION's journal that PREDICATE holds for, or nil.
Only a line holding one of NEEDLES, strings, is parsed: the journal is
read back from its end in growing spans, so a long one is read only as
far back as that record, nor before byte FROM, a record's start."
  (let* ((journal (expand-file-name "journal.jsonl" (romacs-agent-dir session)))
         (end (file-attribute-size (file-attributes journal)))
         (from (or from 0))
         (pattern (regexp-opt needles)) (span 262144) (found nil))
    (when (and end (file-readable-p journal))
      (with-temp-buffer
        (set-buffer-multibyte nil)
        (while (and (not found) (> end from))
          (let ((start (max from (- end span))))
            (erase-buffer)
            (insert-file-contents-literally journal nil start end)
            ;; Begun inside a record: its part is read whole with the next span.
            (let ((first (if (= start from) (point-min)
                           (goto-char (point-min))
                           (min (point-max) (1+ (line-end-position))))))
              (goto-char (point-max))
              (while (and (not found) (re-search-backward pattern first t))
                (let ((record (ignore-errors
                                (json-parse-string
                                 (decode-coding-string (buffer-substring (line-beginning-position) (line-end-position)) 'utf-8)
                                 :object-type 'hash-table :null-object :null :false-object :false))))
                  (when (and (hash-table-p record) (funcall predicate record)) (setq found record))
                  (goto-char (line-beginning-position))))
              (setq end (if (= start from) from (+ start (1- first))) span (* 4 span)))))))
    found))

(defun romacs-agent--read-lines (function skip)
  "Call FUNCTION with each record of the current buffer's lines, in order,
but for those SKIP passes over (`romacs-agent--read-journal')."
  (goto-char (point-min))
  (let ((skip (and skip (save-excursion (funcall skip)))))
    ;; Each line's end by a newline's search: `line-end-position' over a
    ;; journal's long lines costs many times more.
    (while (not (eobp))
      (let* ((start (point))
             (end (if (search-forward "\n" nil t) (1- (point)) (point-max))))
        (unless (and skip (funcall skip start end))
          (let ((record (ignore-errors
                          (json-parse-string (buffer-substring start end)
                                             :object-type 'hash-table :null-object :null :false-object :false))))
            (when (hash-table-p record) (funcall function record))))
        (goto-char (min (1+ end) (point-max)))))))

(defun romacs-agent--read-journal-file (session function from end skip)
  "`romacs-agent--read-journal' of SESSION's journal file, FROM and END bytes."
  (let ((journal (expand-file-name "journal.jsonl" (romacs-agent-dir session))))
    (when (file-readable-p journal)
      (with-temp-buffer
        (let ((coding-system-for-read 'utf-8)) (insert-file-contents journal nil from end))
        (romacs-agent--read-lines function skip)))))

(defun romacs-agent--record-line-end (seq)
  "In the current buffer, bytes of a journal, the end of record SEQ's line
nearest its end, or nil.  A record's line ends with its seq and time (the
supervisor writes its keys sorted), or starts with its seq (written in
their order): either tells which record a line is without parsing it,
and nothing nested can stand at a line's start or end."
  (goto-char (point-max))
  (let ((sorted (format "\"seq\":%d,\"t\":" seq)) (found nil))
    (while (and (not found) (search-backward sorted nil t))
      (when (save-excursion (goto-char (match-end 0)) (looking-at "[-+.0-9eE]+}$"))
        (setq found (line-end-position))))
    (or found
        (progn (goto-char (point-max))
               (and (re-search-backward (format "^{\"seq\":%d," seq) nil t) (line-end-position))))))

(defun romacs-agent--journal-file-after (session seq &optional limit at)
  "The byte at which SESSION's journal goes on after its record SEQ (with
AT, the byte it begins at), looked for from the journal's end in growing
spans; nil when no line there is record SEQ (`romacs-agent--record-line-end').
With LIMIT, a number of bytes, `beyond' when the journal's last LIMIT bytes
hold no such line: it is further back, if anywhere."
  (let* ((journal (expand-file-name "journal.jsonl" (romacs-agent-dir session)))
         (size (file-attribute-size (file-attributes journal)))
         (span 16384) (found nil))
    (when size
      (with-temp-buffer
        (set-buffer-multibyte nil)
        (while (not found)
          (let ((start (max 0 (- size span))))
            (widen)
            (erase-buffer)
            (insert-file-contents-literally journal nil start size)
            ;; Begun inside a record: its part is no line's start.
            (when (> start 0)
              (goto-char (point-min))
              (narrow-to-region (min (point-max) (1+ (line-end-position))) (point-max)))
            (setq found (let ((end (romacs-agent--record-line-end seq)))
                          (cond (end (min size (if at (+ start (line-beginning-position) -1) (+ start end))))
                                ((= start 0) 'none)
                                ((and limit (<= start (- size limit))) 'beyond))))
            (setq span (* 4 span))))))
    (and (or (integerp found) (eq found 'beyond)) found)))

(defconst romacs-agent--prompt-line-end
  "\"romacsRequest\":[0-9]+\\(?:,\"[A-Za-z]+\":\"[^\"\\\\]*\"\\)*},\"seq\":[0-9]+,\"t\":[-+.0-9eE]+}$"
  "How a prompt's record line ends, whatever its harness: the request id
Romacs sent it under, the `in' object's last key but for plain words
after it (the supervisor writes keys sorted).  No string in a record can
hold it, as its quotes would be escaped there.")

(defun romacs-agent--prompt-lines ()
  "Where the current buffer's prompt lines start, the last first: its
key's text is looked for as a string, forward (a backward search costs
many times more over a journal's megabytes), and the line's end
\(`romacs-agent--prompt-line-end') matched only where it is found."
  (save-excursion
    (goto-char (point-min))
    (let ((starts nil))
      (while (search-forward "\"romacsRequest\":" nil t)
        (let ((at (match-beginning 0)))
          (when (save-excursion (goto-char at) (looking-at-p romacs-agent--prompt-line-end))
            (let ((start (line-beginning-position)))
              (when (save-excursion (goto-char start) (looking-at-p "{\"in\":"))
                (push start starts))))))
      starts)))

(defun romacs-agent--journal-span (journal start end)
  "Put bytes START to END of file JOURNAL in the current buffer, decoded,
in place of what it held, and return where they start: START, or the
next character's first byte when START falls inside one, so each
position's byte is that plus its `position-bytes' less one.  Decoded,
megabytes read many times faster here than as raw bytes; bytes that do
not decode as plain UTF-8 lines (a carriage return, a malformed
sequence) would break that, and are read as raw bytes instead."
  (widen)
  (erase-buffer)
  (set-buffer-multibyte t)
  (let ((start (if (= start 0) 0
                 (let ((head (with-temp-buffer
                               (set-buffer-multibyte nil)
                               (insert-file-contents-literally journal nil start (min end (+ start 4)))
                               (buffer-string))))
                   ;; UTF-8's continuation bytes are #x80 to #xBF.
                   (+ start (or (cl-position-if-not (lambda (byte) (<= #x80 byte #xbf)) head) (length head))))))
        (coding-system-for-read 'utf-8-unix))
    (insert-file-contents journal nil start end)
    ;; Each byte of the file is one of the buffer's, or it is no map.
    (unless (= (1- (position-bytes (point-max))) (- end start))
      (erase-buffer)
      (set-buffer-multibyte nil)
      (insert-file-contents-literally journal nil start end))
    start))

(defun romacs-agent--journal-file-notes (session type &optional end from)
  "SESSION's journal's notes of TYPE (a string) from byte FROM, a
record's start, to byte END, oldest first, each a hash table: their
lines are found by the type's text, which no string in a record can
hold, and only those are parsed."
  (let ((journal (expand-file-name "journal.jsonl" (romacs-agent-dir session)))
        (key (format "\"type\":%s" (json-serialize type))) (notes nil))
    (when (file-readable-p journal)
      (with-temp-buffer
        (let ((coding-system-for-read 'utf-8)) (insert-file-contents journal nil (or from 0) end))
        (goto-char (point-min))
        (while (search-forward key nil t)
          (let* ((line (buffer-substring (line-beginning-position) (line-end-position)))
                 (record (ignore-errors (json-parse-string line :object-type 'hash-table
                                                           :null-object :null :false-object :false)))
                 (note (and (hash-table-p record) (gethash "note" record))))
            (when (and (hash-table-p note) (equal (gethash "type" note) type)) (push note notes)))
          (forward-line 1))))
    (nreverse notes)))

(provide 'romacs-agent-journal-file)
;;; romacs-agent-journal-file.el ends here
