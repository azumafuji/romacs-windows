;;; romacs-usage-query.el --- A session's errors and slow commands, read back from its usage log  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; `romacs-usage-query' reads the errors and slow commands a session's
;; usage log holds (romacs-usage-log.el, which writes them) and groups
;; them: errors by command, major mode and error symbol, slow commands by
;; command and major mode, the largest groups first.  An error storm, one
;; command failing the same way thousands of times, is one group with its
;; count.  The user's own errors (`romacs-usage-log-user-error-p': a C-g,
;; the buffer's end, a refusing command) are left out and counted.
;;
;; `romacs-usage-query-records' is the grouping alone, over records as the
;; log's lines parse; the answer is JSON as it stands (`json-serialize').
;; The MCP tool romacs_usage_query (romacs-mcp-dev.el) answers with it.

;;; Code:

(require 'cl-lib)
(require 'seq)
(require 'subr-x)
(require 'romacs-usage-log)

(defconst romacs-usage-query-limit 20
  "How many groups of each kind an answer lists when not told.")

(defconst romacs-usage-query-max-limit 30
  "The most groups of each kind an answer lists: with their backtraces,
what an MCP answer can carry.")

(defun romacs-usage-query--error-parts (text)
  "The error symbol's name and the message in TEXT, an error record's
\"(SYMBOL . MESSAGE)\", as (NAME . MESSAGE)."
  (if (string-match "\\`(\\([^ ]+\\) \\. \\(\\(?:.\\|\n\\)*\\))\\'" text)
      (let ((message (match-string 2 text)) (name (match-string 1 text)))
        (cons name (or (ignore-errors (car (read-from-string message))) message)))
    (cons text "")))

(defun romacs-usage-query--noise-p (record name)
  "Whether error RECORD, of the error symbol NAME, is the user's own:
marked so when logged, or of `romacs-usage-log-user-conditions'."
  (or (eq (plist-get record :user) t)
      (let ((symbol (intern-soft name)))
        (and symbol (romacs-usage-log-user-error-p (list symbol))))))

(defconst romacs-usage-query--fields
  '(("error" (:command . stringp) (:mode . stringp) (:error . stringp))
    ("command" (:command . stringp) (:mode . stringp) (:ms . numberp))
    ("slow" (:command . stringp) (:mode . stringp) (:n . natnump) (:ms . numberp)
     (:redisplay_ms . numberp) (:max . numberp)))
  "The kinds of record read, each with its fields and the type each has.")

(defun romacs-usage-query--valid-p (record)
  "Whether RECORD's fields have their kind's types (`romacs-usage-query--fields'),
its time, if any, a number and its backtrace, if any, names."
  (let ((fields (cdr (assoc (plist-get record :kind) romacs-usage-query--fields)))
        (time (plist-get record :t)) (frames (plist-get record :backtrace)))
    (and fields
         (cl-every (lambda (field) (funcall (cdr field) (plist-get record (car field)))) fields)
         (or (null time) (numberp time))
         (or (null frames) (and (vectorp frames) (cl-every #'stringp frames))))))

(defun romacs-usage-query--group (table key make record)
  "The group KEY names in TABLE, made by MAKE when new, with RECORD's
time in its :first and :last."
  (let ((group (or (gethash key table) (puthash key (funcall make) table)))
        (time (plist-get record :t)))
    ;; MAKE gives every key, so `plist-put' changes the group in place.
    (when (numberp time)
      (unless (numberp (plist-get group :first)) (plist-put group :first time))
      (plist-put group :last time))
    group))

(defun romacs-usage-query--add (group &rest pairs)
  "Add to GROUP's numbers each of PAIRS, KEY then NUMBER; return GROUP."
  (cl-loop for (key number) on pairs by #'cddr
           do (plist-put group key (+ number (plist-get group key))))
  group)

(defun romacs-usage-query--error (table traces record name message)
  "Count error RECORD, of symbol NAME and MESSAGE, in TABLE's groups;
TRACES gives a backtrace by \"COMMAND NAME\"."
  (let* ((command (plist-get record :command)) (mode (plist-get record :mode))
         (group (romacs-usage-query--group
                 table (format "%s %s %s" command mode name)
                 (lambda ()
                   (list :command command :mode mode :error name :count 0 :first :null :last :null
                         :message message
                         :backtrace (or (gethash (format "%s %s" command name) traces) :null)))
                 record)))
    (plist-put (romacs-usage-query--add group :count 1) :message message)))

(defun romacs-usage-query--slow (table record)
  "Count slow command RECORD in TABLE's groups: a command record is one
slow command, a slow record N slow turns with their redisplays."
  (let* ((command (plist-get record :command)) (mode (plist-get record :mode))
         (ms (plist-get record :ms))
         (group (romacs-usage-query--group
                 table (format "%s %s" command mode)
                 (lambda () (list :command command :mode mode :count 0 :totalMs 0 :maxMs 0
                                  :turns 0 :turnMs 0 :redisplayMs 0 :turnMaxMs 0
                                  :first :null :last :null))
                 record)))
    (if (equal (plist-get record :kind) "command")
        (plist-put (romacs-usage-query--add group :count 1 :totalMs ms) :maxMs (max ms (plist-get group :maxMs)))
      (plist-put (romacs-usage-query--add group :turns (plist-get record :n) :turnMs ms
                                          :redisplayMs (plist-get record :redisplay_ms))
                 :turnMaxMs (max (plist-get record :max) (plist-get group :turnMaxMs))))))

(defun romacs-usage-query--slowest (group)
  "How long GROUP's slow commands took: their own time or their turns',
redisplays included, whichever is longer."
  (max (plist-get group :totalMs) (+ (plist-get group :turnMs) (plist-get group :redisplayMs))))

(defun romacs-usage-query--ranked (table score limit)
  "TABLE's groups, the highest SCORE, a function of a group, first, at
most LIMIT, as a vector."
  (let ((groups (sort (hash-table-values table)
                      (lambda (a b) (> (funcall score a) (funcall score b))))))
    (vconcat (seq-take groups limit))))

(defun romacs-usage-query--traces (records)
  "Each error kind's backtrace in RECORDS, by \"COMMAND SYMBOL\": the log
writes one with a kind's first error only, so it is taken from them all,
the first of a kind kept (a log two sessions wrote has one each)."
  (let ((traces (make-hash-table :test 'equal)))
    (dolist (record records traces)
      (when-let* (((equal (plist-get record :kind) "error"))
                  ((romacs-usage-query--valid-p record))
                  (frames (plist-get record :backtrace))
                  (key (format "%s %s" (plist-get record :command)
                               (car (romacs-usage-query--error-parts (plist-get record :error)))))
                  ((not (gethash key traces))))
        (puthash key frames traces)))))

(defun romacs-usage-query--count (state record since)
  "Count RECORD in STATE, a plist of the :errors and :slow groups' tables,
the :traces and the :counts, unless SINCE leaves it out."
  (let ((kind (plist-get record :kind)) (time (plist-get record :t))
        (counts (plist-get state :counts)))
    (cond
     ((and (equal kind "command") (null (plist-get record :ms))))
     ((not (romacs-usage-query--valid-p record)) (cl-incf (plist-get counts :malformed)))
     ((and since (null time)) (cl-incf (plist-get counts :undated)))
     ((and since (< time since)))
     ((equal kind "error")
      (let ((parts (romacs-usage-query--error-parts (plist-get record :error))))
        (if (romacs-usage-query--noise-p record (car parts))
            (cl-incf (plist-get counts :noise))
          (cl-incf (plist-get counts :errorCount))
          (romacs-usage-query--error (plist-get state :errors) (plist-get state :traces)
                                     record (car parts) (cdr parts)))))
     (t (if (equal kind "command") (cl-incf (plist-get counts :slowCount))
          (cl-incf (plist-get counts :slowTurns) (plist-get record :n)))
        (romacs-usage-query--slow (plist-get state :slow) record)))))

(defun romacs-usage-query-records (records &optional since limit)
  "The errors and slow commands in RECORDS, the log's lines as plists in
order, grouped, as a JSON-ready plist.  SINCE, seconds since the epoch,
keeps only records logged since then: those that carry no time are
counted as undated and left out.  At most LIMIT groups of each kind
\(`romacs-usage-query-limit').  The answer has :errors (groups of
:command, :mode, :error, :count, :first, :last, the latest :message, and
a :backtrace when the log has one) and :slow (groups of :command and
:mode: :count slow commands, :totalMs and :maxMs their time; :turns slow
turns, :turnMs their loops' time, :redisplayMs their redisplays' and
:turnMaxMs the longest; :first, :last), each the largest first;
:errorCount, :slowCount, :slowTurns; :errorGroups and :slowGroups, how
many there are in all; :noise, the user's own errors left out;
:undated; and :malformed, records whose fields have the wrong types."
  (let ((state (list :errors (make-hash-table :test 'equal) :slow (make-hash-table :test 'equal)
                     :traces (romacs-usage-query--traces records)
                     :counts (list :errorCount 0 :slowCount 0 :slowTurns 0 :noise 0 :undated 0 :malformed 0)))
        (limit (or limit romacs-usage-query-limit)))
    (dolist (record records)
      (romacs-usage-query--count state record since))
    (append (list :since (or since :null)
                  :errors (romacs-usage-query--ranked (plist-get state :errors)
                                                      (lambda (group) (plist-get group :count)) limit)
                  :slow (romacs-usage-query--ranked (plist-get state :slow) #'romacs-usage-query--slowest limit)
                  :errorGroups (hash-table-count (plist-get state :errors))
                  :slowGroups (hash-table-count (plist-get state :slow)))
            (plist-get state :counts))))

(defun romacs-usage-query--read (file)
  "The error, slow command and slow turn records in FILE, a usage log,
as plists in order, a JSON false :false; a line that does not parse is
skipped."
  (with-temp-buffer
    (let ((records nil))
      (insert-file-contents file)
      (goto-char (point-min))
      (while (re-search-forward "^{\"kind\":\"\\(?:error\"\\|slow\"\\|command\"[^\n]*\"ms\":\\)" nil t)
        (let ((line (buffer-substring-no-properties (line-beginning-position) (line-end-position))))
          (when-let* ((record (ignore-errors
                                (json-parse-string line :object-type 'plist :null-object nil :false-object :false))))
            (push record records)))
        (forward-line 1))
      (nreverse records))))

(defun romacs-usage-query-time (since)
  "SINCE as seconds since the epoch: a number already, or an ISO 8601
string such as \"2026-12-11T09:30:00+02:00\".  nil stays nil."
  (cond ((null since) nil)
        ((numberp since) since)
        ((and (stringp since) (ignore-errors (float-time (date-to-time since)))))
        (t (user-error "since is seconds since the epoch or an ISO 8601 time, not %S" since))))

(defun romacs-usage-query (&optional since limit file)
  "The errors and slow commands this session logged, grouped by command
and major mode, the user's own errors (end of buffer, C-g...) left out:
`romacs-usage-query-records' over the usage log FILE (default
`romacs-usage-log-file', the session's, written out first).  SINCE,
seconds since the epoch or an ISO 8601 string, keeps only what was
logged since then; LIMIT, at most `romacs-usage-query-max-limit', bounds
the groups of each kind.  Besides, :log
names the file read (:null when the session keeps none) and :now the
time, a SINCE for a later call."
  (let ((since (romacs-usage-query-time since))
        (file (or file romacs-usage-log-file)))
    (unless (or (null limit) (and (natnump limit) (<= 1 limit romacs-usage-query-max-limit)))
      (user-error "limit is an integer from 1 to %d, not %S" romacs-usage-query-max-limit limit))
    (when (and file (equal file romacs-usage-log-file))
      (romacs-usage-log-flush))
    ;; Taken after the flush, whose records it stamps: as a later SINCE,
    ;; NOW leaves them out.
    (append (list :log (or file :null) :now (float-time))
            (romacs-usage-query-records
             (and file (file-readable-p file) (romacs-usage-query--read file))
             since limit))))

(provide 'romacs-usage-query)
;;; romacs-usage-query.el ends here
