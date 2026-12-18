;;; romacs-agent-calls.el --- Remember tool calls across restarts  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; A relay asks what happened to an interrupted tool call before sending
;; it again. Append one line to calls.jsonl per change of state. When
;; compacting, remember that a missing call may have run. Only a whole
;; log can prove a request never ran.

;;; Code:

(require 'cl-lib)
(require 'json)
(require 'subr-x)
(require 'seq)
(require 'romacs-mcp)
(require 'romacs-agent-core)
(require 'romacs-agent-relay)

(defconst romacs-agent-tools--kept 1024
  "Calls a new server keeps from a session's log.")

(defconst romacs-agent-tools--dropped "older calls are no longer recorded")

(defvar romacs-agent-tools--calls (make-hash-table :test #'equal)
  "Session id to its calls: a table from a call's key to its record, and
`:forgotten', why a call not found may yet have run, if one may have.")

;;; Call records

(defun romacs-agent-tools--dir (session-id) (expand-file-name session-id (romacs-agent--state-root)))

(defun romacs-agent-tools--log-file (session-id) (expand-file-name "calls.jsonl" (romacs-agent-tools--dir session-id)))

(defun romacs-agent-tools--recorded-p (record)
  "Whether RECORD gives the relay an outcome it can trust."
  (pcase (gethash "state" record)
    ("running" t)
    ("done" (and (stringp (gethash "result" record))
                 (memq (gethash "failed" record :false) '(t :false))))))

(defun romacs-agent-tools--read-call (text table)
  "Fold one line of TEXT into TABLE. Return its key on first sight."
  (unless (string-blank-p text)
    (let* ((line (ignore-errors (json-parse-string text :object-type 'hash-table)))
           (key (and (hash-table-p line) (gethash "key" line)))
           (damage "a line of the call log is damaged"))
      (cond
       ((equal key "forgotten") (puthash :forgotten romacs-agent-tools--dropped table) nil)
       ((or (not (stringp key)) (string-empty-p key))
        (puthash :forgotten damage table) nil)
       (t
        (let ((new (eq (gethash key table :absent) :absent)))
          ;; A damaged update must also shadow an older result for this id.
          (unless (romacs-agent-tools--recorded-p line)
            (puthash :forgotten damage table)
            (setq line nil))
          (puthash key line table)
          (and new key)))))))

(defun romacs-agent-tools--compact (file table order)
  "Keep the latest calls in FILE and TABLE. ORDER lists the newest keys first."
  (dolist (key (nthcdr romacs-agent-tools--kept order)) (remhash key table))
  (puthash :forgotten romacs-agent-tools--dropped table)
  (let ((coding-system-for-write 'utf-8-unix))
    (romacs-mcp-write-private
     file (lambda ()
            (insert (romacs-agent--json (romacs-mcp--object "key" "forgotten")) "\n")
            (dolist (key (reverse (seq-take order romacs-agent-tools--kept)))
              (when-let* ((record (gethash key table)))
                (insert (romacs-agent--json record) "\n")))))))

(defun romacs-agent-tools--load (session-id)
  "Read SESSION-ID's call log, compacting it when long."
  (let ((table (make-hash-table :test #'equal)) (file (romacs-agent-tools--log-file session-id)))
    (if (not (file-readable-p file))
        (puthash :forgotten "Romacs has no call log for this session" table)
      (with-temp-buffer
        (let ((coding-system-for-read 'utf-8)) (insert-file-contents file))
        (goto-char (point-min))
        (let (order)
          (while (not (eobp))
            (let* ((text (buffer-substring (point) (line-end-position)))
                   (key (romacs-agent-tools--read-call text table)))
              (when key (push key order)))
            (forward-line 1))
          (when (> (length order) romacs-agent-tools--kept)
            (romacs-agent-tools--compact file table order)))))
    table))

(defun romacs-agent-tools--table (session-id &optional fresh)
  (or (and (not (and fresh (file-readable-p (romacs-agent-tools--log-file session-id))))
           (gethash session-id romacs-agent-tools--calls))
      (puthash session-id (romacs-agent-tools--load session-id) romacs-agent-tools--calls)))

(defun romacs-agent-tools--note (session-id key record)
  "Record RECORD for call KEY of SESSION-ID: in memory, and one line
appended to its log.  Past twice `romacs-agent-tools--kept' calls in
memory, its table is let go: the next call reads the log back, its
newest kept and the log compacted (`romacs-agent-tools--load'), so a
long run holds and appends a bounded number."
  (puthash "key" key record)
  (let ((table (romacs-agent-tools--table session-id)))
    (puthash key record table)
    (let ((dir (romacs-agent-tools--dir session-id)))
      (when (file-directory-p dir)
        (let ((coding-system-for-write 'utf-8-unix) (file (romacs-agent-tools--log-file session-id)))
          (write-region (concat (json-serialize record :false-object :false :null-object :null) "\n")
                        nil file t 'silent)
          (set-file-modes file #o600))
        ;; Written: the log has every record the table had.
        (when (> (hash-table-count table) (* 2 romacs-agent-tools--kept))
          (remhash session-id romacs-agent-tools--calls))))))

(defun romacs-agent-tools--key (peer id)
  "A call's key: the relay that sent it (its incarnation) and its request
ID, so a resumed harness reusing ids never reads another's record."
  (concat (or (process-get peer 'romacs-agent-relay) "") ":" (romacs-agent--json id)))

(defun romacs-agent-tools--text (value)
  "VALUE as the log keeps it: Unicode text (a raw byte U+FFFD), cut short."
  (romacs-mcp--unicode (truncate-string-to-width (if (stringp value) value (format "%S" value)) 1024)))

(defun romacs-agent-tools--finish (session key name start value failed)
  (romacs-agent-tools--note session key (romacs-mcp--object
                                         "state" "done" "tool" name "ms" (round (* 1000 (- (float-time) start)))
                                         "failed" (if failed t :false)
                                         "result" (romacs-agent-tools--text value))))

(defun romacs-agent-tools--call (peer id name run)
  "Run the tool call NAME, RUN, for PEER, recorded when PEER is a session's
relay (but romacs_call_outcome, which reads the record): `running' first,
then `done' with its result.  A deferred call runs until it answers."
  (let ((session (romacs-agent--peer-session peer)))
    (if (or (not session) (not id) (equal name "romacs_call_outcome"))
        (funcall run)
      (let ((key (romacs-agent-tools--key peer id)) (start (float-time)))
        (romacs-agent-tools--note session key (romacs-mcp--object "state" "running" "tool" name "at" start))
        (cl-flet ((invoke (function)
                    (let ((returned nil))
                      (unwind-protect
                          (prog1 (funcall function) (setq returned t))
                        (unless returned
                          (romacs-agent-tools--finish session key name start "signalled an error" t))))))
          (let ((value (invoke run)))
            (if (eq (car-safe value) 'romacs-mcp--deferred)
                (let ((poll (nth 1 value)))
                  (romacs-mcp-defer
                   (lambda ()
                     (when-let* ((answer (invoke poll)))
                       (romacs-agent-tools--finish session key name start (car answer) nil)
                       answer))
                   (nth 2 value) (nth 3 value)))
              (romacs-agent-tools--finish session key name start value nil)
              value)))))))

(defun romacs-agent-tools--outcome (arguments)
  "Read the log again for the call named by ARGUMENTS.
The relay retries only calls known never to have run."
  (let* ((peer (plist-get romacs-mcp--active :peer))
         (session (romacs-agent--peer-session peer))
         (table (and session (romacs-agent-tools--table session t)))
         (record (and table (gethash (romacs-agent-tools--key peer (gethash "id" arguments)) table))))
    (cond ((not session) (romacs-mcp--object "outcome" "unknown" "reason" "not an agent session"))
          ((and (not record) (gethash :forgotten table))
           (romacs-mcp--object "outcome" "unknown" "reason" (gethash :forgotten table)))
          ((not record) (romacs-mcp--object "outcome" "not executed"))
          ((equal (gethash "state" record) "running")
           (romacs-mcp--object "outcome" "unknown" "reason" "it was running when Romacs stopped"))
          (t (romacs-mcp--object "outcome" "done" "failed" (gethash "failed" record :false)
                                 "result" (gethash "result" record))))))

(provide 'romacs-agent-calls)
;;; romacs-agent-calls.el ends here
