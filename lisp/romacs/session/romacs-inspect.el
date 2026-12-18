;;; romacs-inspect.el --- Inspect the evaluator and recent stalls  -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Use M-x romacs-inspect to inspect live turns and workers alongside
;; recent input delays recorded by the session's usage logger.

;;; Code:

(require 'button)
(require 'cl-lib)
(require 'seq)
(require 'romacs-key-hint)

(defvar romacs-usage-log-file)
(declare-function romacs--inspect-frames "crates/romacs-vm/src/prims/backtrace.rs" ())
(declare-function isolate-list "vm/isolate" ())
(declare-function isolate-pending "vm/isolate" (isolate))
(declare-function romacs-turn-waits "crates/romacs-vm/src/prims/turn_claims.rs" ())
(declare-function romacs-turn-buried "crates/romacs-vm/src/prims/turn_claims.rs" ())
(declare-function isolate-name "vm/isolate" (isolate))

(defconst romacs-inspect--bytes (* 512 1024)
  "Maximum bytes of recent session history, plus one boundary byte.")

(defun romacs-inspect--read-stalls ()
  "Collect completed session stalls in this buffer, newest first."
  (let (stalls)
    (while (re-search-forward "\"kind\"[ \t]*:[ \t]*\"stall\"" nil t)
      (let ((row (ignore-errors
                   (json-parse-string
                    (decode-coding-string
                     (buffer-substring-no-properties (line-beginning-position)
                                                     (line-end-position)) 'utf-8)
                    :object-type 'plist :null-object nil))))
        (when (and (listp row)
                   (equal (plist-get row :kind) "stall")
                   (equal (plist-get row :during) "session")
                   (numberp (plist-get row :t))
                   (numberp (plist-get row :ms))
                   (numberp (plist-get row :met_ms)))
          (push row stalls)))
      (forward-line 1))
    stalls))

(defun romacs-inspect--history (file)
  "Read a bounded tail of FILE, returning stalls or an explanation."
  (cond
   ((null file) "Session logging is off.")
   ((file-remote-p file) "Remote session log unavailable.")
   ((not (file-regular-p file)) "Waiting for a session log.")
   (t
    (condition-case err
        (let* ((size (or (file-attribute-size (file-attributes file)) 0))
               (start (max 0 (- size romacs-inspect--bytes))))
          (with-temp-buffer
            (insert-file-contents-literally file nil (max 0 (1- start)) size)
            (goto-char (point-min))
            (when (> start 0) (forward-line 1))
            (romacs-inspect--read-stalls)))
      (file-error (error-message-string err))))))

(defun romacs-inspect--frames (names)
  "Insert frame NAMES with links to known functions."
  (insert "  ")
  (cl-loop for name in (append (seq-take names 10) nil)
           for symbol = (and (stringp name) (intern-soft name))
           for index from 0
           do (when (> index 0) (insert " ← "))
           (if (and symbol (fboundp symbol))
               (let ((fn symbol))
                 (insert-text-button name 'follow-link t
                                     'action (lambda (_) (find-function fn))))
             (insert (if (stringp name) name "λ"))))
  (insert "\n"))

(defun romacs-inspect--sample (row)
  "Return the last nonempty stack in ROW."
  (let ((samples (plist-get row :samples)))
    (when (vectorp samples)
      (cl-loop with last-stack
               for sample across samples
               when (and (vectorp sample) (> (length sample) 0))
               do (setq last-stack sample)
               finally return last-stack))))

(defun romacs-inspect--stall (row)
  "Insert one completed ROW from the usage log."
  (cl-flet ((field (key) (or (plist-get row key) "—")))
    (insert (propertize (format "%6s ms" (field :met_ms))
                        'face (if (> (field :met_ms) 0) 'warning 'shadow))
            (format "  %-7s  %s" (field :met)
                    (or (ignore-errors (format-time-string "%T" (field :t))) "—"))
            (if (plist-get row :buffer) (format "  %s" (field :buffer)) "")
            (if (plist-get row :command) (format "  %s" (field :command)) "")
            "\n"
            (format "  Total %s ms   CPU %s ms   GC %s ms   Blocked %s ms (%s calls)\n"
                    (field :ms) (field :cpu_ms) (field :gc_ms)
                    (field :blocked_ms) (field :blocked_calls)))
    (when (plist-get row :span)
      (insert (format "  Span %s   Sample answers %s/%s\n"
                      (field :span) (field :sample_answers) (field :sample_requests))))
    (if-let* ((names (romacs-inspect--sample row)))
        (romacs-inspect--frames names)
      (insert (propertize (if (plist-get row :sample_missing)
                              (format "  No stack   %s\n" (field :sample_missing))
                            "  No stack\n")
                          'face 'shadow)))
    (insert "\n")))

(defun romacs-inspect--recent (history)
  "Show up to 20 stalls in HISTORY ranked by input delay."
  (insert (propertize "Recorded input delay" 'face 'bold)
          (format "    last %d KiB of flushed history\n" (/ romacs-inspect--bytes 1024)))
  (cond
   ((stringp history) (insert history "\n"))
   ((null history) (insert "No completed session stalls in this range.\n"))
   (t
    (let ((ranked (seq-sort-by (lambda (row) (plist-get row :met_ms)) #'> history)))
      (insert (format "%d of %d stalls    %d with stacks\n\n"
                      (min 20 (length ranked)) (length ranked)
                      (seq-count #'romacs-inspect--sample ranked)))
      (mapc #'romacs-inspect--stall (seq-take ranked 20))))))

(defun romacs-inspect--turns (waits buried)
  "Show parked turn WAITS and session delays from BURIED."
  (insert (format "%d parked turns    %d delayed resumptions    longest %.1f ms\n"
                  (length waits) (car buried) (* 1000 (nth 2 buried))))
  (pcase-dolist (`(,id . ,wait) (seq-take waits 16))
    (insert (format "  #%s  %s\n" id
                    (if (bufferp wait) (or (buffer-name wait) "killed buffer") wait))))
  (when (> (length waits) 16) (insert "  …\n")))

(defun romacs-inspect--worker (worker)
  "Describe WORKER and its pending jobs."
  (format "%s (%d)" (or (isolate-name worker) "unnamed") (isolate-pending worker)))

(defun romacs-inspect--current (snapshot workers)
  "Insert evaluator SNAPSHOT and isolate WORKERS."
  (insert (propertize "Evaluator" 'face 'bold)
          (format "    %s    %s    %s frames\n"
                  (format-time-string "%T") (plist-get (plist-get snapshot :buffer) :str)
                  (plist-get snapshot :depth)))
  (romacs-inspect--frames
   (mapcar (lambda (frame) (plist-get frame :fn)) (plist-get snapshot :frames)))
  (insert "\n")
  (romacs-inspect--turns (romacs-turn-waits) (romacs-turn-buried))
  (insert (format "\n%d live workers (pending jobs)" (length workers)))
  (when workers
    (insert "    " (mapconcat #'romacs-inspect--worker
                              (seq-take workers 16) ", "))
    (when (> (length workers) 16) (insert " …")))
  (insert "\n\n"))

(defun romacs-inspect--refresh (frames)
  "Refresh the current inspection buffer from FRAMES and the usage log."
  (let ((snapshot (json-parse-string frames :object-type 'plist))
        (workers (isolate-list))
        (history (romacs-inspect--history (bound-and-true-p romacs-usage-log-file)))
        (inhibit-read-only t))
    (erase-buffer)
    (romacs-inspect--current snapshot workers)
    (romacs-inspect--recent history)
    (set-buffer-modified-p nil)
    (goto-char (point-min))))

(define-derived-mode romacs-inspect-mode special-mode "Inspect"
  "Inspect a snapshot of the evaluator and recently logged input delays.
Activate a frame button to visit its definition."
  (buffer-disable-undo)
  (setq-local revert-buffer-function
              (lambda (&rest _) (romacs-inspect--refresh (romacs--inspect-frames)))
              header-line-format
              '(:eval (romacs-key-hints '((revert-buffer . "Refresh")
                                          (forward-button . "Next frame")
                                          (quit-window . "Quit"))))))

;;;###autoload
(defun romacs-inspect ()
  "Show the current evaluator stack, live workers and recent session stalls.
The stack includes this inspection command.  Historical samples come
from the last 512 KiB of the session log at its most recent flush."
  (interactive)
  (let ((snapshot (romacs--inspect-frames))
        (buffer (get-buffer-create "*Romacs Inspect*")))
    (with-current-buffer buffer
      (unless (derived-mode-p 'romacs-inspect-mode)
        (when (or buffer-file-name (> (buffer-size) 0))
          (user-error "Inspection buffer name in use"))
        (romacs-inspect-mode))
      (romacs-inspect--refresh snapshot))
    (pop-to-buffer buffer)))

(provide 'romacs-inspect)
;;; romacs-inspect.el ends here
