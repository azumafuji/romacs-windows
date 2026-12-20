;;; subprocess.el --- Process waits and callbacks  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:

;; After process-creation.el, the Lisp side of process.c, callproc.c and
;; keyboard.c runs filters, sentinels, timers, hooks and synchronous
;; programs.  Process objects, descriptors, polling and status conversion
;; are native.  Values kept across callbacks live in traced Lisp frames.
;;
;; Process waits never read the keyboard (VM2-PROC1).  Undecided output
;; decoding detects only ASCII and UTF-8 (VM2-PROC2).

;;; Code:

;;;; Process state changes that run Lisp

(defun set-process-buffer (process buffer)
  "Set buffer associated with PROCESS to BUFFER (a buffer, or nil).
GNU process.c Fset_process_buffer."
  (or (processp process) (signal 'wrong-type-argument (list 'processp process)))
  (if buffer (or (bufferp buffer) (signal 'wrong-type-argument (list 'bufferp buffer))))
  (if (not (eq (process-buffer process) buffer))
      (progn
        (romacs--proc-set process 'buffer buffer)
        (romacs--update-process-mark process)))
  (if (memq (process-type process) '(network serial pipe))
      (romacs--proc-set process 'childp
                        (plist-put (romacs--proc-get process 'childp) :buffer buffer)))
  (romacs--setup-process-coding-systems process)
  buffer)

(defun set-process-coding-system (process &optional decoding encoding)
  "Set coding systems of PROCESS to DECODING and ENCODING.
GNU process.c Fset_process_coding_system."
  (or (processp process) (signal 'wrong-type-argument (list 'processp process)))
  (if (not (romacs--proc-get process 'infd))
      (error "Input file descriptor of %s closed" (process-name process)))
  (if (not (romacs--proc-get process 'outfd))
      (error "Output file descriptor of %s closed" (process-name process)))
  (check-coding-system decoding)
  (check-coding-system encoding)
  (romacs--proc-set process 'encode encoding)
  (romacs--proc-set process 'decode decoding)
  (romacs--setup-process-coding-systems process)
  nil)

(defun delete-process (&optional process)
  "Delete PROCESS: kill it and forget about it immediately.
GNU process.c Fdelete_process."
  (interactive (list 'message))
  (let ((mess nil))
    (if (eq process 'message) (setq mess t process nil))
    (setq process (romacs--get-process process))
    (if (memq (process-type process) '(network serial pipe))
        (progn
          (romacs--proc-kill-for-delete process)
          (romacs--proc-set process 'status '(exit 0))
          (romacs--proc-tick process)
          (romacs--status-notify process nil))
      (if (romacs--proc-kill-for-delete process)
          (romacs--status-notify process nil)))
    (romacs--proc-remove process)
    (if mess (message "Deleted process"))
    nil))

(defun romacs--kill-buffer-processes (buffer)
  "process.c kill_buffer_processes: BUFFER's processes, as it is killed."
  (dolist (proc (process-list))
    (if (or (null buffer) (eq (process-buffer proc) buffer))
        (if (memq (process-type proc) '(network serial pipe))
            (delete-process proc)
          (if (romacs--proc-get proc 'infd)
              (romacs--proc-signal proc 1 nil))))))

;;;; Signals

(defun romacs--send-signal (process signo current-group)
  "process_send_signal, then status_notify when SIGCONT revived PROCESS."
  (if (romacs--proc-signal (romacs--get-process process) signo current-group)
      (romacs--status-notify nil nil)))

(defun internal-default-interrupt-process (&optional process current-group)
  "Default function to interrupt process PROCESS."
  (romacs--send-signal process 2 current-group)
  process)

(defun interrupt-process (&optional process current-group)
  "Interrupt process PROCESS.  GNU process.c Finterrupt_process."
  (run-hook-with-args-until-success 'interrupt-process-functions process current-group))

(defun kill-process (&optional process current-group)
  "Kill process PROCESS.  GNU process.c Fkill_process."
  (interactive (list (read-process-name "Kill process")))
  (romacs--send-signal process 9 current-group)
  process)

(defun quit-process (&optional process current-group)
  "Send QUIT signal to process PROCESS.  GNU process.c Fquit_process."
  (romacs--send-signal process 3 current-group)
  process)

(defun stop-process (&optional process current-group)
  "Stop process PROCESS.  GNU process.c Fstop_process."
  (if (and (processp process) (memq (process-type process) '(network serial pipe)))
      (progn
        (if (and (null (process-command process)) (romacs--proc-get process 'infd))
            (romacs--proc-set process 'reading nil))
        (romacs--proc-set process 'command t))
    (romacs--send-signal process 20 current-group))
  process)

(defun continue-process (&optional process current-group)
  "Continue process PROCESS.  GNU process.c Fcontinue_process."
  (if (and (processp process) (memq (process-type process) '(network serial pipe)))
      (progn
        (if (and (eq (process-command process) t)
                 (romacs--proc-get process 'infd)
                 (or (not (eq (process-filter process) t))
                     (eq (romacs--proc-get process 'status) 'listen)))
            (romacs--proc-set process 'reading t))
        (romacs--proc-set process 'command nil))
    (romacs--send-signal process 18 current-group))
  process)

(defun signal-process (process sigcode &optional remote)
  "Send PROCESS the signal with code SIGCODE.  GNU process.c Fsignal_process."
  (run-hook-with-args-until-success 'signal-process-functions process sigcode remote))

;;;; Sending

(defun romacs--connecting-p (proc)
  "connecting_status: PROC's :nowait connection has not completed."
  (eq (car-safe (romacs--proc-get proc 'status)) 'connect))

(defun romacs--wait-while-connecting (proc)
  "wait_while_connecting."
  (while (romacs--connecting-p proc)
    (romacs--wait-reading-process-output 0.02 nil 0)))

(defun romacs--connect-finished (proc errno remote local)
  "The wait's handling of PROC's completed :nowait connection: run and
\"open\" with the REMOTE and LOCAL addresses it connected, or failed
with ERRNO.  A connection with a TLS handshake to go is \"open\" once
that is done (`romacs--tls-finished')."
  (if (/= errno 0)
      (progn
        (romacs--proc-tick proc)
        (romacs--proc-set proc 'status (list 'failed errno))
        (romacs--proc-deactivate proc))
    (if remote
        (romacs--proc-set proc 'childp
                          (plist-put (plist-put (romacs--proc-get proc 'childp) :remote remote)
                                     :local local)))
    (unless (plist-get (romacs--proc-get proc 'childp) :tls-parameters)
      (romacs--proc-set proc 'status 'run)
      (romacs--exec-sentinel proc "open\n"))
    (if (and (romacs--proc-get proc 'infd)
             (not (eq (process-filter proc) t))
             (not (eq (process-command proc) t)))
        (romacs--proc-set proc 'reading t))))

(defun romacs--boot-tls-parameters (proc)
  "connect_network_socket's boot of PROC's :tls-parameters (TYPE . PLIST):
a blocking client's handshake is done here and its connection finished
\(`romacs--finish-tls-connection'); a :nowait one's goes on in the wait."
  (let* ((params (plist-get (romacs--proc-get proc 'childp) :tls-parameters))
         (boot (gnutls-boot proc (car params) (cdr params)))
         (stage (gnutls-get-initstage proc)))
    (cond
     ((= stage 9) (romacs--finish-tls-connection proc))
     ((/= stage 8)
      (romacs--proc-deactivate proc)
      (unless (eq (car-safe (romacs--proc-get proc 'status)) 'failed)
        (romacs--proc-set proc 'status
                          (list 'failed (if boot (gnutls-error-string boot) "TLS negotiation failed"))))))))

(defun romacs--tls-finished (proc result)
  "The wait's handling of PROC's TLS handshake that ended with RESULT:
gnutls_verify_boot, then the connection finished, or failed."
  (cond
   ((not (eq result t)) (romacs--tls-failed proc "TLS negotiation failed"))
   ((eq (romacs--gnutls-verify proc) t) (romacs--finish-tls-connection proc))
   ;; gnutls_verify_boot's boot_error left the reason in the status.
   (t (romacs--tls-failed proc nil))))

(defun romacs--tls-failed (proc reason)
  "PROC's TLS connection failed for REASON (nil: as its status says):
closed, and its sentinel told."
  (romacs--proc-tick proc)
  (if reason (romacs--proc-set proc 'status (list 'failed reason)))
  (romacs--proc-deactivate proc))

(defun romacs--finish-tls-connection (proc)
  "finish_after_tls_connection: the Network Security Manager's verdict on
PROC, then run and \"open\" (its handshake waited for the connection)."
  (let* ((contact (romacs--proc-get proc 'childp))
         (ok (if (fboundp 'nsm-verify-connection)
                 (nsm-verify-connection proc (plist-get contact :host) (plist-get contact :service))
               t)))
    (cond
     ((null ok) (romacs--tls-failed proc "The Network Security Manager stopped the connections"))
     ((not (romacs--proc-get proc 'infd))
      (romacs--proc-tick proc)
      (romacs--proc-set proc 'status 'failed)
      (romacs--proc-deactivate proc))
     (t
      (romacs--proc-set proc 'status 'run)
      (romacs--exec-sentinel proc "open\n")))))

(defun romacs--send-process (proc string)
  "send_process: encode STRING as PROC's encoding requires, and write it.
While the channel is full, wait at most 20 ms, until PROC can take
more, reading output and running filters and timers as GNU's wait
does, returning right after the last write, so a peer's answer reaches
no filter before the send returns.  As GNU's write_queue, what the
channel holds is written only by a send (`romacs--proc-send'): a send
that quits leaves the rest for the next send to PROC, and the send's own
wait, given PROC as SEND-PROC, ends once PROC can take more."
  (if (eq (process-type proc) 'network) (romacs--wait-while-connecting proc))
  (let ((bytes string))
    (if (multibyte-string-p string)
        (let ((coding (romacs--complement-process-encoding-system (romacs--proc-get proc 'encode))))
          (romacs--proc-set proc 'encode coding)
          (setq bytes (encode-coding-string string coding t))))
    (if (not (romacs--proc-send proc bytes))
        (while (not (romacs--proc-send proc nil))
          (romacs--wait-reading-process-output 0.02 nil 0 nil proc)))))

(defun process-send-string (process string)
  "Send PROCESS the contents of STRING as input.
GNU process.c Fprocess_send_string.
As GNU's, it waits while PROCESS's channel is full (a command's turn parks
there); `romacs-process-send-nowait' never waits."
  (or (stringp string) (signal 'wrong-type-argument (list 'stringp string)))
  (romacs--send-process (romacs--get-process process) string)
  nil)

(defun romacs-process-send-nowait (process &optional string)
  "Send PROCESS STRING, or with STRING nil what it holds unsent, never
waiting: t when all of it is written, TLS records included, else nil,
the rest held by its channel, behind what it already held, and written
as its peer reads, whenever Romacs waits (`romacs--proc-send').  A
caller that must not wait on its peer (many clients) sends through this
and bounds what a slow peer leaves unread with `romacs-process-unsent-bytes'
\(romacs#324).  A network PROCESS still connecting is waited for, as for
any send: call it on an accepted or connected one."
  (let ((proc (romacs--get-process process)))
    (if (eq (process-type proc) 'network) (romacs--wait-while-connecting proc))
    (romacs--proc-send proc (if (and string (multibyte-string-p string))
                                (let ((coding (romacs--complement-process-encoding-system (romacs--proc-get proc 'encode))))
                                  (romacs--proc-set proc 'encode coding)
                                  (encode-coding-string string coding t))
                              string)
                      t)))

(defun process-send-region (process start end)
  "Send current contents of region as input to PROCESS.
GNU process.c Fprocess_send_region."
  (let ((proc (romacs--get-process process)))
    (if (eq (process-type proc) 'network) (romacs--wait-while-connecting proc))
    (romacs--send-process proc (buffer-substring-no-properties start end)))
  nil)

(defun process-send-eof (&optional process)
  "Make PROCESS see end-of-file in its input.  GNU process.c Fprocess_send_eof."
  (let ((proc (romacs--get-process process)))
    (if (eq (process-type proc) 'network) (romacs--wait-while-connecting proc))
    (if (not (eq (romacs--proc-get proc 'status) 'run))
        (error "Process %s not running: %s" (process-name proc)
               (romacs--proc-status-message proc)))
    (romacs--proc-send-eof proc)
    process))

;;;; Framing

(defun set-process-framing (process kind &optional limit)
  "Split PROCESS's output into frames of KIND before its filter sees it.
KIND is `lines' (each frame a line, its newline left out),
`content-length' (LSP's base protocol: headers, a blank line, then the
body their Content-Length counts, in bytes), or nil to stop framing.
LIMIT, a byte count or nil for none, bounds a frame: one longer is never
held, and its place in the list is the symbol `over'.  A Content-Length
header block that never ends is `malformed', and nothing after it is
framed.

The filter of a framed PROCESS is called once a read, with PROCESS and
the list of frames the read completed, oldest first: each a string,
decoded by PROCESS's coding system, the bytes as they came when that is
`no-conversion' or `binary'.  A read that completes no frame calls
nothing.  At end of file a last line with no newline is a frame; an
unfinished body is dropped.  A process reading a pty cannot be framed:
make it with `:connection-type' `pipe'.  An accepted connection takes
its server's framing.  Set it before PROCESS's output is first read: right after
making PROCESS, before any wait.  Setting the same KIND again changes
only LIMIT; another KIND, or nil, gives the frame not yet complete back
as the next output, but a frame being skipped as over its limit."
  (romacs--proc-set-framing (romacs--get-process process) kind limit))

(defun romacs--frame-as (server proc)
  "Frame PROC, a connection SERVER accepted, as SERVER is framed; PROC."
  (let ((framing (process-framing server)))
    (if framing (set-process-framing proc (car framing) (cdr framing))))
  proc)

(defun process-framing (process)
  "PROCESS's framing (`set-process-framing'): (KIND . LIMIT), or nil."
  (romacs--proc-framing (romacs--get-process process)))

(defun romacs-process-unsent-bytes (process)
  "The bytes PROCESS's own queue holds unsent, written as its peer reads,
whenever Romacs waits; a TLS session's records are not counted: they are
out once `romacs-process-send-nowait' with no STRING answers t."
  (romacs--proc-unsent (romacs--get-process process)))

;;;; Default filter and sentinel

;; `internal-default-process-filter' is native (prims/process_filter.rs).

(defun internal-default-process-sentinel (proc msg)
  "Function used as default sentinel for processes.  GNU process.c
Finternal_default_process_sentinel."
  (or (processp proc) (signal 'wrong-type-argument (list 'processp proc)))
  (let ((buffer (process-buffer proc))
        (symbol (romacs--proc-get proc 'status)))
    (if (consp symbol) (setq symbol (car symbol)))
    (if (and (not (eq symbol 'run)) buffer (buffer-live-p buffer))
        (save-current-buffer
          (set-buffer buffer)
          (let ((mark (process-mark proc))
                (opoint (point))
                before tem)
            (if (not enable-multibyte-characters)
                (setq msg (encode-coding-string msg locale-coding-system t)))
            (if (marker-buffer mark) (goto-char mark) (goto-char (point-max)))
            (setq before (point))
            (setq tem buffer-read-only)
            (setq buffer-read-only nil)
            (insert "\nProcess ")
            (insert (process-name proc))
            (insert " ")
            (insert msg)
            (setq buffer-read-only tem)
            (set-marker mark (point) buffer)
            (if (>= opoint before)
                (goto-char (+ opoint (- (point) before)))
              (goto-char opoint))))))
  nil)

;;;; Reading output, filters and sentinels

(defun romacs--process-error (err context)
  "read_process_output_error_handler: cmd_error_internal on ERR with
CONTEXT through `command-error-function', then the pause."
  (let ((inhibit-quit t))
    (if command-error-function
        (funcall command-error-function err context nil)))
  (if (> process-error-pause-time 0) (sleep-for process-error-pause-time)))

(defun romacs--process-call (function args context)
  "internal_condition_case_1 around FUNCTION: an error is reported, unless
`debug-on-error' lets it through."
  (if debug-on-error
      (apply function args)
    (condition-case err
        (apply function args)
      (error (romacs--process-error (if (consp err) err (cons 'error err)) context)))))

;; read_process_output is `romacs--read-process-output' (prims/process_read.rs):
;; output its default filter takes with no Lisp run goes in there, the rest
;; comes here.
(defun romacs--handle-process-output (proc nread text from-wait)
  "read_process_output after its read of NREAD bytes, TEXT: give the text
to PROC's filter; NREAD.  FROM-WAIT applies the wait loop's end-of-file and
error handling."
  ;; A framed process's TEXT is the list of frames the read completed.
  (if (and (>= nread 0) (or (stringp text) (consp text)))
      (let ((odeactivate deactivate-mark))
        (save-current-buffer
          (romacs--dispose-process-output proc text))
        (setq deactivate-mark odeactivate)))
  (if from-wait
      (romacs--proc-read-done proc nread (if (< nread 0) text 0)))
  nread)

(defvar romacs--process-turn nil
  "Non-nil in a background process turn, which claims free buffers
its callbacks edit.  Callbacks in a command's wait add no claims.")

(defvar romacs--filtering nil
  "Process whose filter or sentinel is running, or nil outside a callback.
Background reads leave this process alone while the callback waits.")

(defvar romacs--process-dispatches nil
  "How many filter and sentinel calls the waits may still make, or nil
for no bound.  A worker's loop binds it (`romacs--isolate-run-between'),
so a burst of output leaves its calls their turn; a call binds it nil
again, so a wait inside a filter or a sentinel is bounded by nothing.
Not in GNU.")

(defun romacs--process-spent-p ()
  "Whether no filter or sentinel call is left (`romacs--process-dispatches')."
  (and romacs--process-dispatches (<= romacs--process-dispatches 0)))

(defun romacs--process-dispatch (function args context)
  "Call FUNCTION on ARGS as a filter or sentinel (`romacs--process-call'),
one of `romacs--process-dispatches', with no bound inside it."
  (when romacs--process-dispatches
    (setq romacs--process-dispatches (1- romacs--process-dispatches)))
  (let ((romacs--process-dispatches nil))
    (romacs--process-call function args context)))

(defun romacs--dispose-process-output (proc text)
  "read_and_dispose_of_process_output: call PROC's filter on TEXT with the
caller's match data preserved, as one of `romacs--process-dispatches'.
TEXT is a string, or a framed process's list of frames
(`set-process-framing').  An error is reported as `romacs--process-call'
reports it."
  (if (if (stringp text) (> (string-bytes text) 0) text)
      (progn
        (when romacs--process-dispatches
          (setq romacs--process-dispatches (1- romacs--process-dispatches)))
        ;; Not `save-match-data': subr.el defines it after this file.
        (let ((match-data (match-data)))
          (unwind-protect
              (let ((inhibit-quit t)
                    (last-nonmenu-event t)
                    (romacs--process-dispatches nil)
                    (romacs--filtering proc))
                (if debug-on-error
                    (funcall (process-filter proc) proc text)
                  (condition-case err
                      (funcall (process-filter proc) proc text)
                    (error (romacs--process-error (if (consp err) err (cons 'error err))
                                                  "error in process filter: ")))))
            (set-match-data match-data t))))))

(defun romacs--exec-sentinel (proc reason)
  "exec_sentinel: call PROC's sentinel with REASON."
  (let ((odeactivate deactivate-mark)
        (match-data (match-data)))
    (save-current-buffer
      (let ((inhibit-quit t)
            (last-nonmenu-event t)
            (romacs--filtering proc))
        (unwind-protect
            (romacs--process-dispatch (process-sentinel proc) (list proc reason)
                                      "error in process sentinel: ")
          (set-match-data match-data t))))
    (setq deactivate-mark odeactivate)))

(defun romacs--status-notify (deleting wait-proc)
  "status_notify: run the sentinel of each process whose status changed,
first reading what remains of its output.  GNU's got_some_output.  With
no call left (`romacs--process-dispatches') it stops at the process it is
on, which stays changed: a later one reads the rest of its output, then
runs its sentinel.  A callback that leaves the pass leaves what
`romacs--process-status-row' says: in a worker's bounded pass, every
status not yet notified stays pending; in the master, GNU's loss."
  (let ((got -1) (held nil) (stage 'between) (current nil) (procs (process-list)))
    (romacs--proc-ticks-acknowledge)
    (unwind-protect
        (progn
          (while procs
            (let ((proc (pop procs)))
              (when (and (not held) (romacs--proc-changed proc (unless (eq proc deleting) (or wait-proc t))))
                (setq current proc stage 'draining)
                (setq got (max got (romacs--status-drain proc deleting wait-proc)))
                (if (romacs--process-spent-p)
                    (progn (romacs--process-status-apply (romacs--process-status-row stage 'spent t nil t) proc)
                           (setq held t))
                  (setq stage 'sentinel)
                  (romacs--exec-sentinel proc (romacs--proc-status-finish proc)))
                (setq stage 'between current nil))))
          (setq stage nil))
      (when stage
        (romacs--process-status-apply
         (romacs--process-status-row stage 'exit (and romacs--process-dispatches t) (and procs t)
                                     (and current (memq current (process-list)) t))
         current)))
    got))

(defun romacs--status-drain (proc deleting wait-proc)
  "Read what remains of PROC's output for `romacs--status-notify', while
filter calls are left: the most read at once, as got_some_output counts
it for WAIT-PROC (any process when nil), or -1.  DELETING is not read."
  (let ((more t) (got -1))
    (while (and more
                (not (romacs--process-spent-p))
                (not (eq (process-filter proc) t))
                (not (romacs--connecting-p proc))
                (not (eq (romacs--proc-get proc 'status) 'listen))
                (not (eq (process-command proc) t))
                (romacs--proc-get proc 'infd)
                (not (eq proc deleting)))
      (let ((nread (romacs--read-process-output proc)))
        (if (and (or (null wait-proc) (eq wait-proc proc)) (< got nread))
            (setq got nread))
        (if (<= nread 0) (setq more nil))))
    got))

(defun romacs--process-status-apply (effects proc)
  "Carry out EFFECTS of `romacs--process-status-row' on PROC: `re-tick'
keeps its status changed, `raise' the global tick so a later pass visits
the processes this one did not."
  (dolist (effect effects)
    (cond ((eq (car effect) 're-tick) (romacs--proc-tick proc))
          ((eq (car effect) 'raise) (romacs--proc-tick nil)))))

;;;; Timers

;; keyboard.c's timer pass, idleness and the next deadline are Rust
;; (crates/romacs-vm/src/prims/timer.rs): `romacs--timer-check',
;; `romacs--timer-check-idle', `romacs--timer-delay',
;; `romacs--timer-start-idle' and `romacs--timer-stop-idle'.  Lisp runs a
;; ripe timer.

(defvar romacs--timers-run 0 "keyboard.c timers_run: how many timers have run.")

(defvar romacs-timer-pass-budget 0.008
  "Seconds of timers one pass runs before it lets pending input go first.
GNU's timer_check runs every ripe timer at once; a burst of them (a
network stream queues one per stanza) then holds the key behind it.  Past
this budget, with input pending, the ripe timers left run on the next pass,
in order, after the key.  Nil runs them all, as GNU does.")

(defun romacs--timer-run (timer)
  "Run the ripe TIMER for `romacs--timer-check', as keyboard.c
timer_check_2 does: triggered first, in case its Lisp fails to reschedule
it, with quits held and `deactivate-mark' kept."
  (let ((old-deactivate-mark deactivate-mark))
    (romacs--timer-aset timer 0 t)
    (let ((inhibit-quit t))
      (funcall 'timer-event-handler timer))
    (setq deactivate-mark old-deactivate-mark)
    (setq romacs--timers-run (1+ romacs--timers-run))))

;;;; Waiting

;; `romacs--drain-process', `romacs--wait-reading-process-output' and
;; `accept-process-output' are native (prims/process_wait.rs).

(defun romacs--process-idle ()
  "Handle one round of ready output, connections and status changes.
Return non-nil on activity.  Poll once so continuous output leaves
time for keys, timers and redisplay between rounds."
  (when (process-list)
    (let ((activity (romacs--proc-activity)))
      (romacs--wait-reading-process-output 'idle nil -1)
      (/= activity (romacs--proc-activity)))))

;;;; Synchronous processes

(defun call-process (program &optional infile destination display &rest args)
  "Call PROGRAM synchronously in separate process.
GNU callproc.c Fcall_process."
  (let ((infile (if infile
                    (let ((name (expand-file-name infile (romacs--current-directory))))
                      (or (stringp name) (signal 'wrong-type-argument (list 'stringp name)))
                      name)
                  (if (eq system-type 'windows-nt) "//./NUL" "/dev/null")))) ; callproc.c's NULL_DEVICE
    (setq infile (romacs--remove-slash-colon infile))
    (if (not (file-readable-p infile))
        ;; emacs_open failing: report_file_error ("Opening process input file").
        (signal (if (file-exists-p infile) 'permission-denied 'file-missing)
                (list "Opening process input file"
                      (if (file-exists-p infile) "Permission denied" "No such file or directory")
                      infile)))
    (romacs--call-process program (romacs--encode-file infile) destination display args
                          (cons program (cons infile (cons destination (cons display args)))))))

(defun romacs--call-process-argument-coding (args all-args)
  "Return (ENCODING . SYSTEMS) for ARGS, keeping the lookup for output.
SYSTEMS is t until `find-operation-coding-system' sees ALL-ARGS."
  (let ((systems t) must-encode coding)
    (when args
      (dolist (arg args) (or (stringp arg) (signal 'wrong-type-argument (list 'stringp arg))))
      (dolist (arg args) (when (multibyte-string-p arg) (setq must-encode t)))
      (setq coding (cond (coding-system-for-write)
                         ((not must-encode) 'raw-text)
                         (t (setq systems (apply #'find-operation-coding-system 'call-process all-args))
                            (cdr-safe systems))))
      (setq coding (romacs--complement-process-encoding-system coding))
      (check-coding-system coding)
      (unless (plist-get (coding-system-plist coding) :ascii-compatible-p)
        (setq coding (coding-system-change-text-conversion coding 'raw-text))))
    (cons coding systems)))

(defun romacs--call-process-destination (destination)
  "Resolve DESTINATION to (BUFFER ERROR-FILE OUTPUT-FILE).
A nil ERROR-FILE discards standard error, t sends it with standard output."
  (let ((buffer destination) (error-file t) output-file)
    (when (and (consp buffer) (not (eq (car buffer) :file)))
      (when (consp (cdr buffer))
        (let ((file (car (cdr buffer))))
          (setq error-file (if (or (null file) (eq file t)) file
                             (expand-file-name file default-directory)))))
      (setq buffer (car buffer)))
    (cond ((and (consp buffer) (eq (car buffer) :file))
           (let ((file (cdr buffer)))
             (when (consp file) (setq file (car file)))
             (or (stringp file) (signal 'wrong-type-argument (list 'stringp file)))
             (setq output-file (expand-file-name file default-directory)
                   buffer nil)))
          ((not (or (null buffer) (eq buffer t) (integerp buffer)))
           (setq buffer (or (get-buffer-create buffer)
                            (signal 'wrong-type-argument (list 'bufferp buffer))))))
    (list buffer error-file output-file)))

(defun romacs--call-process-file (file)
  "Encode a redirection FILE, leaving the flags nil and t alone."
  (if (stringp file) (romacs--encode-file (romacs--remove-slash-colon file)) file))

(defun romacs--call-process-argv (program args coding)
  (let* ((path (romacs--find-program program))
         (argv (list (romacs--encode-file (romacs--remove-slash-colon path)))))
    (dolist (arg args)
      (push (if (and coding (multibyte-string-p arg)) (encode-coding-string arg coding t) arg)
            argv))
    (nreverse argv)))

(defun romacs--call-process-status (result token)
  "Report RESULT after inserting any output, including that read before C-g.
Raise a quit with this wait's TOKEN (VM2-CALLPROC-QUIT-OUTPUT)."
  (when (eq (car-safe (car-safe result)) 'quit) (romacs--call-process-quit token))
  (let ((status (romacs--wait-status (car result))))
    (if (eq (car status) 'signal) (romacs--signal-description (cdr status)) (cdr status))))

(defun romacs--call-process (program infile destination display args all-args)
  "callproc.c call_process: PROGRAM with ARGS reading INFILE.  ALL-ARGS is
what `find-operation-coding-system' sees after the operation."
  (or (stringp program) (signal 'wrong-type-argument (list 'stringp program)))
  (let* ((coding (romacs--call-process-argument-coding args all-args))
         (dest (romacs--call-process-destination destination))
         (buffer (nth 0 dest))
         (current-dir (romacs--current-directory))
         (error-file (romacs--call-process-file (nth 1 dest)))
         (output-file (romacs--call-process-file (nth 2 dest)))
         (argv (romacs--call-process-argv program args (car coding)))
         (discard (or (integerp buffer) (and (null buffer) (null output-file))))
         (output (cond (discard nil) ((stringp output-file) output-file) (t 'pipe)))
         (stderr (cond ((stringp error-file) error-file)
                       ((and (null error-file) (not discard)) nil)
                       (t t)))
         ;; The wait can publish this token even if advice throws out of its return.
         (token (cons nil nil)))
    (unwind-protect
        (let ((result (romacs--call-process-run argv (romacs--environment-block current-dir)
                                                (romacs--encode-file current-dir) infile
                                                output stderr (not (integerp buffer)) token
                                                (and (fboundp 'w32-system-shell-p) (w32-system-shell-p program)))))
          (unless (integerp buffer)
            (save-current-buffer
              (when (bufferp buffer) (set-buffer buffer))
              (when (eq output 'pipe)
                (let ((val (romacs--call-process-read-coding (cdr coding) all-args)))
                  (romacs--call-process-insert (cdr result) val)
                  (when inherit-process-coding-system
                    (funcall 'after-insert-file-set-buffer-file-coding-system
                             (string-bytes (cdr result)))))))
            (romacs--call-process-status result token)))
      (romacs--call-process-retire token))))

(defun romacs--call-process-read-coding (coding-systems all-args)
  "Choose the coding system for call-process output in the current buffer.
CODING-SYSTEMS is the lookup for ALL-ARGS, or t if still needed."
  (let ((coding
         (or coding-system-for-read
             (let ((systems (if (eq coding-systems t)
                                (apply #'find-operation-coding-system 'call-process all-args)
                              coding-systems)))
               (cond ((consp systems) (car systems))
                     ((consp default-process-coding-system)
                      (car default-process-coding-system)))))))
    (check-coding-system coding)
    (if (and (not enable-multibyte-characters) coding)
        (coding-system-change-text-conversion coding 'raw-text)
      coding)))

(defun romacs--call-process-insert (bytes coding)
  "call_process's decoding insertion of BYTES before point with CODING."
  ;; Vlast_coding_system_used: the coding system decoding settled on.
  (setq last-coding-system-used (or coding 'no-conversion))
  (if (> (length bytes) 0)
      (insert (if (and (not enable-multibyte-characters) (null coding))
                  bytes
                (romacs--decode-output bytes coding)))))

(defun call-process-region (start end program &optional delete buffer display &rest args)
  "Send text from START to END to a synchronous process running PROGRAM.
GNU callproc.c Fcall_process_region."
  (let ((empty-input nil) (infile nil) (tempfile nil) (all-args nil))
    (cond ((stringp start) (setq empty-input (= (length start) 0)))
          ((null start) (setq empty-input (= (point-min) (point-max))))
          (t (let ((s (min start end)) (e (max start end)))
               (if (or (< s (point-min)) (> e (point-max)))
                   (signal 'args-out-of-range (list start end)))
               (setq start s end e empty-input (= s e)))))
    (setq all-args (cons start (cons end (cons program (cons delete (cons buffer (cons display args)))))))
    (unwind-protect
        (progn
          (if (not empty-input)
              (let ((coding (cond (coding-system-for-write coding-system-for-write)
                                  ((not enable-multibyte-characters) 'raw-text)
                                  (t (let ((cs (apply #'find-operation-coding-system
                                                      'call-process-region all-args)))
                                       (if (consp cs) (cdr cs) nil))))))
                (setq coding (romacs--complement-process-encoding-system coding))
                ;; create_temp_file: temp-file-name-pattern in the temporary directory.
                (setq tempfile (make-temp-file-internal
                                (expand-file-name "emacs" (if (stringp temporary-file-directory)
                                                              temporary-file-directory
                                                            (or (getenv "TMPDIR") "/tmp/")))
                                nil "" nil))
                (let ((coding-system-for-write coding)
                      (file-name-handler-alist nil))
                  (write-region start end tempfile nil 'silent))
                (setq infile tempfile)))
          (if delete
              (if (null start)
                  (progn (widen) (delete-region (point-min) (point-max)))
                (delete-region start end)))
          (romacs--call-process program (romacs--encode-file (or infile (if (eq system-type 'windows-nt) "//./NUL" "/dev/null")))
                                buffer display args
                                (cons program (cons infile (cons buffer (cons display args))))))
      (if tempfile (delete-file tempfile)))))

;;;; Features

;; syms_of_process (process.c:9083-9111): `make-network-process' with the subfeatures
;; this implementation supports, in GNU's order: TCP servers, `:service t', IPv6, IPv4 and local
;; sockets, `:nowait' connections.  Windows omits `(:family local)' from the advertised list until
;; `romacs-agent-host.exe' supports AF_UNIX; direct `:family local' calls still work natively.
(provide 'make-network-process (if (eq system-type 'windows-nt)
                                 '((:server t) (:service t) (:family ipv6) (:family ipv4) (:nowait t))
                               '((:server t) (:service t) (:family ipv6) (:family ipv4) (:family local) (:nowait t))))

;;; subprocess.el ends here
