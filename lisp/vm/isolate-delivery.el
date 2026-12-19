;;; isolate-delivery.el --- Worker replies, waits and shutdown  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:

;; Delivery: results, errors and messages arrive at wait points.  The
;; command loop's idle (`romacs--isolate-idle', lisp/vm/keyboard.el and
;; the GUI's timers) and `isolate-await' pump them; a worker's loop
;; (`romacs--isolate-serve') takes its jobs the same way.

;;; Code:

(defun romacs--isolate-pump (timeout &optional park)
  "Wait up to TIMEOUT for traffic and deliver it and any earlier frames.
Return non-nil if anything came now.  With PARK, let a host turn park
during the wait."
  (let ((came (romacs--isolate-wait timeout nil park)))
    ;; The deadlines are checked, and their wake set, whatever a callback
    ;; the dispatch ran signals.
    (unwind-protect (romacs--isolate-dispatch)
      (romacs--isolate-check-deadlines))
    came))

(defun romacs--isolate-idle ()
  "What a wait point does for the isolates: deliver what has arrived, and
dispatch the jobs waiting for room, which no worker may be left to wake."
  (when (or romacs--isolates romacs--isolate-waiting)
    (romacs--isolate-pump 0)))

(defun romacs--isolate-take-settled (isolate state value)
  "Take ISOLATE's pending futures and resolve them as STATE with VALUE,
running no callback: what `romacs--isolate-notify' is to run, a list."
  (let ((pending (aref isolate 5)) (resolved nil))
    (aset isolate 5 nil)
    (dolist (entry pending (nreverse resolved))
      (let ((one (romacs--isolate-mark-resolved (cdr entry) state value)))
        (when one (push one resolved))))))

(defun romacs--isolate-each (function list)
  "Call FUNCTION on each element of LIST, in order, every one whatever an
earlier call signals or throws; that exit goes on once all have run.  It
loops, and nests only past an exit."
  (while list
    (let ((done nil) (element (pop list)))
      (unwind-protect (progn (funcall function element) (setq done t))
        (unless done
          (romacs--isolate-each function (prog1 list (setq list nil))))))))

(defun romacs--isolate-dead (isolate event data)
  "ISOLATE's worker is gone for EVENT with DATA: the children it reported
and had not retired get SIGHUP to their groups (what its own shutdown would
have sent), its futures settle, the event is reported, and it is forgotten
\(`romacs--isolate-transition')."
  (romacs--isolate-step isolate (list 'death event data)))

(defun romacs--isolate-memory-error (budget)
  "A job's reply when its child ended for growing past BUDGET bytes."
  (list 'isolate-memory-exhausted (list budget) nil
        (get 'isolate-memory-exhausted 'error-conditions)))

(defun romacs--isolate-resubmit-or-fail (future)
  "Queue FUTURE's job again elsewhere, or settle it with the error that stops it."
  (condition-case err
      (romacs--isolate-resubmit future)
    (error (romacs--isolate-resolve future 'error (list (car err) (cdr err) nil (get (car err) 'error-conditions))))))

(defun romacs--isolate-accept-hello (isolate text)
  "Handle ISOLATE's hello TEXT: one of another build, or of a worker that
could not adopt its world, is refused without waiting for it
\(`romacs--isolate-transition'); a zygote's records its binary identity."
  (aset isolate 9 t)
  (let ((mismatch (romacs--isolate-hello-check text))
        (refusal (romacs--isolate-hello-refusal text)))
    (cond (mismatch (romacs--isolate-step isolate (list 'hello-refused (list mismatch text))))
          (refusal (romacs--isolate-step isolate (list 'world-refused refusal (aref isolate 12))))
          ((eq (aref isolate 10) 'zygote)
           (let ((zygote (gethash (aref isolate 4) romacs--isolate-zygotes)))
             (when (and zygote (eq (aref zygote 1) isolate))
               (aset zygote 15 (romacs--isolate-hello-build text))
               ;; A live image's zygote that booted from its world: the
               ;; image could not be had.
               (when (and (romacs--isolate-zygote-image zygote)
                          (not (equal (romacs--isolate-hello-boot text) "live")))
                 (romacs--isolate-zygote-refile zygote))))))))

(defun romacs--isolate-hello-boot (text)
  "The boot a worker's hello TEXT names, its third line: `world', `live',
`source' or `bare'."
  (car (cdr (cdr (split-string text "\n")))))

(defun romacs--isolate-zygote-refile (zygote)
  "ZYGOTE, made for the session's live image, booted from the world
instead (its worker could not have the image): that image is used no more
\(`romacs--live-image-refused'), and ZYGOTE is the world's zygote of the
features it was prepared with, none, unless there is one, when it ends.
A job for features the image held is then given a zygote of the
world prepared with them."
  (setq romacs--live-image-refused (romacs--isolate-zygote-image zygote))
  (remhash zygote romacs--isolate-zygote-images)
  (remhash 'live romacs--isolate-zygotes)
  (aset zygote 2 nil)
  (aset (aref zygote 1) 4 nil)
  (if (gethash nil romacs--isolate-zygotes)
      (progn (aset zygote 4 nil) (romacs--isolate-end (aref zygote 1)))
    (puthash nil zygote romacs--isolate-zygotes)))

(defun romacs--isolate-hello-build (text)
  "The build a worker's hello TEXT names, its second line: its binary
identity (`romacs--isolate-hello-check' held it to this process's)."
  (let* ((first (string-search "\n" text))
         (second (and first (string-search "\n" text (1+ first)))))
    (and second (substring text (1+ first) second))))

(defun romacs--isolate-dispatch ()
  "Deliver every frame that has arrived from every worker."
  (dolist (isolate (copy-sequence romacs--isolates))
    (let ((id (romacs--isolate-id isolate)) frame)
      (while (and (memq isolate romacs--isolates) (setq frame (romacs--isolate-take id)))
        (let ((kind (car frame)) (generation (nth 1 frame)) (value (nth 2 frame)))
          ;; A result that could not be read settles its job with the reason.
          (when (and (eq kind 'frame-error) (memq (car value) '(result error)))
            (setq kind 'error value (list (romacs--isolate-frame-error-reply value) nil)))
          (cond
           ((eq kind 'hello)
            (romacs--isolate-accept-hello isolate value))
           ((memq kind '(result error))
            ;; Resolved, and its worker's end begun, by one transition: a
            ;; callback sees a spent worker retired.
            (romacs--isolate-step isolate (list 'answered kind generation value)))
           ((eq kind 'message)
            (run-hook-with-args 'isolate-message-functions isolate value))
           ;; A text frame, or a message that could not be read: the frame.
           ((memq kind '(text frame-error))
            (run-hook-with-args 'isolate-message-functions isolate frame))
           ((eq kind 'memory)
            ;; A job child ending for growing past its budget, the one its
            ;; zygote record holds, its death next: its job's reply,
            ;; `isolate-memory-exhausted', and its end no news. Only a job's
            ;; child sends it.
            (when (eq (aref isolate 10) 'job)
              (romacs--isolate-step isolate (list 'memory (romacs--isolate-memory-error (aref (aref isolate 11) 13))))))
           ((eq kind 'died)
            (romacs--isolate-dead isolate 'isolate-died value)))))))
  (romacs--isolate-drain-waiting))

(defun romacs--isolate-check-deadlines ()
  "Kill a worker whose interrupted job has not stopped in time.  Signal a
retired one that has not ended `isolate-kill-timeout' after its retiring
\(a zygote's from when its last child was reaped; it has none while it
lingers for them): SIGTERM, then SIGKILL as long after; its death arrives
at a later wait point.  Never waits."
  (let ((now (float-time)))
    ;; The wake is set for the next deadline whatever a kill's callback signals.
    (unwind-protect
        (dolist (isolate (copy-sequence romacs--isolates))
          (let ((deadline (aref isolate 7))
                (end (romacs--isolate-end-due-at isolate)))
            (cond ((and deadline (< (cdr deadline) now) (assq (car deadline) (aref isolate 5)))
                   (isolate-kill isolate))
                  ((and end (< end now))
                   (romacs--isolate-step isolate '(deadline))))))
      (let ((next nil))
        (dolist (isolate romacs--isolates)
          (let* ((deadline (aref isolate 7))
                 (at (cond ((and deadline (assq (car deadline) (aref isolate 5))) (cdr deadline))
                           ((romacs--isolate-end-due-at isolate)))))
            (when (and at (or (null next) (< at next))) (setq next at))))
        (setq romacs--isolate-next-deadline next)
        (when next (romacs--isolate-wake-at next))))))

(defun romacs--isolate-end-due-at (isolate)
  "When retired ISOLATE is next to be signalled for not ending, or nil: a
zygote that lingers (`romacs--isolate-lingering-p') has no such time."
  (let ((ending (aref isolate 13)))
    (and ending (eq (aref isolate 3) 'retired) (not (eql (cdr ending) 9))
         (not (and (eq (aref isolate 10) 'zygote) (romacs--isolate-lingering-p isolate)))
         (+ (car ending) isolate-kill-timeout))))

(defun romacs--isolate-future-value (future)
  "FUTURE's value, or its worker's error re-signalled."
  (let ((state (aref future 3)) (value (aref future 4)))
    (cond ((eq state 'done) value)
          ((eq state 'error)
           (let ((condition (nth 0 value)) (data (nth 1 value)) (conditions (nth 3 value)))
             ;; A condition the worker defined: its whole ancestry, so every
             ;; ancestor's handler matches as it would there.
             (unless (get condition 'error-conditions)
               (put condition 'error-conditions (if (consp conditions) conditions (list condition 'error)))
               (put condition 'error-message "Isolate worker error"))
             (let ((isolate-error-backtrace (nth 2 value)))
               (signal condition (if (frozen-p data) (thaw data) data)))))
          ((eq state 'pending) (signal 'isolate-timeout (list future)))
          ((eq state 'cancelled) (signal 'quit nil))
          (t (signal state (if (listp value) value (list value)))))))

(defun isolate-await (future &optional timeout)
  "Wait for FUTURE: its frozen value, or its worker's error re-signalled.
With TIMEOUT seconds, `isolate-timeout' when it has not resolved by then.
The host can run other commands while this turn waits for the worker."
  (let ((end (and timeout (+ (float-time) timeout))))
    (while (and (eq (aref future 3) 'pending)
                (or (null end) (< (float-time) end)))
      ;; At most half a second a wait, and none past the next deadline,
      ;; so the deadlines are checked in time.
      (romacs--isolate-pump (min (if end (max 0 (- end (float-time))) 0.5) 0.5
                                 (if romacs--isolate-next-deadline
                                     (max 0 (- romacs--isolate-next-deadline (float-time)))
                                   0.5)) t)
      (when (fboundp 'romacs--timer-check) (romacs--timer-check))))
  (romacs--isolate-future-value future))

(defun romacs--isolate-interrupt-generation (isolate generation &optional queued)
  "Interrupt ISOLATE's job GENERATION: the frame naming it, then SIGUSR1.
The worker takes the signal only while running that generation; the frame
cancels the job before it runs otherwise. QUEUED sets no kill deadline.
A worker whose hello has not arrived does not catch signals yet and runs
no job: it gets the frame alone."
  (romacs--isolate-post (romacs--isolate-id isolate) 'interrupt generation nil)
  (when (aref isolate 9)
    (romacs--isolate-signal (romacs--isolate-id isolate) 10))
  (unless queued
    (aset isolate 7 (cons generation (+ (float-time) isolate-interrupt-timeout)))
    (romacs--isolate-wake-at (cdr (aref isolate 7)))))

(defun isolate-future-cancel (future)
  "Cancel FUTURE: interrupt its worker if it is running this job, else drop it.
What has arrived is taken first, so a job that finished is left alone and
the job running after it is not hit in its place."
  ;; Even a hook escaping from the pump must not strand the job.
  (unwind-protect (romacs--isolate-pump 0)
    (let ((isolate (aref future 1)))
      (when (and (eq (aref future 3) 'pending) (null isolate))
        ;; Waiting for room: it never ran.
        (setq romacs--isolate-waiting (delq future romacs--isolate-waiting))
        (romacs--isolate-resolve future 'cancelled nil))
      (when (eq (aref future 3) 'pending)
        (let ((pending (aref isolate 5)))
          (if (and pending (eq (cdr (car pending)) future))
              (romacs--isolate-interrupt-generation isolate (aref future 2))
            ;; Queued: the worker skips it when its turn comes, or quits it if
            ;; it has just started.
            (aset isolate 5 (delq (rassq future pending) pending))
            (condition-case nil
                (romacs--isolate-interrupt-generation isolate (aref future 2) t)
              (error nil))
            (romacs--isolate-resolve future 'cancelled nil)))))))

;;;; Messages

(defun isolate-send (isolate message)
  "Send MESSAGE, frozen, to ISOLATE (`parent' in a worker)."
  (romacs--isolate-post (if (eq isolate 'parent) 0 (romacs--isolate-id isolate)) 'message 0 message)
  message)

(defun isolate-send-text (isolate text)
  "Send TEXT as an inline UTF-8 frame to ISOLATE (`parent' in a worker).
Return TEXT after sending it.  Its bytes must be valid UTF-8 and fit in
4096 bytes.  It arrives as (text 0 STRING), with a fresh string."
  (romacs--isolate-post (if (eq isolate 'parent) 0 (romacs--isolate-id isolate)) 'text 0 text)
  text)

(defun isolate-receive (&optional timeout)
  "In a worker: the next message from the parent, waiting up to TIMEOUT.
Return the frozen value from `isolate-send', (text GENERATION STRING)
for a text frame, or (frame-error GENERATION (message REASON)) for a
message that could not be read.  Return nil if no message arrives.
A TIMEOUT of 0 polls: it takes what has arrived without waiting, so a
running job can look for new requests between its own steps."
  (let ((end (and timeout (+ (float-time) timeout))))
    (unless romacs--isolate-inbox
      (romacs--isolate-note-control-frames))
    (while (and (null romacs--isolate-inbox)
                (or (null end) (< (float-time) end)))
      (romacs--isolate-wait (if end (max 0 (- end (float-time))) nil))
      (romacs--isolate-serve-frames))
    (pop romacs--isolate-inbox)))

;;;; Interrupting and killing

(defun isolate-interrupt (isolate)
  "Make ISOLATE's running job quit at its next safepoint, as C-g would.
The interrupt names the job's generation, so a job queued behind it is
cancelled before it runs and a job that has finished is left alone."
  (when (isolate-live-p isolate)
    ;; What has finished is not running: take what arrived first.
    (romacs--isolate-pump 0)
    (let ((running (car (aref isolate 5))))
      (when running
        (romacs--isolate-interrupt-generation isolate (car running))
        t))))

(defun isolate-kill (isolate)
  "End ISOLATE now: SIGTERM, then SIGKILL after `isolate-kill-timeout'.
The children its worker reported and had not reaped get SIGHUP to their
groups.  Pending futures resolve with `isolate-killed'.  The outcomes of
the children's signals, an alist of (PID . OUTCOME).  A job child its
zygote has not reported is killed without waiting, its calls settled at
once, and its death delivered at a later wait point: nil
\(`romacs--isolate-transition')."
  (let ((value (romacs--isolate-step isolate '(kill))))
    (and (listp value) value)))

(defun isolate-retire (isolate)
  "End idle ISOLATE without waiting for it: it takes no more jobs, gets
`bye' and ends its loop as a worker does on its spawner's bye; its end is
then forgotten at a wait point, not reported as a death.  A zygote ends
once its children have: those running a job finish it, the idle ones (its
spare) are retired with it.  One that has not ended in
`isolate-kill-timeout' is signalled (`romacs--isolate-check-deadlines').
Nil, doing nothing, unless ISOLATE is live and runs nothing."
  (romacs--isolate-step isolate '(retire)))

(defvar romacs--isolate-wake nil
  "(TIME . TIMER) of the timer that next pumps for a deadline, or nil.")

(defun romacs--isolate-wake-at (time)
  "Have a timer pump at TIME, unless one does sooner: a deadline must not
wait for traffic or input.  A VM without timers is pumped by its waits
\(`isolate-await', which waits no later than `romacs--isolate-next-deadline')."
  (when (or (null romacs--isolate-next-deadline) (< time romacs--isolate-next-deadline))
    (setq romacs--isolate-next-deadline time))
  (when (and (fboundp 'run-at-time)
             (or (null romacs--isolate-wake) (< time (car romacs--isolate-wake))
                 ;; One whose timer is gone without firing (cancelled).
                 (not (memq (cdr romacs--isolate-wake) timer-list))))
    (when romacs--isolate-wake (cancel-timer (cdr romacs--isolate-wake)))
    (setq romacs--isolate-wake
          (cons time (run-at-time (max 0 (- time (float-time))) nil #'romacs--isolate-wake-pump)))))

(defun romacs--isolate-wake-pump ()
  "A deadline's timer: pump, which checks the deadlines and sets the next."
  (setq romacs--isolate-wake nil)
  (romacs--isolate-pump 0))

(defun isolate-kill-all ()
  "Kill every isolate, as a session's end does.  Every one is signalled,
and every call settled, before any callback or `isolate-error-functions'
runs.  Zygotes, job children their zygotes have not reported and every
retired isolate get SIGKILL at once, their subprocess groups SIGHUP, and
are not waited for: their deaths arrive at a later wait point, if one
comes.  Any other live worker is killed and waited for, job children
before their zygotes."
  (let ((waiting romacs--isolate-waiting) (resolved nil))
    (setq romacs--isolate-waiting nil)
    (dolist (future waiting)
      (let ((one (romacs--isolate-mark-resolved future 'isolate-killed (list nil nil))))
        (when one (push one resolved))))
    (romacs--isolate-run (mapcar (lambda (isolate) (list isolate 'shutdown)) (romacs--isolate-shutdown-order))
                         (nreverse resolved))
    nil))

(defun romacs--isolate-shutdown-order ()
  "The live isolates in the order a shutdown ends them: job children first,
before their zygotes, then the rest: no job is left for a zygote's death to
settle or send elsewhere."
  (let ((rank (lambda (isolate) (if (eq (aref isolate 10) 'job) 0 1))))
    (sort (copy-sequence romacs--isolates)
          (lambda (a b) (< (funcall rank a) (funcall rank b))))))

(provide 'isolate)
;;; isolate-delivery.el ends here
