;;; romacs-agent-watch-state.el --- Saved watches and what a session waits for  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Readers can check which jobs a session waits for without starting the
;; watch timer or registering tools.  The scheduler in romacs-agent-watch.el
;; uses these same records.

;;; Code:

(require 'cl-lib)
(require 'seq)
(require 'subr-x)
(require 'romacs-agent-journal)

(defun romacs-agent-watch-label (unit)
  "Return the words for waiting on UNIT, with its full name on hover."
  (save-match-data
    (let* ((case-fold-search nil)
           (name (string-remove-suffix ".service" unit))
           (job (if (string-match-p "\\(?:\\`\\|-\\)dev-?check\\(?:-\\|\\'\\)" name)
                    "dev-check"
                  "a job"))
           (label (concat "waiting: " job)))
      (propertize label 'help-echo (concat label " · " unit)))))

(defvar romacs-agent-watch--schedules (make-hash-table :test #'equal)
  "Task id to its in-memory prompt schedule, independent of saved watches.")

(defvar romacs-agent-watch--watches (make-hash-table :test #'equal)
  "A task's id to its watches, oldest first, each a plist: (:unit UNIT
:output FILE :invocation ID), (:file FILE :section HEADING :seen KEYS
:version VERSION), or (:interval NAME :every SECONDS :prompt TEXT :next-at
TIME :ticks N :max-ticks MAX).  KEYS are the first words of the entries
already there.  VERSION records the file last checked here and is kept only
in memory.  TIME is a `float-time' the next tick is due; MAX may be nil.")

(defun romacs-agent-watch--ended-p (session)
  "Whether SESSION has been cancelled or explicitly stopped."
  (or (romacs-agent-cancelled session)
      (and (romacs-agent-stopped session) (not (romacs-agent-reaped-p session)))))

(defun romacs-agent-watch--stopped-p (session)
  "Whether SESSION's watches are over: it has been cancelled, explicitly
stopped or settled (`romacs-agent-settled-p')."
  (or (romacs-agent-watch--ended-p session) (romacs-agent-settled-p session)))

(defun romacs-agent-watch-unit (session)
  "Return SESSION's oldest watched unit, or nil if no unit is watched."
  (when-let* ((unit (seq-some (lambda (watch) (plist-get watch :unit))
                             (gethash (romacs-agent-id session) romacs-agent-watch--watches)))
              ((not (romacs-agent-watch--stopped-p session))))
    unit))

(defun romacs-agent-watch-active-p (session)
  "Whether SESSION has a watch, including a recurring checkpoint."
  (and (or (gethash (romacs-agent-id session) romacs-agent-watch--watches)
           (gethash (romacs-agent-id session) romacs-agent-watch--schedules))
       (not (romacs-agent-watch--stopped-p session))))

(defun romacs-agent-watch-waits (session)
  "What SESSION waits on of its watches, as (:units UNITS :files FILES),
each key only with some; nil when it watches neither.  Interval watches
are its own checkpoints, not something it waits on."
  (when-let* ((watches (gethash (romacs-agent-id session) romacs-agent-watch--watches))
              ((not (romacs-agent-watch--stopped-p session))))
    (cl-loop for key in '(:unit :file) for name in '(:units :files)
             for values = (delq nil (mapcar (lambda (watch) (plist-get watch key)) watches))
             when values append (list name values))))

;;; Records

(defun romacs-agent-watch--file (session)
  (expand-file-name "watches.json" (romacs-agent-dir session)))

;; A watch as its task's watches.json keeps it.
(defun romacs-agent-watch--encode (w)
  "W as a JSON object."
  (cond ((plist-get w :file)
         (romacs-mcp--object "file" (plist-get w :file) "section" (or (plist-get w :section) :null)
                             "seen" (vconcat (plist-get w :seen))))
        ((plist-get w :interval)
         (romacs-mcp--object "interval" (plist-get w :interval) "every" (plist-get w :every)
                             "prompt" (plist-get w :prompt) "nextAt" (plist-get w :next-at)
                             "ticks" (plist-get w :ticks) "maxTicks" (or (plist-get w :max-ticks) :null)))
        (t (romacs-mcp--object "unit" (plist-get w :unit) "output" (or (plist-get w :output) :null)
                               "invocation" (or (plist-get w :invocation) :null)
                               "collect" (or (plist-get w :collect) :null)))))

(defun romacs-agent-watch--decode (w now)
  "The watch JSON object W keeps.  An interval tick due before NOW, missed
while Romacs was down, comes a little after NOW: not all at once."
  (cond ((gethash "file" w)
         (list :file (gethash "file" w) :section (romacs-agent--value (gethash "section" w))
               :seen (append (gethash "seen" w) nil) :version nil))
        ((gethash "interval" w) (romacs-agent-watch--decode-interval w now))
        (t (list :unit (gethash "unit" w) :output (romacs-agent--value (gethash "output" w))
                 :invocation (romacs-agent--value (gethash "invocation" w))
                 :collect (romacs-agent--value (gethash "collect" w))))))

(defconst romacs-agent-watch--fewest-seconds 60
  "The shortest period of an interval watch.")

(defun romacs-agent-watch--decode-interval (w now)
  "The interval watch the JSON object W keeps, or nil when a field is
malformed: a corrupt record is dropped, the rest restored."
  (let ((name (gethash "interval" w)) (every (gethash "every" w)) (prompt (gethash "prompt" w))
        (next (gethash "nextAt" w)) (ticks (gethash "ticks" w))
        (max (romacs-agent--value (gethash "maxTicks" w))))
    (when (and (stringp name) (not (string-empty-p name))
               (integerp every) (>= every romacs-agent-watch--fewest-seconds)
               (stringp prompt) (not (string-blank-p prompt))
               (numberp next) (natnump ticks) (or (null max) (and (integerp max) (> max 0))))
      (romacs-agent-watch--interval name every prompt (if (< next now) (+ now (min 60 every)) next)
                                    ticks max))))

(defun romacs-agent-watch--interval (name every prompt next-at ticks max-ticks)
  "An interval watch NAME: PROMPT every EVERY seconds, next at NEXT-AT,
told TICKS times, ended after MAX-TICKS when that is non-nil."
  (list :interval name :every every :prompt prompt :next-at next-at :ticks ticks :max-ticks max-ticks))

(defun romacs-agent-watch--write (session watches)
  "Keep WATCHES in SESSION's directory, or remove its watch file."
  (let ((file (romacs-agent-watch--file session)))
    ;; Marked before its file is written, unmarked after it goes: a stop
    ;; between leaves a mark too many, which a load sees through.
    (when watches (romacs-agent-mark (romacs-agent-id session) 'watches t))
    (if watches
        (romacs-agent--write-json file (vconcat (mapcar #'romacs-agent-watch--encode watches)))
      (when (file-exists-p file) (delete-file file)))
    (unless watches
      (with-demoted-errors "romacs_task_watch: clearing the watch mark: %S"
        (romacs-agent-mark (romacs-agent-id session) 'watches nil)))))

(defun romacs-agent-watch--put (id watches)
  "Make WATCHES, nil for none, the task ID's: its summary's watched unit
follows (`romacs-agent-watch-unit')."
  (if watches (puthash id watches romacs-agent-watch--watches) (remhash id romacs-agent-watch--watches))
  (romacs-agent--summary-stale id))

(provide 'romacs-agent-watch-state)
;;; romacs-agent-watch-state.el ends here
