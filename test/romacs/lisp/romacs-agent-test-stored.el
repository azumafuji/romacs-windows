;;; romacs-agent-test-stored.el --- Sessions as a chat finds them, for tests -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; An earlier build moved sessions' records to SQLite, where a chat still
;; reads them.  Nothing writes them now but these: a test makes a
;; session's records an old chat's (`romacs-agent-test-import') as that
;; build left them, before its chat is drawn.

;;; Code:

(require 'cl-lib)
(require 'romacs-agent)
(require 'romacs-agent-events)

(defmacro romacs-agent-test-with-store (&rest body)
  "BODY with a sessions database of its own, in a state root of its own:
no session's records or turns seen before it are taken for its own."
  (declare (indent 0))
  `(let* ((store-root (file-name-as-directory (make-temp-file "romacs-store-" t)))
          (process-environment (cons (concat "XDG_STATE_HOME=" store-root) process-environment))
          (romacs-agent-store--db nil) (romacs-agent-store--id-sets nil))
     (unwind-protect (progn ,@body)
       (when (cdr romacs-agent-store--db) (ignore-errors (sqlite-close (cdr romacs-agent-store--db))))
       (ignore-errors (romacs-agent-store--release-owner))
       (delete-directory store-root t))))

(defconst romacs-agent-test--store-schema
  '("create table if not exists events (
       session text not null, seq integer not null, t real, kind text, record text not null)"
    "create index if not exists events_seq on events (session, seq)"
    "create index if not exists events_kind on events (session, kind, seq)"
    "create table if not exists imported (session text primary key, at real) without rowid")
  "The tables an earlier build kept sessions' records in.")

(defun romacs-agent-test--store-write (function)
  "Call FUNCTION with the store opened to write, its tables made, as an
earlier build wrote it; the editor opens it anew to read after."
  (when (cdr romacs-agent-store--db) (ignore-errors (sqlite-close (cdr romacs-agent-store--db))))
  (setq romacs-agent-store--db nil)
  (make-directory (file-name-directory (romacs-agent-store--file)) t)
  (let ((db (sqlite-open (romacs-agent-store--file))))
    (unwind-protect
        ;; In WAL, as that build kept it: closed last, its -wal and -shm
        ;; go, and the editor's read-only open has none to lean on.
        (progn (sqlite-pragma db "journal_mode = WAL")
               (dolist (statement romacs-agent-test--store-schema) (sqlite-execute db statement))
               (funcall function db))
      (sqlite-close db))))

(defun romacs-agent-test--kind (record)
  "RECORD's kind: its key other than seq and time."
  (catch 'kind
    (maphash (lambda (key _) (unless (member key '("seq" "t")) (throw 'kind key))) record)
    nil))

(defun romacs-agent-test--insert (db id line record)
  "Insert RECORD, LINE parsed, as session ID's into DB."
  (sqlite-execute db "insert into events values (?, ?, ?, ?, ?)"
                  (list id (gethash "seq" record) (gethash "t" record) (romacs-agent-test--kind record) line)))

(defun romacs-agent-test-append (session record)
  "Add RECORD (a table with its seq and time) to SESSION's records in the
store, as an earlier build added one."
  (romacs-agent-test--store-write
   (lambda (db) (romacs-agent-test--insert db (romacs-agent-id session) (romacs-agent--json record) record))))

(defun romacs-agent-test-old-records (session lines)
  "Make LINES (journal lines) SESSION's records in the store, the session
imported, as an earlier build left an old chat."
  (let ((id (romacs-agent-id session)))
    (romacs-agent-test--store-write
     (lambda (db)
       (sqlite-transaction db)
       (dolist (line lines)
         (when-let* ((line (string-trim-right line))
                     (record (ignore-errors (json-parse-string line)))
                     ((hash-table-p record))
                     ((integerp (gethash "seq" record))))
           (romacs-agent-test--insert db id line record)))
       (sqlite-execute db "insert or replace into imported values (?, ?)" (list id (float-time)))
       (sqlite-commit db)))))

(defun romacs-agent-test-import (session &optional keep)
  "Move SESSION's journal's records to the store, as an earlier build's
import left them (`romacs-agent-test-old-records'), its journal gone
unless KEEP.  Non-nil once done."
  (let ((journal (expand-file-name "journal.jsonl" (romacs-agent-dir session))))
    (romacs-agent-test-old-records
     session (and (file-exists-p journal)
                  (with-temp-buffer
                    (let ((coding-system-for-read 'utf-8)) (insert-file-contents journal))
                    (split-string (buffer-string) "\n" t))))
    (unless keep (delete-file journal))
    t))

(defun romacs-agent-test-stored (session)
  "Make SESSION an old chat: its journal's records in SQLite (the journal
kept) and its disk row written.  Non-nil when its records are in SQLite."
  (when (romacs-agent-test-import session t)
    ;; Its disk row, which a chat restored shows it from.
    (romacs-agent-test-write-row session)
    t))

(defun romacs-agent-test-write-row (session &optional state)
  "Write `manifest.json' and `status.json' for SESSION into its state directory.
Creates the directory if absent; STATE overrides SESSION's state when non-nil."
  (let* ((id (romacs-agent-id session))
         (dir (expand-file-name id (romacs-agent--state-root)))
         (options (romacs-agent-options session))
         (opts (make-hash-table :test #'equal))
         (manifest (make-hash-table :test #'equal))
         (status (make-hash-table :test #'equal))
         (st (or state (romacs-agent-state session) 'idle)))
    (make-directory dir t)
    (setf (romacs-agent-dir session) dir)
    (when-let* ((v (plist-get options :parent))) (puthash "parent" v opts))
    (when-let* ((v (plist-get options :effort))) (puthash "effort" v opts))
    (when-let* ((v (plist-get options :model))) (puthash "model" v opts))
    (when-let* ((v (plist-get options :request))) (puthash "request" v opts))
    (when (plist-get options :plan) (puthash "plan" t opts))
    (puthash "id" id manifest)
    (puthash "harness" (symbol-name (or (romacs-agent-harness session) 'claude)) manifest)
    (puthash "provider" (or (romacs-agent-provider session)
                            (symbol-name (or (romacs-agent-harness session) 'claude)))
             manifest)
    (when-let* ((v (romacs-agent-title session))) (puthash "title" v manifest))
    (when-let* ((v (romacs-agent-cwd session))) (puthash "cwd" v manifest))
    (when-let* ((v (romacs-agent-seen-seq session))) (puthash "seenSeq" v manifest))
    (when-let* ((v (romacs-agent-settled-seq session))) (puthash "settledSeq" v manifest))
    (when-let* ((v (plist-get options :resume-at))) (puthash "resumeAt" v manifest))
    (puthash "options" opts manifest)
    (romacs-agent--write-json (expand-file-name "manifest.json" dir) manifest)
    (puthash "state" (pcase st ('waiting-approval "ask") ('ended "exited") (_ (symbol-name st))) status)
    (puthash "harness" (symbol-name (or (romacs-agent-harness session) 'claude)) status)
    (puthash "hostRun" "test-run" status)
    (puthash "seq" (or (romacs-agent-input-seq session) (romacs-agent-done-seq session) 0) status)
    (when-let* ((v (romacs-agent-input-seq session))) (puthash "turnSeq" v status))
    (puthash "doneSeq" (or (romacs-agent-done-seq session) 0) status)
    (when-let* ((v (romacs-agent-model session))) (puthash "model" v status))
    (when-let* ((v (romacs-agent-last-time session))) (puthash "updated" v status))
    (when-let* ((v (romacs-agent-cost session))) (puthash "cost" v status))
    (when-let* ((v (romacs-agent-permission-mode session))) (puthash "permissionMode" v status))
    (when-let* ((v (romacs-agent-context-used session))) (puthash "contextUsed" v status))
    (when-let* ((v (romacs-agent-context-window session))) (puthash "contextWindow" v status))
    (when-let* ((v (romacs-agent-plan-offer session))) (puthash "planOffer" v status))
    (puthash "failed" (if (romacs-agent-failed session) "failed" :null) status)
    (romacs-agent--write-json (expand-file-name "host.json" dir)
                              (romacs-mcp--object "ring" t "hostRun" "test-run"))
    (romacs-agent--write-json (expand-file-name "status.json" dir) status)
    dir))

(provide 'romacs-agent-test-stored)
;;; romacs-agent-test-stored.el ends here
