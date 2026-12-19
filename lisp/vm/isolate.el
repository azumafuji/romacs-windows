;;; isolate.el --- Isolated VMs that exchange frozen values and text  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:

;; The Lisp half of isolates (vm-concurrency design §4): worker VMs in
;; child processes that run a function on frozen arguments and answer with
;; a frozen result, over the leaf primitives of prims/isolate.rs.  A worker
;; adopts its spawner's world (or boots as its spawner did), sees none of
;; the spawner's later state, and is seeded once with
;; `isolate-inherited-variables'.  Ordinary messages and job data cross
;; frozen (`freeze'); closures cannot cross, a symbol or a lambda form with
;; `:bindings' can (ledger/divergences VM2-ISOLATE-CLOSURES).
;; `isolate-send-text' sends a string as up to 4096 UTF-8 bytes.  Text
;; bypasses freezing and arrives as (text GENERATION STRING) through
;; `isolate-receive' or `isolate-message-functions'.
;;
;; Not in GNU (ledger/divergences VM2-ISOLATE).  `isolate-await' re-signals a
;; worker's error where GNU's `thread-join' would store it in
;; `thread-last-error'.
;;
;; isolate-zygote.el handles preparation, admission and forking.
;; isolate-delivery.el handles waits, replies and shutdown, and provides
;; the isolate feature once the spawner's operations are defined.

;;; Code:

(defvar isolate-boot 'bare
  "How this VM booted, which its workers repeat: `world', `source' or `bare'.
The launcher sets it; a VM made by `Vm::new' is bare.")

(defvar isolate-world nil
  "The world this VM restored from, as (STORE . KEY), or nil.
A worker of a `world' VM adopts exactly this world.  One that cannot
refuses it: its jobs settle with `isolate-world-unavailable' and this is
set to nil, so later workers boot from source.")

(defvar isolate-compiled-store nil
  "The compiled-Lisp store this VM loads from, or nil.
A worker of a `world' VM loads its libraries from it too, never compiling
into it.  The launcher sets it.")

(defvar isolate-worker-program nil
  "The program a worker runs, or nil for this executable.
A worker of another build is refused at its hello
\(`romacs--isolate-hello-check'): a GUI master does not take
`romacs-vm-isolate' workers.")

(defvar isolate-worker-arguments nil
  "Arguments every worker is started with, after the boot arguments.")

(defvar isolate-pool-size nil
  "How many pooled jobs run at once before queueing.
nil means one fewer than the processors the workers may run on: those of a
zygote's forking thread, whose children inherit them, so whatever pins
the workers narrows the pool; without a zygote, those of this process.")

(defun romacs--isolate-zygote-affinity (zygote)
  "(COUNT . DIGEST) of the processors ZYGOTE's children would run on, at
most a second old; nil until it is ready."
  (let ((cached (aref zygote 14)))
    (if (and cached (< (- (float-time) (car cached)) 1.0))
        (cdr cached)
      (let ((affinity (and (aref zygote 11) (romacs--isolate-affinity (aref zygote 11)))))
        (aset zygote 14 (cons (float-time) affinity))
        affinity))))

(defun isolate--pool-size (&optional zygote)
  "The pool's bound: `isolate-pool-size', else from the processors of
ZYGOTE's children, of those of any ready zygote, or of this process."
  (or isolate-pool-size
      (let ((affinity (and zygote (romacs--isolate-zygote-affinity zygote))))
        (unless affinity
          (maphash (lambda (_ other)
                     (when (and (null affinity) (eq (aref other 3) 'ready))
                       (setq affinity (romacs--isolate-zygote-affinity other))))
                   romacs--isolate-zygotes))
        (max 1 (1- (if affinity (car affinity) (num-processors)))))))

(defvar isolate-zygotes 'world
  "Whether pooled jobs run on workers forked from a zygote.
A zygote is a worker prepared once with a feature set that then only
forks: each job gets a fresh child of it in milliseconds, which runs that
one job and exits.  t: always; nil: never (each job runs on a worker
spawned and prepared for it, which ends after it); `world': when this VM
restored from a world, as a session does.  Either way no pooled job sees
what another left.")

(defvar isolate-zygote-warm-functions nil
  "Alist of (FEATURE . FUNCTION): a worker prepared with features including
FEATURE calls FUNCTION once, after loading them.  A zygote does before it
forks, so its children inherit what FUNCTION caches for the session (a
program's version, say) instead of each child computing it again; every
other worker does too, so a job sees the same state on any.
What FUNCTION loads is part of the preparation: it does not count as a job
changing the features.  An error in FUNCTION is ignored.")

(defvar isolate-job-memory-headroom nil
  "Bytes a job on a forked child may grow its heap by, or nil for no cap.
When set, allocation below this runs no collection, whose garbage dies
with the child.  A child runs under the value its zygote was made with:
live growth past it ends the child at once with `isolate-memory-exhausted'
(data (BUDGET)).  The job's handlers, finalizers, `post-gc-hook' and
cleanups never see it.  The commands it reported get SIGHUP to their
groups at its death, as at any worker's; one it could not report or
cannot reach, or one that ignores SIGHUP, outlives it, as after a crash.")

(defvar isolate-pool-memory-limit nil
  "Bytes the pool may hold (proportional memory plus running jobs'
`isolate-job-memory-headroom'), or nil for no cap.  A job past it waits.")

(defvar isolate-zygote-limit nil
  "How many zygotes may live at once, or nil for no cap; LRU goes first.")

(defvar isolate-process-limit nil
  "How many worker processes may run at once, whatever their role:
zygotes, their spare and job children, pooled and created workers, and
those retired or ended but not yet reaped.  A pooled job past it waits; a
worker asked for outright (`isolate-create', `:fresh') signals
`isolate-process-limit'.  nil means no cap.")

(defvar isolate-refuse-degraded nil
  "Non-nil: a job that would run other than this VM asks
\(`isolate-future-degraded') signals `isolate-degraded' instead.  Read as
the job is dispatched: a job that waited for room is judged then, its
future settling with the error.")

(defvar romacs--isolate-zygote-headroom (* 1024 1024)
  "Heap entries a zygote reserves room for, so its children grow no table.")

(defvar isolate-queue-limit nil
  "Jobs and messages a worker may have waiting before `isolate-queue-full',
or nil for no cap.")

(defvar isolate-kill-timeout 1.0
  "Seconds `isolate-kill' gives a worker to exit on SIGTERM before SIGKILL.")

(defvar isolate-interrupt-timeout 2.0
  "Seconds `isolate-interrupt' gives a job to stop before the worker is killed.")

(defvar isolate-inherited-variables
  '(load-path default-directory process-environment exec-path user-emacs-directory)
  "Variables a new worker is seeded with, thawed into its own copies.
A value that cannot be frozen is left out.")

(defvar isolate-message-functions nil
  "Abnormal hook run in the spawner with (SENDER MESSAGE).
SENDER is the worker's isolate.  MESSAGE is the value sent by
`isolate-send' (frozen data, or a seed's private copies), the frame
\(text GENERATION STRING) from `isolate-send-text', or the frame
\(frame-error GENERATION (message REASON)) for a message that could not
be read.  Workers take parent messages with `isolate-receive'.")

(defvar isolate-error-functions nil
  "Abnormal hook run with (ISOLATE EVENT DATA) when a worker dies or is refused.")

(defvar isolate-error-backtrace nil
  "The worker's backtrace while `isolate-await' re-signals its error.")

(defvar romacs--isolates nil "The live isolates this VM spawned.")
(defvar romacs--isolate-generation 0 "The last job generation this VM issued.")
(defvar romacs--isolate-inbox nil
  "In a worker: frozen values and text frames not yet taken, oldest first.")
(defvar romacs--isolate-deferred nil "In a worker: jobs that arrived inside a job, oldest first.")
(defvar romacs--isolate-serving nil "In a worker: whether its loop runs.")
(defvar romacs--isolate-nested 0 "In a worker: how deep inside a job the frame loop runs.")
(defvar romacs--isolate-cancelled nil "In a worker: generations interrupted before they ran.")
(defvar romacs--isolate-zygotes (make-hash-table :test 'equal)
  "The zygotes, by feature list, and the one of the session's last live
image by `live' (`romacs--isolate-zygote-key'): [isolate-zygote ISOLATE
FEATURES STATE SPARE INPUTS FILES FILES-STAMP DIRECTORIES DIRECTORIES-STAMP
USED THREAD MASK HEADROOM AFFINITY BINARY]; THREAD its forking thread, MASK its
processors' digest at its last fork, HEADROOM the budget of its children,
AFFINITY \(TIME . (COUNT . DIGEST)) as last asked, BINARY its binary
identity, the build its hello named (`romacs--isolate-hello-build'),
which every child it forks shares.")
(defvar romacs--isolate-zygote-images (make-hash-table :test 'eq :weakness 'key)
  "Each zygote booted from the session's live image, its record a key, and
the generation of that image (`romacs--isolate-zygote-image').")

(defun romacs--isolate-zygote-image (zygote)
  "The generation of the live image ZYGOTE booted from, nil for the world."
  (gethash zygote romacs--isolate-zygote-images))

(defun romacs--isolate-zygote-key (require)
  "The key of the zygote for REQUIRE's features: `live', the zygote of the
session's last live image, when that image holds them all
\(`romacs--live-image-for'), else REQUIRE, a zygote of the world prepared
with them.  One zygote serves every feature set its image holds."
  (if (and (romacs--isolate-zygotes-p) (romacs--live-image-for require)) 'live require))
(defvar romacs--isolate-waiting nil
  "Futures of pooled jobs waiting for room in the pool, oldest first; at
most `isolate-queue-limit'.  Each has no isolate until it is dispatched.")
(defvar romacs--isolate-forks nil "In a zygote: the generations of the children asked for, oldest first.")
(defvar romacs--isolate-zygote nil "In a worker: non-nil once it became a zygote.")
(defvar romacs--isolate-job-worker nil "In a worker: non-nil in a child forked for one job.")
(defvar romacs--isolate-unprepared nil
  "In a worker: the error its preparation failed with, (CONDITION . DATA),
or nil.  A zygote is refused for it (`romacs--isolate-become-zygote').")
(defvar romacs--isolate-batch nil
  "While the effects of a lifecycle batch run (`romacs--isolate-run',
lisp/vm/isolate-lifecycle.el), (LATER): LATER the thunks, in order, to
run once they are all done; nil outside.  A transition an effect leads to
joins the batch, and a future resolved meanwhile
\(`romacs--isolate-resolve') is notified with it.")
(defvar romacs--isolate-next-deadline nil
  "The time the isolates next need a look: an interrupt deadline or a
retired worker's signal (`romacs--isolate-check-deadlines'); nil for none.")
(defvar romacs--isolate-job-headroom nil "In a zygote: `isolate-job-memory-headroom', from its spawner.")
(defvar romacs--isolate-baseline nil
  "In a worker: (LOADED TIMERS IDLE-TIMERS) before its preparation, LOADED
a hash table of the files `load-history' named.")
(defvar romacs--isolate-world-refusal nil
  "(REASON WORLD) once a worker refused the world, which later workers
then boot without (the `world-refused' row of `romacs--isolate-transition').")
(defvar romacs--isolate-retired nil
  "In a worker: a job changed the features, so queued jobs go back to the
spawner to run on a worker with the features they were queued for.")

(define-error 'isolate-error "Isolate error")
(define-error 'isolate-world-unavailable "No world for a worker isolate" 'isolate-error)
(define-error 'isolate-killed "Isolate killed" 'isolate-error)
(define-error 'isolate-died "Isolate died" 'isolate-error)
(define-error 'isolate-queue-full "Isolate queue full" 'isolate-error)
(define-error 'isolate-timeout "Isolate wait timed out" 'isolate-error)
(define-error 'isolate-refused "Isolate refused" 'isolate-error)
(define-error 'isolate-retired "Isolate retired" 'isolate-error)
(define-error 'isolate-process-limit "Isolate process limit reached" '(isolate-queue-full isolate-error))
;; Data: the job's degradations, as `isolate-future-degraded' lists them.
(define-error 'isolate-degraded "Isolate job would run degraded" 'isolate-error)
;; A zygote refused: its features' jobs run on pooled workers.  Data: (REASON).
(define-error 'isolate-zygote-refused "Isolate zygote refused" 'isolate-error)
;; A frame whose value could not be read: its generation's reply, from the
;; side that read it.  Data: (KIND REASON), KIND the frame's.
(define-error 'isolate-frame-error "Isolate frame unreadable" 'isolate-error)

(defun romacs--isolate-frame-error-reply (detail)
  "The error reply for a frame whose value could not be read: DETAIL is
\=(KIND REASON), as `romacs--isolate-take' gives it."
  (list 'isolate-frame-error detail nil (get 'isolate-frame-error 'error-conditions)))
;; The job failed, not its isolate: an `error', which its awaiter's
;; `error' handler catches.  Data: (BUDGET), in bytes.
(define-error 'isolate-memory-exhausted
  "Memory exhausted: the job grew past its budget, isolate-job-memory-headroom")

;;;; Records

;; An isolate: [isolate ID NAME STATE REQUIRE PENDING TAINTED DEADLINE
;; PROGRAM HELLO ROLE ZYGOTE WORLD ENDING].  STATE is `live', `killed', `retired' or `dead'; PENDING an alist of
;; (GENERATION . FUTURE) in order of submission, the first running; TAINTED
;; once a job changed the worker's features (not reused); DEADLINE
;; (GENERATION . TIME) after an interrupt; PROGRAM what the worker runs;
;; HELLO once the worker's hello arrived (it catches signals from then);
;; ROLE nil for a worker `isolate-create' made, `pool' for one the pool
;; made, `fresh' for one it made for a `:fresh' job (outside its bound;
;; one job each, as `pool'), `zygote', or `job' for a child forked for
;; one job; ZYGOTE the zygote record a `job' child is of; WORLD the (STORE . KEY) it was told
;; to adopt; ENDING (TIME . SIGNAL) once it was retired, SIGNAL the last
;; sent it since (nil, 15, 9; `romacs--isolate-check-deadlines').
(defun romacs--isolate-make (id name require program &optional world)
  "An isolate's record; WORLD is the (STORE . KEY) its worker was told to adopt."
  (record 'isolate id name 'live require nil nil nil program nil nil nil world nil))
(defun isolate-p (object) "Non-nil for an isolate." (eq (type-of object) 'isolate))
(defun romacs--isolate-id (isolate) (aref isolate 1))
(defun isolate-name (isolate) "ISOLATE's name, or nil." (aref isolate 2))
(defun isolate-live-p (isolate) "Non-nil while ISOLATE's worker runs." (eq (aref isolate 3) 'live))
(defun isolate-list () "The live isolates." (copy-sequence romacs--isolates))
(defun isolate-main-p () "Non-nil in the VM that spawns workers, not in one." (not (romacs--isolate-parent-p)))

;; A future: [isolate-future ISOLATE GENERATION STATE VALUE CALLBACKS JOB
;; DEGRADED].  STATE is `pending', `done', `error', `cancelled', `killed' or
;; `died'; JOB is a frozen (FUNCTION ARGS BINDINGS REQUIRE DIRECTORY)
;; or a backing holding an independent compiled request, as originally
;; queued, for a resubmission when its worker retires before running it;
;; DEGRADED how its worker runs other than asked, as dispatched.
(defun romacs--isolate-future (isolate generation job)
  (record 'isolate-future isolate generation 'pending nil nil job nil))
(defun isolate-future-p (object) "Non-nil for a future." (eq (type-of object) 'isolate-future))
(defun isolate-future-isolate (future) "The isolate FUTURE runs on." (aref future 1))
(defun isolate-future-degraded (future)
  "How FUTURE's job runs other than this VM asks, as its worker was when it
was dispatched: nil, or a list of (CONDITION . DATA), each condition an
error: `isolate-world-unavailable' (REASON WORLD), the worker booted
without the world a refusal made this VM forget; `isolate-zygote-refused'
\(REASON), it runs on a pooled worker since its features' zygote was
refused.  Its result is a normal one either way, the warm functions run;
the job ran slower than asked.  `isolate-error-functions' heard each
refusal as it happened."
  (aref future 7))
(defun isolate-future-done-p (future) "Non-nil once FUTURE is resolved." (not (eq (aref future 3) 'pending)))

(defun isolate-on-done (future callback)
  "Call CALLBACK with FUTURE once it is resolved, at a wait point; now if it is."
  (if (isolate-future-done-p future)
      (funcall callback future)
    (aset future 5 (cons callback (aref future 5))))
  future)

;;;; Spawning

(defun romacs--isolate-boot-arguments (&optional image)
  "The worker's boot arguments for this VM's boot: the world it adopts,
and the live IMAGE of this session (as `romacs--live-image-last' gives it)
it adopts in its place when it can; else the chain from source (a VM that
booted from source, or whose world is gone), else a bare VM.  A worker with
no world boots slower; one that cannot adopt the world refuses it once
\(the `world-refused' row of `romacs--isolate-transition')."
  (cond ((and (eq isolate-boot 'world) isolate-world)
         (append (list "--world" (car isolate-world) (cdr isolate-world))
                 (and image (list "--live-image" (plist-get image :file)
                                  (number-to-string (plist-get image :generation))))
                 (and isolate-compiled-store (list "--compiled-store" isolate-compiled-store))))
        ((memq isolate-boot '(world source)) (list "--source"))
        (t (list "--bare"))))

(defun romacs--isolate-seeds ()
  "The inherited variables as an alist of (SYMBOL . VALUE), the freezable ones."
  (let (seeds)
    (dolist (variable isolate-inherited-variables)
      (when (boundp variable)
        (let ((value (symbol-value variable)))
          (when (condition-case nil (progn (freeze value) t) (error nil))
            (push (cons variable value) seeds)))))
    (nreverse seeds)))

(defun romacs--isolate-prepare (seeds require &optional warm)
  "In a worker: install the SEEDS as this VM's own values, load REQUIRE and
call the functions WARM (`isolate-zygote-warm-functions'), ignoring their
errors."
  (dolist (seed seeds)
    (set (car seed) (thaw (cdr seed))))
  (setq romacs--isolate-baseline
        (list (let ((files (make-hash-table :test 'equal)))
                (dolist (entry load-history files)
                  (when (stringp (car-safe entry)) (puthash (car entry) t files))))
              (romacs--isolate-timers 'timer-list) (romacs--isolate-timers 'timer-idle-list)))
  (condition-case err
      (dolist (feature require)
        (require feature))
    (error (setq romacs--isolate-unprepared err)
           (signal (car err) (cdr err))))
  (dolist (function warm)
    (condition-case nil (funcall function) (error nil)))
  t)

(defun isolate-create (&rest keys)
  "Start a long-lived worker isolate; KEYS are :name and :require.
The worker boots as this VM did, is seeded with `isolate-inherited-variables'
and has the features of :require loaded.  `isolate-process-limit' when
that many workers run."
  (romacs--isolate-start-worker (plist-get keys :name) (plist-get keys :require) 'create))

(defun romacs--isolate-start-worker (name require kind &optional image)
  "Start a worker named NAME prepared with REQUIRE's features and their
warm functions, booted from the live IMAGE of this session when given
\(`romacs--isolate-boot-arguments'): its isolate; `isolate-process-limit'
without room for a process of KIND (`romacs--isolate-admit-p').  The world
it boots from is (live . GENERATION) for an image, whose refusal forgets
that image, never the world (`romacs--isolate-forget-world')."
  (romacs--isolate-check-process kind require)
  (let* ((arguments (append (list "--parent" (number-to-string (emacs-pid)))
                            (romacs--isolate-boot-arguments image)
                            isolate-worker-arguments))
         (program (or isolate-worker-program (romacs--isolate-executable)))
         (id (romacs--isolate-start program arguments))
         (isolate (romacs--isolate-make id name require program
                                        ;; A copy: the arguments are what the
                                        ;; worker was told, whatever later
                                        ;; becomes of `isolate-world'.
                                        (and (eq isolate-boot 'world) isolate-world
                                             (if image (cons 'live (plist-get image :generation))
                                               (cons (copy-sequence (car isolate-world))
                                                     (copy-sequence (cdr isolate-world))))))))
    (push isolate romacs--isolates)
    (condition-case err
        (romacs--isolate-submit isolate 'romacs--isolate-prepare (list (romacs--isolate-seeds) require (romacs--isolate-warm-functions require))
                               nil nil nil)
      ;; Gone already: its death is reported once delivered, not hidden
      ;; as a retirement.
      (isolate-died (signal (car err) (cdr err)))
      ;; Unprepared, it is no one's: it ends at once.
      (error (isolate-retire isolate) (signal (car err) (cdr err))))
    isolate))

(defun romacs--isolate-recycle ()
  "End the idle workers a job changed the features of: they are not reused.
Retired, not killed: each ends its loop by itself and nothing waits for
its exit here, where a killed worker's end cost a spawn hundreds of
milliseconds of the editor's under load.  A zygote and its children are
never recycled: a zygote runs no job but its preparation, and a child
ends after its one job."
  (dolist (isolate (copy-sequence romacs--isolates))
    (when (and (isolate-live-p isolate) (aref isolate 6) (null (aref isolate 5))
               (memq (aref isolate 10) '(nil pool fresh)))
      (isolate-retire isolate))))

(defun romacs--isolate-acquire (require fresh)
  "A worker for a pooled job requiring REQUIRE: a child of their zygote
when pooled jobs fork (`isolate-zygotes'), else a worker the pool made
with them that has taken no job yet, else a new one while
`isolate-pool-size' allows, making room by killing an idle such worker of
other features; else `queued', to wait for one to end.  A worker the
pool makes runs one job and ends (`romacs--isolate-submit'), so no
pooled job sees what another left.  FRESH asks for a new worker outside
the pool's bound."
  (romacs--isolate-refuse-degraded
   (romacs--isolate-degradation-for 'pool (and (eq isolate-boot 'world) isolate-world)
                                    (romacs--isolate-zygote-key require) nil))
  (romacs--isolate-recycle)
  (let ((key (romacs--isolate-zygote-key require))
        (live (romacs--isolate-pooled)))
    (cond (fresh (romacs--isolate-pool-create require 'create))
          ((romacs--isolate-zygote-worker key t))
          ((romacs--isolate-zygote-live-p key) 'queued)
          ((and (romacs--isolate-zygotes-p) (null (gethash key romacs--isolate-zygotes))
                (not (romacs--isolate-admit-p 'start key)))
           'queued)
          (t (romacs--isolate-acquire-pooled require (length live))))))

(defun romacs--isolate-acquire-pooled (require count)
  "Find or start a worker with REQUIRE's features, given COUNT pooled workers.
At capacity, replace the oldest idle worker or return `queued'."
  (let ((unspent (romacs--isolate-unspent)))
    (cond ((romacs--isolate-with-features unspent require))
          ((< count (isolate--pool-size))
           (if (romacs--isolate-admit-p 'start require)
               (romacs--isolate-pool-create require 'start)
             'queued))
          (t
           (let (idle)
             (dolist (worker unspent)
               (unless (aref worker 5) (setq idle worker)))
             (if (null idle) 'queued
               (isolate-kill idle)
               (romacs--isolate-pool-create require 'start)))))))

(defun isolate-pending (isolate)
  "How many jobs ISOLATE has queued or running."
  (length (aref isolate 5)))

(defun romacs--isolate-pooled ()
  "The live workers the pool made, what `isolate-pool-size' bounds: those
running their job, or prepared for one; not zygotes nor their children,
nor a caller's own (`isolate-create')."
  (delq nil (mapcar (lambda (i) (and (isolate-live-p i) (eq (aref i 10) 'pool) i)) romacs--isolates)))

(defun romacs--isolate-unspent ()
  "The live workers the pool made that have taken no job: the ones a
pooled job may go to."
  (delq nil (mapcar (lambda (i) (and (not (aref i 6)) i)) (romacs--isolate-pooled))))

(defun romacs--isolate-pool-create (require kind)
  "A worker the pool makes for REQUIRE's features, admitted as KIND
\(`romacs--isolate-admit-p'): one of the pool's (`pool'), or, for KIND
`create', a `:fresh' job's, outside its bound (`fresh')."
  (let ((isolate (romacs--isolate-start-worker nil require kind)))
    (aset isolate 10 (if (eq kind 'create) 'fresh 'pool))
    isolate))

(defun romacs--isolate-one-job-p (isolate)
  "Whether ISOLATE is a worker the pool made, which takes one job and ends."
  (memq (aref isolate 10) '(pool fresh)))

(defun isolate-idle-worker (require)
  "A worker prepared with REQUIRE's features and running nothing, or nil:
the spare child of REQUIRE's zygote, else an idle pooled worker."
  (or (condition-case nil (romacs--isolate-zygote-worker (romacs--isolate-zygote-key require) nil) (isolate-process-limit nil))
      (let (found)
        (dolist (isolate (romacs--isolate-unspent) found)
          (when (and (aref isolate 9) (null (aref isolate 5)) (equal (aref isolate 4) require))
            (setq found isolate))))))

(defun isolate-warm (require)
  "Prepare a worker with REQUIRE's features ahead of its first job: its
zygote when pooled jobs run on forked workers (`isolate-zygotes'), else a
pooled worker, unless one is live (prepared or preparing) or the pool is at
`isolate-pool-size' or `isolate-process-limit'; the isolate started, or nil."
  (let* ((key (romacs--isolate-zygote-key require))
         (zygote (and (romacs--isolate-zygotes-p) (gethash key romacs--isolate-zygotes))))
    (cond ((not (romacs--isolate-zygotes-p)) (romacs--isolate-warm-pooled require))
          ((null zygote)
           (condition-case nil (aref (romacs--isolate-zygote-make key) 1) (isolate-process-limit nil)))
          ;; Features no zygote can hold run on pooled workers.
          ((eq (aref zygote 3) 'refused) (romacs--isolate-warm-pooled require))
          (t (condition-case nil (romacs--isolate-zygote-worker key t) (isolate-process-limit nil)) nil))))

(defun romacs--isolate-warm-pooled (require)
  "Start a pooled worker with REQUIRE's features unless one that has taken
no job is live, or the pool is full, or no worker may start
\(`isolate-process-limit'); the isolate started, or nil."
  (romacs--isolate-recycle)
  (let ((live (romacs--isolate-pooled)))
    (and (not (romacs--isolate-with-features (romacs--isolate-unspent) require))
         (< (length live) (isolate--pool-size))
         (condition-case nil (romacs--isolate-pool-create require 'start) (isolate-process-limit nil)))))

(defun isolate-pooled-worker (require &optional if-busy)
  "A worker for background work with REQUIRE's features: an idle prepared
one (a zygote's spare child first), else a pooled one started now while the
pool has room, else one still preparing for its first job.  If its queue
is full or an ending worker can free room, return IF-BUSY.  Otherwise
return nil when no worker can take the job.
Unlike `isolate-spawn', never kill a worker of other features to make room."
  (when (or (null isolate-queue-limit) (> isolate-queue-limit 0))
    (let* ((key (romacs--isolate-zygote-key require))
           (worker (or (isolate-idle-worker require)
                      (condition-case nil (romacs--isolate-zygote-worker key t)
                        (isolate-process-limit nil))
                      (and (not (romacs--isolate-zygote-live-p key))
                           ;; A worker that cannot start, or prepare, is none.
                           (condition-case nil (romacs--isolate-warm-pooled require) (error nil)))
                      (romacs--isolate-with-features (romacs--isolate-unspent) require))))
      (cond ((and worker (or (null isolate-queue-limit) (< (isolate-pending worker) isolate-queue-limit))) worker)
            ((or worker (romacs--isolate-ending-p)) if-busy)))))

(defun romacs--isolate-with-features (isolates require)
  "The first of ISOLATES whose features are REQUIRE, or nil."
  (while (and isolates (not (equal (aref (car isolates) 4) require)))
    (setq isolates (cdr isolates)))
  (car isolates))

(defun romacs--isolate-check-room (isolate)
  "Signal before freezing or sending a job ISOLATE cannot accept."
  (unless (isolate-live-p isolate)
    (signal 'isolate-died (list isolate)))
  (when (and isolate-queue-limit (>= (length (aref isolate 5)) isolate-queue-limit))
    (signal 'isolate-queue-full (list isolate)))
  ;; A worker the pool made runs one job: what it leaves is no later job's.
  (when (or (and (eq (aref isolate 10) 'job) (aref isolate 5))
            (and (romacs--isolate-one-job-p isolate) (aref isolate 6)))
    (signal 'isolate-retired (list isolate))))

(defun romacs--isolate-submit (isolate function args bindings require directory &optional prepared)
  "Queue (apply FUNCTION ARGS) or PREPARED on ISOLATE and return its future."
  (romacs--isolate-check-room isolate)
  (when (and (eq (aref isolate 10) 'job) (not directory))
    (setq directory default-directory))
  (romacs--isolate-send-job
   isolate (or prepared (romacs--isolate-future nil 0 (freeze (list function args bindings require directory))))))

(defun romacs--isolate-send-job (isolate future)
  "Send FUTURE's snapshot to ISOLATE after checking capacity."
  ;; Publish ownership together with the post, before replenishing the pool.
  (let (replenish)
    (let ((inhibit-quit t) (generation (1+ romacs--isolate-generation)))
      (setq romacs--isolate-generation generation)
      (condition-case nil
          (romacs--isolate-post (romacs--isolate-id isolate) 'job generation (aref future 6))
        (isolate-died (signal 'isolate-died (list isolate))))
      (aset future 1 isolate)
      (aset future 2 generation)
      (aset isolate 5 (append (aref isolate 5) (list (cons generation future))))
      (setq replenish (romacs--isolate-taken isolate)))
    (when replenish (romacs--isolate-replenish replenish)))
  future)

(defun romacs--isolate-taken (isolate)
  "Mark ISOLATE spent and return the zygote whose spare it was, if any."
  (cond ((romacs--isolate-one-job-p isolate) (aset isolate 6 t) nil)
        ((eq (aref isolate 10) 'job)
         (let ((zygote (aref isolate 11)))
           (when (and zygote (eq (aref zygote 4) isolate))
             (aset zygote 4 nil)
             zygote)))))

(defun romacs--isolate-resubmit (future)
  "Queue FUTURE again with its original requirements and frozen payload."
  (let* ((job (aref future 6))
         (require (and (consp job) (thaw (nth 3 job))))
         (isolate (romacs--isolate-acquire require nil)))
    (if (eq isolate 'queued)
        (progn (aset future 1 nil)
               (setq romacs--isolate-waiting (cons future romacs--isolate-waiting)))
      (aset future 7 (romacs--isolate-refuse-degraded (romacs--isolate-degradation isolate)))
      (romacs--isolate-check-room isolate)
      (romacs--isolate-send-job isolate future))))

(defun romacs--isolate-enqueue (function args bindings require directory prepared)
  "Queue PREPARED or a new future until there is room in the pool."
  (when (and isolate-queue-limit (>= (length romacs--isolate-waiting) isolate-queue-limit))
    (signal 'isolate-queue-full (list require)))
  (let* ((job (unless prepared (freeze (list function args bindings require (or directory default-directory)))))
         (future (or prepared (romacs--isolate-future nil 0 job))))
    (setq romacs--isolate-waiting (nconc romacs--isolate-waiting (list future)))
    future))

(defun romacs--isolate-drain-waiting ()
  "Dispatch the waiting jobs, oldest first, until one is sent back: each
is judged by its own zygote's room."
  (let ((going t))
    (while (and going romacs--isolate-waiting)
      (let ((future (pop romacs--isolate-waiting)))
        (when (eq (aref future 3) 'pending)
          (romacs--isolate-resubmit-or-fail future)
          ;; Sent back to wait: nothing more goes now.
          (when (eq (car romacs--isolate-waiting) future) (setq going nil)))))))

(defun romacs--isolate-compute (job)
  "Submit compiled JOB to the worker pool and wait for its result.
A quit or other nonlocal exit cancels the future.  If a worker dies,
report its failure without repeating the computation in the main VM."
  (let ((future (romacs--isolate-future nil 0 job)))
    (unwind-protect
        (progn
          (romacs--isolate-spawn-job nil nil nil future)
          (thaw (isolate-await future)))
      (unless (isolate-future-done-p future)
        (isolate-future-cancel future)))))

(defun romacs-compute-eval (form)
  "Evaluate FORM lexically, allowing a wait for independent computation.
Only a complete loop over private lexical data and sealed arithmetic
may run on a worker.  Other forms run here as with (eval FORM t).
Finish shared updates before calling this function."
  (if (and (isolate-main-p) (not (and (boundp 'executing-kbd-macro) executing-kbd-macro)) (not inhibit-quit)
           (not throw-on-input) (= 0 (recursion-depth)) (= 0 (minibuffer-depth)))
      (romacs--eval-computation form #'romacs--isolate-compute)
    (eval form t)))

(defun isolate-spawn (function &rest args)
  "Run (apply FUNCTION ARGS) in a worker isolate; its future.
FUNCTION is a symbol the worker calls its own definition of, or a lambda
form whose free variables come from :bindings, an alist of (SYMBOL . VALUE).
A closure object is refused.  The keyword tail of ARGS: :name, :bindings,
:require FEATURES, :directory, :isolate ISOLATE (run there), :fresh t (a
new worker).  With no room in the pool the job waits:
its future has no isolate until it is dispatched.

A pooled job's worker sees the session as its last live image held it
\(lisp/vm/live-image.el), not what was set or changed since: live data
goes in as arguments or :bindings, as to an Erlang process.  A job whose
:require names a feature the image lacks runs on a worker of the world,
as without an image."
  (let (keys plain)
    (while args
      (let ((arg (pop args)))
        (if (memq arg '(:name :bindings :require :directory :isolate :fresh))
            (progn (push arg keys) (push (pop args) keys))
          (push arg plain))))
    (unless (or (symbolp function) (and (consp function) (eq (car function) 'lambda)))
      (signal 'error (list "Cannot send closure" function)))
    (romacs--isolate-spawn-job function (nreverse plain) (nreverse keys) nil)))

(defun romacs--isolate-spawn-job (function plain keys prepared)
  "Submit FUNCTION with PLAIN arguments and KEYS, or the prepared future PREPARED."
  (let* ((require (plist-get keys :require))
         (chosen (plist-get keys :isolate))
         (isolate (or chosen (romacs--isolate-acquire require (plist-get keys :fresh)))))
    (if (eq isolate 'queued)
        (romacs--isolate-enqueue function plain (plist-get keys :bindings) require (plist-get keys :directory) prepared)
      (let* ((degraded (romacs--isolate-refuse-degraded (romacs--isolate-degradation isolate chosen)))
             (future (condition-case err
                         (romacs--isolate-submit isolate function plain (plist-get keys :bindings) require
                                                 (plist-get keys :directory) prepared)
                       (error
                        ;; A fresh worker ends even if admission failed.
                        (when (and (plist-get keys :fresh) (not chosen))
                          (aset isolate 6 t)
                          (isolate-retire isolate))
                        (signal (car err) (cdr err))))))
        (aset future 7 degraded)
        future))))

(defun romacs--isolate-degradation (isolate &optional chosen)
  "How a job on ISOLATE would run other than this VM asks, as
`isolate-future-degraded' lists it; CHOSEN when the caller named ISOLATE,
which no zygote would have run the job on instead."
  (let ((worker (if (eq (aref isolate 10) 'job) (aref (aref isolate 11) 1) isolate)))
    (romacs--isolate-degradation-for (aref isolate 10) (aref worker 12) (aref isolate 4) chosen)))

(defun romacs--isolate-degradation-for (role world features chosen)
  "The degradations of a job on a worker of ROLE booted with WORLD (nil:
without one) and prepared with FEATURES, a zygote's key
\(`romacs--isolate-zygote-key'); CHOSEN as for `romacs--isolate-degradation'."
  (let ((zygote (and (not chosen) (memq role '(nil pool fresh)) (romacs--isolate-zygotes-p)
                     (gethash features romacs--isolate-zygotes)))
        (found nil))
    (when (and zygote (eq (aref zygote 3) 'refused))
      (push (cons 'isolate-zygote-refused (list (aref zygote 6))) found))
    (when (and romacs--isolate-world-refusal (eq isolate-boot 'world) (null world))
      (push (cons 'isolate-world-unavailable romacs--isolate-world-refusal) found))
    found))

(defun romacs--isolate-refuse-degraded (degraded)
  "`isolate-degraded' with DEGRADED as data, when there are any and
`isolate-refuse-degraded' is set; else DEGRADED."
  (when (and degraded isolate-refuse-degraded)
    (signal 'isolate-degraded degraded))
  degraded)

;;; isolate.el ends here
