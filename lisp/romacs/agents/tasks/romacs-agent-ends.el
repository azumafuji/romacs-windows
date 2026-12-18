;;; romacs-agent-ends.el --- Which task results still need delivery  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; A parent can receive a child's result by waiting for that turn, or
;; by waking on all turns through a sequence number.  Keep both receipts
;; available when loading a session, before any wake is scheduled.

;;; Code:

(require 'cl-lib)
(require 'romacs-agent-core)

(defvar romacs-agent--recovering-ends (make-hash-table :test #'eq :weakness 'key)
  "Sessions whose older turn ends owed their parent are still being read
back from their journal (`romacs-agent--recover-owed-ends').")

(defun romacs-agent--recovering-ends-p (session)
  "Whether SESSION's older owed turn ends are still being read back: its
ends wait to go to its parent till they are all there, in order."
  (and (gethash session romacs-agent--recovering-ends) t))

(defvar romacs-agent--ends-partial (make-hash-table :test #'eq :weakness 'key)
  "Sessions whose turn ends were folded from their journal's end alone (a
cold summary, a long journal's last turns): an end they owe their parent
may be older (`romacs-agent--recover-owed-ends').")

(defun romacs-agent--owed-p (session)
  "Whether SESSION's `owed' mark says it has a turn end to give its parent."
  (file-exists-p (expand-file-name (format "%s.owed" (romacs-agent-id session)) (romacs-agent--marks-dir))))

(defun romacs-agent--ends-unknown-p (session)
  "Whether SESSION's turn ends are not all known yet: still replayed
\(`romacs-agent--replaying-p'), folded from its journal's end alone till
its replay ends (`romacs-agent--ends-partial'), or older ones still read
back (`romacs-agent--recovering-ends-p'): what it owes is not known."
  (or (romacs-agent--replaying-p session) (gethash session romacs-agent--ends-partial)
      (romacs-agent--recovering-ends-p session)))

(defun romacs-agent--takes-ends-p (parent)
  "Whether the session PARENT, an id or nil, can still be given its
tasks' ends: recorded, and not cancelled."
  (and parent
       (if-let* ((loaded (gethash parent romacs-agent--sessions)))
           (not (romacs-agent-cancelled loaded))
         (let ((dir (expand-file-name parent (romacs-agent--state-root))))
           (and (file-directory-p dir) (not (file-exists-p (expand-file-name "cancelled" dir))))))))

(defvar romacs-agent-tools--held (make-hash-table :test #'eq :weakness 'key)
  "A coordinator to its end held while the tasks it delegated worked
\(`romacs-agent-tools--hand-on').  A restart loses none: the end stays
unanswered and its `owed' mark loads it, handed on anew.")

(defun romacs-agent-tools--woken-file (session)
  (expand-file-name "woken" (romacs-agent-dir session)))

(defvar romacs-agent-tools--woken-seqs (make-hash-table :test #'eq :weakness 'key)
  "Each session's last turn end delivered to its parent, as its file was
read or written here: an end is checked against it without reading it.")

(defun romacs-agent-tools--woken (session)
  "The journal seq of SESSION's last turn end delivered to its parent."
  (or (gethash session romacs-agent-tools--woken-seqs)
      (puthash session
               (or (ignore-errors (with-temp-buffer (insert-file-contents (romacs-agent-tools--woken-file session))
                                                    (string-to-number (buffer-string))))
                   0)
               romacs-agent-tools--woken-seqs)))

(defvar romacs-agent-tools--answered (make-hash-table :test #'equal)
  "A child's id to a table of its turn ends' seqs a `wait' answered with,
read once from its `answered' file.")

(defun romacs-agent-tools--answered-table (session)
  (or (gethash (romacs-agent-id session) romacs-agent-tools--answered)
      (let ((table (make-hash-table)) (file (expand-file-name "answered" (romacs-agent-dir session))))
        (when (file-readable-p file)
          (dolist (line (split-string (with-temp-buffer (insert-file-contents file) (buffer-string)) "\n" t))
            (puthash (string-to-number line) t table)))
        (puthash (romacs-agent-id session) table romacs-agent-tools--answered))))

(defun romacs-agent-tools--write-answered (session seq)
  "Keep that SESSION's turn end SEQ is answered, in its `answered' file."
  (write-region (format "%d\n" seq) nil (expand-file-name "answered" (romacs-agent-dir session)) t 'silent))

(defconst romacs-agent-tools--wake-rules '("end" "failure" "all" "none")
  "When a delegated task's end wakes its parent: each end; only a failed
one; once every task of the parent's delegated with \"all\" has ended; never
\(its result is romacs_task_status's).")

(defun romacs-agent-tools--wake-rule (child)
  (or (plist-get (romacs-agent-options child) :wake) "end"))

(defun romacs-agent-tools--wake-arg (wake)
  "WAKE, a wake rule asked for (`romacs-agent-tools--wake-rules') or nil;
else a `user-error'."
  (if (or (null wake) (member wake romacs-agent-tools--wake-rules)) wake
    (user-error "wake must be one of %s" (string-join romacs-agent-tools--wake-rules ", "))))

(defun romacs-agent-tools--reply-wakes-p (rule)
  "Whether a successful, non-quiet reply wakes the parent under RULE."
  (not (member rule '("none" "failure"))))

(defun romacs-agent-tools--quiet-p (result)
  "Whether a child's RESULT asks nothing of its parent: empty (a resumed
harness's own turn), or each paragraph starts with [quiet], so a report
after a quiet note still wakes it.  romacs_task_status still has it."
  (cl-every (lambda (paragraph) (string-prefix-p "[quiet]" paragraph))
            (split-string (or result "") "\r?\n[ \t\r]*\n" t "[ \t\r\n]+")))

(provide 'romacs-agent-ends)
;;; romacs-agent-ends.el ends here
