;;; isolate-zygote.el --- Worker admission and zygote preparation  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:

;; A zygote (worker-vms design §2.2-2.4) is a worker prepared with a
;; feature set that then only forks.  Each pooled job for those features
;; runs in a child forked from it, which shares the zygote's prepared pages
;; until it writes them, runs that one job and exits: no job sees what an
;; earlier one left.  The zygote keeps one child forked ahead, its spare.
;; It is retired, with its spare, once anything its preparation read has
;; changed: the inherited variables, the files it loaded, the directories
;; of `load-path'.

;;; Code:

(defun romacs--isolate-zygotes-p ()
  "Whether pooled jobs run on forked workers here (`isolate-zygotes')."
  (if (eq isolate-zygotes 'world)
      (and (eq isolate-boot 'world) isolate-world t)
    isolate-zygotes))

(defun romacs--isolate-input-variables ()
  "The variables a zygote's preparation read: the inherited ones, but
`default-directory' only while `load-path' holds a relative directory.  A
job brings its own directory."
  (let ((relative nil))
    ;; nil stands for the current directory, as the loader reads it.
    (dolist (directory load-path)
      (when (or (null directory) (and (stringp directory) (not (file-name-absolute-p directory))))
        (setq relative t)))
    (if relative isolate-inherited-variables
      (delq 'default-directory (copy-sequence isolate-inherited-variables)))))

(defun romacs--isolate-inputs ()
  "The preparation inputs, as an alist of (VARIABLE . its value), a list
copied (`setenv' changes an entry in place)."
  (mapcar (lambda (variable)
            (let ((value (and (boundp variable) (symbol-value variable))))
              (cons variable (if (consp value) (copy-sequence value) value))))
          (romacs--isolate-input-variables)))

(defun romacs--isolate-inputs-current-p (inputs)
  "Whether the preparation INPUTS are what the variables hold now."
  (let ((same (equal (mapcar #'car inputs) (romacs--isolate-input-variables))))
    (dolist (input inputs same)
      (unless (and same (equal (cdr input) (and (boundp (car input)) (symbol-value (car input)))))
        (setq same nil)))))

(defun romacs--isolate-load-directories ()
  "The directories of `load-path', expanded (nil as the current one)."
  (let (directories)
    (dolist (directory load-path (nreverse directories))
      (when (or (null directory) (stringp directory))
        (push (expand-file-name (or directory ".")) directories)))))

(defun romacs--isolate-zygote-make (key)
  "Start the zygote for KEY (`romacs--isolate-zygote-key'): its record,
preparing.  The `live' one boots from the session's last live image and
loads nothing more; any other from the world, loading KEY's features."
  (romacs--isolate-zygote-evict)
  (let* ((image (and (eq key 'live) (romacs--live-image-last)))
         (inputs (romacs--isolate-inputs))
         (directories (romacs--isolate-load-directories))
         (stamp (romacs--isolate-stamp directories))
         (isolate (romacs--isolate-start-worker nil (if (eq key 'live) nil key) 'start image))
         (zygote (record 'isolate-zygote isolate key 'preparing nil inputs nil nil
                         directories stamp (float-time) nil nil isolate-job-memory-headroom nil nil)))
    (when image
      (puthash zygote (plist-get image :generation) romacs--isolate-zygote-images))
    ;; Its key, by which its children and its death find it.
    (aset isolate 4 key)
    (aset isolate 10 'zygote)
    (puthash key zygote romacs--isolate-zygotes)
    (isolate-on-done (romacs--isolate-submit isolate 'romacs--isolate-become-zygote
                                             (list isolate-job-memory-headroom) nil nil nil)
                     (lambda (future) (romacs--isolate-zygote-ready zygote future)))
    zygote))

(defun romacs--isolate-warm-functions (require)
  "The `isolate-zygote-warm-functions' of REQUIRE's features, in order."
  (let (functions)
    (dolist (entry isolate-zygote-warm-functions (nreverse functions))
      (when (memq (car entry) require) (push (cdr entry) functions)))))

(defun romacs--isolate-zygote-ready (zygote future)
  "ZYGOTE's preparation ended as FUTURE says: ready, with a spare forked,
and the idle pooled workers of its features retired; or refused
\(`romacs--isolate-zygote-refuse').  One forgotten while it prepared ends now."
  (cond ((not (eq (aref future 3) 'done)) (romacs--isolate-zygote-refuse zygote future))
        ((not (eq (gethash (aref zygote 2) romacs--isolate-zygotes) zygote))
         (romacs--isolate-end (aref zygote 1)))
        (t
         (let ((value (aref future 4)))
           ;; However large: what it holds its children share, where
           ;; workers of their own would each hold a copy (romacs#396).
           (aset zygote 6 (car value))
           (aset zygote 7 (nth 1 value))
           (aset zygote 11 (nth 2 value))
           ;; A child asked for while it prepared forks with these.
           (aset zygote 12 (cdr (romacs--isolate-zygote-affinity zygote)))
           (aset zygote 3 'ready)
           ;; The pool's idle workers of these features are not needed now.
           ;; A spare asked for while it prepared is forked now.
           (dolist (isolate (romacs--isolate-pooled))
             (when (and (eq (aref isolate 10) 'pool) (equal (aref isolate 4) (aref zygote 2)) (null (aref isolate 5)))
               (romacs--isolate-end isolate)))
           (unless (aref zygote 4)
             (romacs--isolate-fork-spare zygote))))))

(defun romacs--isolate-zygote-refuse (zygote future)
  "ZYGOTE's preparation failed as FUTURE says: ended with its spare, its
jobs running on pooled workers and told so (`isolate-future-degraded').
When it is still REQUIRE's zygote it is refused for the rest of the
session, and `isolate-error-functions' hears it as
`isolate-zygote-refused' with (REASON)."
  (let* ((value (aref future 4))
         (reason (if (eq (aref future 3) 'error) (list (car value) (nth 1 value))
                   (list (aref future 3))))
         (current (eq (gethash (aref zygote 2) romacs--isolate-zygotes) zygote)))
    (when current
      (aset zygote 3 'refused)
      (aset zygote 6 reason))
    (romacs--isolate-run (list (list (aref zygote 1) 'refuse reason current)))))

(defun romacs--isolate-zygote-current-p (zygote)
  "Whether nothing ZYGOTE's preparation read has changed since, the
budget its children are forked with included; while it prepares, the
files it loads are not known yet."
  (and (romacs--isolate-inputs-current-p (aref zygote 5))
       (eql (aref zygote 13) isolate-job-memory-headroom)
       ;; A live image's serves until a newer image is written.
       (let ((image (romacs--isolate-zygote-image zygote)))
         (or (null image) (eql image (romacs--live-image-generation))))
       (eql (aref zygote 9) (romacs--isolate-stamp (aref zygote 8)))
       (or (not (eq (aref zygote 3) 'ready))
           (eql (aref zygote 7) (romacs--isolate-stamp (aref zygote 6))))))

(defun romacs--isolate-zygote-retire (zygote)
  "Forget ZYGOTE and end it, its spare with it (`isolate-retire'), without
waiting."
  (remhash (aref zygote 2) romacs--isolate-zygotes)
  (aset zygote 4 nil)
  (romacs--isolate-end (aref zygote 1)))

(defun romacs--isolate-end (isolate)
  "End ISOLATE: retired when idle, else killed; nothing when it is gone,
its death delivered or not (`romacs--isolate-transition')."
  (condition-case nil (romacs--isolate-step isolate '(end))
    (isolate-error nil)))

(defun romacs--isolate-zygote-evict ()
  "Retire the least recently used zygote while `isolate-zygote-limit' are live."
  (when isolate-zygote-limit
    (while (>= (hash-table-count romacs--isolate-zygotes) (max 1 isolate-zygote-limit))
      (let (oldest)
        (maphash (lambda (_ zygote) (when (or (null oldest) (< (aref zygote 10) (aref oldest 10))) (setq oldest zygote)))
                 romacs--isolate-zygotes)
        (romacs--isolate-zygote-retire oldest)))))

(defun romacs--isolate-zygote-fork (zygote)
  "A new child of ZYGOTE, for one job; `isolate-process-limit' without
room for its process."
  (romacs--isolate-check-process 'fork (aref zygote 2))
  (let* ((parent (aref zygote 1))
         (id (romacs--isolate-fork-request (romacs--isolate-id parent)))
         (child (romacs--isolate-make id (isolate-name parent) (aref zygote 2) (aref parent 8))))
    (aset child 10 'job)
    (aset child 11 zygote)
    (when (eq (aref zygote 3) 'ready)
      (aset zygote 12 (cdr (romacs--isolate-zygote-affinity zygote))))
    (push child romacs--isolates)
    child))

(defun romacs--isolate-fork-spare (zygote)
  "Fork and store ZYGOTE's spare child, returning nil if it cannot start."
  (condition-case nil
      (aset zygote 4 (romacs--isolate-zygote-fork zygote))
    (error nil)))

(defun romacs--isolate-reserved ()
  "The bytes reserved for the running forked jobs: the budget each was
forked with."
  (let ((bytes 0))
    (dolist (isolate romacs--isolates bytes)
      (when (and (eq (aref isolate 10) 'job) (aref isolate 5))
        (setq bytes (+ bytes (or (aref (aref isolate 11) 13) 0)))))))

(defun romacs--isolate-memory-room-p (&optional headroom)
  "Whether the pool fits its memory limit with HEADROOM more bytes reserved."
  (or (null isolate-pool-memory-limit)
      (<= (+ (* 1024 (romacs--isolate-pool-memory)) (romacs--isolate-reserved) (or headroom 0))
          isolate-pool-memory-limit)))

(defun romacs--isolate-room-p (&optional zygote)
  "Whether one more forked job fits, on ZYGOTE if given: fewer than the
pool's width run, and its memory with the reservations of those and this
one is in bounds.  With nothing running one always fits: no job's end would
ever let it in."
  (let ((busy (romacs--isolate-busy-children)))
    (or (= busy 0)
        (and (< busy (isolate--pool-size zygote))
             (romacs--isolate-memory-room-p isolate-job-memory-headroom)))))

(defun romacs--isolate-zygote-live-p (key)
  "Whether KEY's zygote (`romacs--isolate-zygote-key') prepares or is
ready, so its jobs wait for it."
  (and (romacs--isolate-zygotes-p)
       (let ((zygote (gethash key romacs--isolate-zygotes)))
         (and zygote (memq (aref zygote 3) '(preparing ready)) t))))

(defun romacs--isolate-busy-children (&optional zygote)
  "How many forked children run a job, of ZYGOTE's (an isolate) if given."
  (let ((count 0))
    (dolist (isolate romacs--isolates count)
      (when (and (eq (aref isolate 10) 'job) (aref isolate 5)
                 (or (null zygote) (eq (aref (aref isolate 11) 1) zygote)))
        (setq count (1+ count))))))

(defun romacs--isolate-check-process (kind require)
  "Signal if a process of KIND with REQUIRE's features cannot start now."
  (unless (romacs--isolate-admit-p kind require)
    (signal 'isolate-process-limit (list (length romacs--isolates) isolate-process-limit))))

(defun romacs--isolate-ending-p ()
  "Whether a worker process will end without being asked: one retired, or
one running its only job (a forked child, a spent pool worker)."
  (let ((found nil))
    (dolist (isolate romacs--isolates found)
      (when (or (eq (aref isolate 3) 'retired)
                (and (aref isolate 5)
                     (or (eq (aref isolate 10) 'job) (and (romacs--isolate-one-job-p isolate) (aref isolate 6)))))
        (setq found t)))))

(defun romacs--isolate-admit-p (kind &optional require)
  "Whether one more worker process may begin now: fewer than
`isolate-process-limit' run, every role counted until it is reaped, and
for KIND `start' (a worker for pooled jobs, which may wait) the pool's
memory with its jobs' reservations is within `isolate-pool-memory-limit'
while any process is on its way out to free it.  KIND `create' is a
worker asked for outright, which cannot wait; `fork' a zygote's child,
whose job `romacs--isolate-room-p' judges.  The decision is
`romacs--isolate-admission''s.  Without room and nothing on its way
out, an idle worker of features other than REQUIRE is ended to make it
\(nil: the room comes at its end); with none to end,
`isolate-process-limit'."
  (let* ((count (length romacs--isolates))
         (limit isolate-process-limit)
         (ending (romacs--isolate-ending-p))
         (room (and (eq kind 'start) ending (romacs--isolate-memory-room-p)))
         (decision (romacs--isolate-admission kind count limit ending room)))
    (cond ((eq decision 'admit) t)
          ((eq decision 'wait) nil)
          ((romacs--isolate-evict-idle require) nil)
          (t (signal 'isolate-process-limit (list count limit))))))

(defun romacs--isolate-evict-idle (require)
  "End one idle worker of features other than REQUIRE, without waiting: a
pooled one, else the least recently used zygote none of whose children
runs a job.  Non-nil if one was."
  (let ((victim nil))
    (dolist (isolate (romacs--isolate-pooled))
      (when (and (null victim) (eq (aref isolate 10) 'pool) (null (aref isolate 5))
                 (not (equal (aref isolate 4) require)))
        (setq victim isolate)))
    (if victim
        (progn (romacs--isolate-end victim) t)
      (maphash (lambda (features zygote)
                 (when (and (not (equal features require)) (eq (aref zygote 3) 'ready)
                            (= 0 (romacs--isolate-busy-children (aref zygote 1)))
                            (or (null victim) (< (aref zygote 10) (aref victim 10))))
                   (setq victim zygote)))
               romacs--isolate-zygotes)
      (when victim
        (romacs--isolate-zygote-retire victim)
        t))))

(defun romacs--isolate-zygote-for (key make)
  "KEY's zygote (`romacs--isolate-zygote-key'), preparing, ready or
refused, or nil.  One dead or retired whose death is not delivered yet is
forgotten, its spare ended; one whose inputs changed, or a live image's
once a newer one is written, is retired, a refused one of an older image
forgotten.  MAKE starts a zygote for KEY when there is none: at the
process limit with nothing on its way out, the room is made, or
`isolate-process-limit' says there is none to make."
  (let ((zygote (gethash key romacs--isolate-zygotes)))
    (when (and zygote (memq (aref zygote 3) '(preparing ready)) (romacs--isolate-gone-p (aref zygote 1)))
      (romacs--isolate-zygote-retire zygote)
      (setq zygote nil))
    (when (and zygote (memq (aref zygote 3) '(preparing ready)) (not (romacs--isolate-zygote-current-p zygote)))
      (romacs--isolate-zygote-retire zygote)
      ;; Ending it may have resubmitted a queued child's job, which made
      ;; its replacement.
      (setq zygote (gethash key romacs--isolate-zygotes)))
    (when (and zygote (eq (aref zygote 3) 'refused) (romacs--isolate-zygote-image zygote)
               (not (eql (romacs--isolate-zygote-image zygote) (romacs--live-image-generation))))
      (remhash key romacs--isolate-zygotes)
      (setq zygote nil))
    (when (and make (null zygote) (romacs--isolate-admit-p 'start key))
      (setq zygote (condition-case nil (romacs--isolate-zygote-make key) (error nil))))
    zygote))

(defun romacs--isolate-zygote-worker (key make)
  "The spare child of KEY's zygote (`romacs--isolate-zygote-key'), forked
now if it has none, when the zygote is ready or preparing, nothing it read
has changed, and the pool has room (`romacs--isolate-room-p'); else nil.
A zygote whose inputs changed is retired.  MAKE starts a zygote for KEY
when there is none."
  (when (romacs--isolate-zygotes-p)
    (let ((zygote (romacs--isolate-zygote-for key make)))
      (when (and zygote (memq (aref zygote 3) '(preparing ready)) (romacs--isolate-room-p zygote))
        (aset zygote 10 (float-time))
        (when (and (aref zygote 4) (romacs--isolate-gone-p (aref zygote 4)))
          (aset zygote 4 nil))
        ;; A spare keeps the processors it was forked with.
        (let ((affinity (romacs--isolate-zygote-affinity zygote)))
          (when (and (aref zygote 4) affinity (not (eql (cdr affinity) (aref zygote 12))))
            (romacs--isolate-end (aref zygote 4))
            (aset zygote 4 nil)))
        (or (aref zygote 4)
            (and (romacs--isolate-admit-p 'fork key)
                 (romacs--isolate-fork-spare zygote)))))))

(defun romacs--isolate-gone-p (isolate)
  "Whether ISOLATE's process has ended, delivered or not: a wait point
delivers a death after it saw it, so an isolate may look live a while."
  (or (not (isolate-live-p isolate))
      (condition-case nil (romacs--isolate-reap (romacs--isolate-id isolate)) (error t))))

(defun romacs--isolate-replenish (zygote)
  "Prepare the next spare if ZYGOTE still owns its pool."
  (when (eq (gethash (aref zygote 2) romacs--isolate-zygotes) zygote)
    (romacs--isolate-fork-spare zygote)))

(defun romacs--isolate-forget-role (isolate)
  "ISOLATE has ended: a zygote is forgotten (a refused one stays, so its
features are not tried again); a spare leaves its zygote's slot."
  (let ((zygote (aref isolate 11)))
    (cond ((eq (aref isolate 10) 'zygote)
           (let ((record (gethash (aref isolate 4) romacs--isolate-zygotes)))
             (when (and record (eq (aref record 1) isolate) (not (eq (aref record 3) 'refused)))
               (remhash (aref isolate 4) romacs--isolate-zygotes))))
          ((and zygote (eq (aref zygote 4) isolate))
           (aset zygote 4 nil)))))

(defun isolate-zygote (require)
  "The zygote for REQUIRE's features, started now if there is none:
(FEATURES STATE PID SPARE-PID BUILD), STATE being `preparing', `ready' or
`refused', BUILD its binary identity once its hello came (the build every
child it forks is), else nil."
  (let ((key (romacs--isolate-zygote-key require)))
    (romacs--isolate-zygote-describe
     (or (gethash key romacs--isolate-zygotes)
         (romacs--isolate-zygote-make key)))))

(defun isolate-zygote-list ()
  "The zygotes, each as `isolate-zygote' describes it."
  (let (zygotes)
    (maphash (lambda (_ zygote) (push (romacs--isolate-zygote-describe zygote) zygotes))
             romacs--isolate-zygotes)
    zygotes))

(defun romacs--isolate-zygote-describe (zygote)
  "ZYGOTE's record as `isolate-zygote' describes it."
  (let ((spare (aref zygote 4)))
    (list (aref zygote 2) (aref zygote 3)
          (romacs--isolate-pid (romacs--isolate-id (aref zygote 1)))
          (and spare (romacs--isolate-pid (romacs--isolate-id spare)))
          (aref zygote 15))))

;;; isolate-zygote.el ends here
