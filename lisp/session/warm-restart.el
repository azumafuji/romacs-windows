;;; warm-restart.el --- Carry a session into a new Romacs process  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
;; Derived from warm-restart.el (a GNU Emacs package for the same hand-off
;; between two Emacs processes) by Thanos Apollo, version 0.4.1.

;;; Commentary:

;; A session image is the Lisp-visible state a user made: buffers with
;; their unsaved text, point, mark, narrowing, undo and modes; the window
;; layout of each frame; the kill ring, registers, minibuffer histories and
;; `warm-restart-globals'.  A new process, of this build or a newer one,
;; reads it after its own init and recreates that state; all code comes
;; from the new build.  Unsaved text always travels in the image, so a
;; restart never loses it: a restore that fails keeps the image and says
;; where it is.
;;
;; `romacs-restart' writes an image, ends this process and starts the next
;; one with `--restore IMAGE'.  `warm-restart-plan' says, as data, what an
;; image would carry and why each other buffer is not carried; processes,
;; terminals and network connections end with the process for now, and
;; are listed.
;;
;; Packages take part without loading this file:
;; - `warm-restart-blocker-functions' (global or buffer-local) name why a
;;   buffer cannot be handed over now; a restart refuses until none does.
;; - `warm-restart-regenerable' (buffer-local) marks a view its package
;;   rebuilds, which is listed and not carried.
;; - `warm-restart-left-out' (buffer-local) keeps a buffer out of every
;;   image, unsaved edits and all; the restored session names it.  So
;;   are decrypted and memory-only files (warm-restart-kept-out.el).
;; - desktop.el's `desktop-save-buffer' and `desktop-buffer-mode-handlers'
;;   carry a buffer as its package's own data instead of its text.
;; - A handler that would attach live resources checks
;;   `warm-restart-passive' and defers to `warm-restart-activate-functions',
;;   which run once every buffer exists.
;;
;; The image is `romacs--session-image-write''s container: one printed
;; plist, read back with `read', and the raw text of each carried buffer
;; beside it.  Buffers are named in it by `warm-restart-buffer-id', never
;; by name.
;;
;; warm-restart-image.el defines the format and package hooks.
;; warm-restart-capture.el writes records for both restarts and checkpoints.
;; warm-restart-restore.el coordinates warm-restart-buffer.el and
;; warm-restart-windows.el.  warm-restart-launch.el starts the next process.

;;; Code:

(require 'cl-lib)
(require 'subr-x)

(require 'warm-restart-image)
(require 'warm-restart-paths)
(require 'warm-restart-capture)
(require 'warm-restart-windows)
(require 'warm-restart-restore)
(require 'warm-restart-launch)

(declare-function romacs--isolate-pump "isolate" (timeout &optional park))
(declare-function romacs--timer-check "timer.rs" ())

(declare-function romacs-agent-load-session "romacs-agent-fold" (id))
(declare-function romacs-agent-tools--deliver "romacs-agent-wake" (session text delivered &optional valid messages kind))
(declare-function romacs-agent-tools--restart-wake-file "romacs-agent-tools" (session))
(declare-function romacs-agent-mark "romacs-agent-core" (id kind on))
(declare-function romacs-agent-id "romacs-agent-core" (session))

(defvar savehist-minibuffer-history-variables)
(defvar savehist-additional-variables)

(defvar romacs-keeper-restarting)

(defcustom warm-restart-globals '(recentf-list)
  "Global variables carried in images besides the kill ring, registers and
the minibuffer histories."
  :group 'warm-restart
  :type '(repeat variable))

(defcustom warm-restart-history-variables
  '(minibuffer-history extended-command-history file-name-history
    buffer-name-history query-replace-history regexp-history
    read-expression-history shell-command-history search-ring
    regexp-search-ring command-history)
  "History variables carried besides savehist's own lists."
  :group 'warm-restart
  :type '(repeat variable))

;;;; Planning and writing a session

;;;###autoload
(defun warm-restart-plan ()
  "What a session image made now would carry, as a plist.
:buffers lists (:name NAME :strategy STRATEGY :reason REASON :modified
FLAG :unsaved FLAG) per buffer, internal ones aside, :unsaved when it
holds unsaved typed text (`warm-restart-unsaved-p'); :processes lists the
processes, which end with this process."
  (list :buffers (cl-loop for buffer in (buffer-list)
                          for entry = (with-current-buffer buffer (warm-restart--classify))
                          when entry
                          collect (list :name (buffer-name buffer) :strategy (car entry) :reason (cdr entry)
                                        :modified (and (buffer-modified-p buffer) t)
                                        :unsaved (with-current-buffer buffer (warm-restart-unsaved-p))
                                        :buffer buffer))
        :processes (warm-restart--processes)))

(defun warm-restart--register (value)
  "Register VALUE as data: a position becomes (file-query FILE POS) in a
file's buffer or (warm-restart-position ID POS) in another carried one.
nil when it cannot be carried, or is a secret."
  (cond ((warm-restart--secret-p value) nil)
        ((markerp value)
         (let ((buffer (marker-buffer value)))
           (cond ((null buffer) nil)
                 ((buffer-file-name buffer) (list 'file-query (buffer-file-name buffer) (marker-position value)))
                 (t (list 'warm-restart-position (with-current-buffer buffer (warm-restart--buffer-id))
                          (marker-position value))))))
        (t (let ((value (warm-restart--strip value))) (and (warm-restart--portable-p value) value)))))

(defconst warm-restart--credentials
  '(password-data auth-source-netrc-cache auth-source--session-nonce epa-file-passphrase-alist
    plstore-passphrase-alist url-http-real-basic-auth-storage url-http-proxy-basic-auth-storage url-digest-auth-storage
    mail-source-password-cache romacs-pass--copies)
  "Caches of credentials: never in an image, whoever lists them.")

(defun warm-restart--variables (variables)
  "(VAR . VALUE) for each bound VARIABLES whose value is data, and the
names of those that are not.  A cache of credentials is neither
\(`warm-restart--credentials')."
  (let (carried lost)
    (dolist (var (delete-dups (copy-sequence variables)))
      (when (and (symbolp var) (boundp var) (not (memq var warm-restart--credentials)))
        (let ((value (warm-restart--strip (symbol-value var))))
          (if (warm-restart--portable-p value) (push (cons var value) carried) (push var lost)))))
    (cons (nreverse carried) (nreverse lost))))

(defun warm-restart--history-variables ()
  "Every minibuffer history variable carried."
  (append (bound-and-true-p savehist-minibuffer-history-variables)
          (bound-and-true-p savehist-additional-variables)
          warm-restart-history-variables))

(defun warm-restart--globals ()
  "The session-wide part of an image, and what of it is lost.
The kill ring's secrets (`warm-restart--secret-p') are left out."
  (let ((registers (mapcar (lambda (cell) (cons (car cell) (warm-restart--register (cdr cell)))) register-alist))
        (histories (warm-restart--variables (warm-restart--history-variables)))
        (globals (warm-restart--variables warm-restart-globals))
        (kills (seq-remove #'warm-restart--secret-p kill-ring)))
    (list :kill-ring (mapcar #'substring-no-properties kills)
          :yank-index (- (length kills) (length (seq-remove #'warm-restart--secret-p kill-ring-yank-pointer)))
          :registers (cl-remove-if-not #'cdr registers)
          :histories (car histories) :globals (car globals)
          :lost (append (cl-loop for (char . value) in registers unless value
                                 collect (list :register char :reason "not data"))
                        (mapcar (lambda (var) (list :variable var :reason "value is not data"))
                                (append (cdr histories) (cdr globals)))))))

(defun warm-restart--omissions (plan records globals)
  "List what PLAN, RECORDS and GLOBALS leave out of the image."
  (append (cl-loop for entry in (plist-get plan :buffers)
                   when (eq (plist-get entry :strategy) 'dropped)
                   collect (append (list :buffer (plist-get entry :name) :reason (plist-get entry :reason))
                                   (and (plist-get entry :unsaved) (list :unsaved t))))
          (cl-loop for record in records when (plist-member record :lost)
                   collect (append (list :buffer (plist-get record :lost) :reason (plist-get record :reason))
                                   (and (plist-get record :failed) (list :failed t))))
          (mapcar (lambda (process) (append process (list :reason "ends with this process")))
                  (plist-get plan :processes))
          (plist-get globals :lost)))

(defun warm-restart--session-form (plan records renames)
  "Build PLAN's session image form from RECORDS and their window RENAMES."
  (let ((globals (unless warm-restart-fresh (warm-restart--globals))))
    (append (list :schema warm-restart--schema :pid (emacs-pid) :created (format-time-string "%FT%T%z")
                  :transcripts t :emacs-version emacs-version
                  :buffers (cl-remove-if (lambda (r) (plist-member r :lost)) records)
                  :frames (and (not (eq warm-restart-fresh 'unsaved))
                               (warm-restart--renamed-in (warm-restart--frames) renames))
                  :parts (and (not warm-restart-fresh) (warm-restart--parts))
                  :lost (warm-restart--omissions plan records globals))
            (cl-loop for (key value) on globals by #'cddr
                     unless (eq key :lost) append (list key value)))))

;;;###autoload
(defun warm-restart-write (&optional plan file)
  "Write a session image of PLAN (default: `warm-restart-plan') to FILE.
Return FILE.  Signal `warm-restart-blocked' when a buffer is blocked."
  (let* ((plan (warm-restart--fresh-plan (or plan (warm-restart-plan))))
         (blocked (warm-restart--entries plan 'blocked))
         (file (or file (warm-restart--image-name))))
    (when blocked
      (signal 'warm-restart-blocked
              (mapcar (lambda (e) (format "%s: %s" (plist-get e :name) (plist-get e :reason))) blocked)))
    (warm-restart--write-records
     file (cl-remove-if (lambda (e) (memq (plist-get e :strategy) '(blocked dropped))) (plist-get plan :buffers))
     #'warm-restart--record-or-companion
     (lambda (records renames) (warm-restart--session-form plan records renames)))
    file))

;;;; Immediate restore

(defcustom warm-restart-part-wait 30
  "Seconds to wait for image part readers in an interactive restore.
On timeout the restore stops before applying buffers and keeps the image."
  :group 'warm-restart
  :type 'number)

(defun warm-restart--restore-parts-now (form)
  "The problems of FORM's parts, waiting for their readers here, at most
`warm-restart-part-wait' seconds: a restore asked of a running session.
The wait pumps what readers wait on, processes, timers and worker VMs'
answers, never the keyboard; past it the restore stops before any buffer
comes back, the image kept."
  (let ((result :pending) (deadline (+ (float-time) warm-restart-part-wait)))
    (warm-restart--restore-parts form (lambda (problems) (setq result problems)))
    (while (and (eq result :pending) (< (float-time) deadline))
      ;; Subprocesses, then worker VMs, then timers: a reader may be told
      ;; it is through by any of them.
      (accept-process-output nil 0.02)
      (when (fboundp 'romacs--isolate-pump) (romacs--isolate-pump 0.02))
      (when (fboundp 'romacs--timer-check) (romacs--timer-check)))
    (when (eq result :pending)
      (error "A part of the image was not through in %s s: no buffer restored" warm-restart-part-wait))
    result))

(defun warm-restart--apply (form blobs)
  "Recreate FORM's buffers with BLOBS, and its globals.
Return the restore's state: FORM, the records, the buffers by id, and
the problems so far."
  (let ((records (warm-restart--prepare form)) (buffers (make-hash-table :test #'equal))
        (problems (warm-restart--restore-parts-now form)))
    (dolist (record (warm-restart--ordered records))
      (setq problems (nconc (warm-restart--restore-one record blobs buffers) problems)))
    (warm-restart--applied form records buffers problems)))

;;;###autoload
(defun warm-restart-adopt-pending (server)
  "Restore the image a restart of server SERVER left, when this server was
started by someone else (a launcher) before the restart's successor."
  (let ((record (warm-restart-pending-file server)))
    (when (file-exists-p record)
      (let ((image (with-temp-buffer (insert-file-contents record) (buffer-string))))
        (delete-file record)
        (when (file-exists-p image) (warm-restart-restore-image image))))))

;;;###autoload
(defun warm-restart-restore-image (file &optional startup)
  "Restore the session image FILE over this session; return the report.
Under STARTUP, as `--restore' passes it, the restore begins once the
session serves, a record a turn of the command loop
\=(`warm-restart--restore-later'), and the value is nil.  The image is
kept as restored.image, or left where it is when any carried text may
not have arrived."
  (interactive (list (read-file-name "Session image: " (warm-restart--directory) nil t)))
  (if startup
      (progn (run-at-time 0 nil #'warm-restart--restore-later file) nil)
    (warm-restart--claim-pending file)
    (let* ((start (float-time))
           (state (condition-case err
                      (pcase-let ((`(,form . ,blobs) (warm-restart--read file)))
                        (warm-restart--apply form blobs))
                    (error (list :error (error-message-string err))))))
      (warm-restart--report file start state))))

;;;; Commands

(defun warm-restart--describe (entry)
  "One line describing a `lost' or problem ENTRY."
  (let ((what (cl-loop for key in '(:process :buffer :register :variable :lock :activate :frame :image :part)
                       when (plist-member entry key) return (format "%s %s" (substring (symbol-name key) 1)
                                                                    (plist-get entry key)))))
    (format "  %s: %s" (or what "?") (plist-get entry :reason))))

;;;###autoload
(defun warm-restart-report ()
  "Show what the last restore carried, did not carry, and what went wrong."
  (interactive)
  (let ((report warm-restart-last-report))
    (with-current-buffer (get-buffer-create "*Warm Restart*")
      (let ((inhibit-read-only t))
        (erase-buffer)
        (insert (format "Image: %s\nBuffers restored: %s\n\nCarried in companions:\n" (plist-get report :file)
                        (plist-get report :buffers))
                (mapconcat (lambda (c) (format "  buffer %s: its text is in %s" (plist-get c :buffer) (plist-get c :carried-in)))
                           (plist-get report :companions) "\n")
                "\n\nNot carried:\n"
                (mapconcat #'warm-restart--describe (plist-get report :lost) "\n")
                "\n\nProblems:\n"
                (mapconcat #'warm-restart--describe (append (plist-get report :problems) (plist-get report :locks)) "\n")
                (format "\n\nSteps (%.2f s in all; waited, took):\n" (or (plist-get report :seconds) 0))
                (mapconcat (lambda (step)
                             (format "  %6.3f %6.3f  %s" (plist-get step :wait) (plist-get step :seconds)
                                     (if (plist-member step :part) (format "part %s" (plist-get step :part))
                                       (format "%s (%s)" (plist-get step :name) (plist-get step :mode)))))
                           (plist-get report :steps) "\n")
                "\n"))
      (special-mode)
      (display-buffer (current-buffer)))))

;;;; Supervised restart

(defun romacs-restart-record (&optional id)
  "The record of restart ID, the newest when nil, as a hash table; nil when
there is none."
  (let* ((dir (romacs-restart--directory))
         (file (if id (expand-file-name (concat id ".json") dir)
                 (and (file-directory-p dir)
                      (car (sort (directory-files dir t "\\`[^.].*[0-9]\\.json\\'" t) #'file-newer-than-file-p))))))
    (when (and file (file-readable-p file))
      (with-temp-buffer (insert-file-contents file) (json-parse-buffer)))))

(defun romacs-restart-verdict (file)
  "Say how the restart whose record is FILE ended: in the echo area, and
to the agent session that asked for it.  The supervisor calls this in the
session that serves once it has judged it."
  (let* ((record (with-temp-buffer (insert-file-contents file) (json-parse-buffer)))
         (text (romacs-restart--summary record))
         (requester (gethash "requester" (gethash "plan" record))))
    (message "%s" text)
    (when (and (stringp requester) (require 'romacs-agent nil t) (fboundp 'romacs-agent-tools--deliver))
      (when-let* ((session (romacs-agent-load-session requester)))
        (romacs-agent-tools--deliver session (format "%s\nRecord: %s" text file)
                                     (lambda () (ignore-errors (delete-file (romacs-agent-tools--restart-wake-file session)))
                                       (romacs-agent-mark (romacs-agent-id session) 'wake nil)))))
    text))

(defun warm-restart--confirm (plan force asked)
  "Refuse PLAN while a buffer of it is blocked; unless FORCE, ask whether
the processes that would end and ask on exit, those not in ASKED, may end.
Return ASKED with the processes asked about, ASKED itself when none was:
processes, not names, as a name freed meanwhile may be taken again."
  (when-let* ((blocked (warm-restart--entries plan 'blocked)))
    (user-error "Cannot restart now: %s"
                (mapconcat (lambda (e) (format "%s (%s)" (plist-get e :name) (plist-get e :reason))) blocked "; ")))
  (let ((asking (and (not force)
                     (cl-loop for process in (process-list)
                              when (and (process-live-p process) (process-query-on-exit-flag process)
                                        (not (memq process asked)))
                              collect process))))
    (when (and asking
               (not (yes-or-no-p (format "Not carried, they end: %s.  Restart anyway? "
                                         (mapconcat #'process-name asking ", ")))))
      (user-error "Restart cancelled"))
    (append asking asked)))

;;;###autoload
(defun romacs-restart (&optional force)
  "Restart into a new process, carrying this session.
Write a session image, run `kill-emacs-hook' so packages save their
state, start the new process with `--restore IMAGE', and exit.  A blocked
buffer refuses the restart and names why.  Processes, terminals and
network connections are not carried yet: when one would ask before
`kill-emacs', so does this, unless FORCE.  See `romacs-restart-command'
for running a newer build."
  (interactive)
  (let ((asked (warm-restart--confirm (warm-restart-plan) force nil)) plan)
    ;; What the successor reads is on disk before it starts, and before
    ;; its supervisor's deadline runs.
    (run-hooks 'warm-restart-before-handover-functions)
    ;; Timers and process output run while those hooks wait, and while a
    ;; question waits for its answer: the plan is made again until one
    ;; needs no question, so what they made is carried, refused or asked
    ;; about.
    (while (let ((before asked))
             (setq plan (warm-restart-plan) asked (warm-restart--confirm plan force asked))
             (not (eq asked before))))
    (let ((image (warm-restart-write plan))
          (server (bound-and-true-p romacs-server-name)))
      ;; Before anything closes the endpoint: whoever starts this server
      ;; next restores the image, the successor or a server a launcher
      ;; started first (`warm-restart-adopt-pending').
      (when server (warm-restart--publish-pending image server))
      ;; The successor's start first: its supervisor waits for this
      ;; session's end, and ends it past a deadline, so from here nothing
      ;; a hook does can hold the restart.
      (condition-case err
          (romacs-restart--spawn image)
        (error (when server (warm-restart--withdraw-pending image server))
               (user-error "Restart failed, this session goes on: %s (image %s)" (error-message-string err) image)))
      ;; A restart, not a quit: what the keeper holds for this session
      ;; stays for the successor (romacs-keeper.el).  Each hook alone, and
      ;; asking nothing, since nobody may be there to answer: one that
      ;; fails is said, and the others run.
      (let ((romacs-keeper-restarting t) (inhibit-interaction t))
        (run-hook-wrapped 'kill-emacs-hook
                          (lambda (function)
                            (condition-case err (funcall function)
                              ((error quit) (message "Restart: %s failed: %s" function (error-message-string err))))
                            nil)))
      ;; The new process locks these files again; this one's locks would
      ;; name a pid that is about to end.
      (dolist (buffer (buffer-list))
        (with-current-buffer buffer (when (and buffer-file-name (buffer-modified-p)) (ignore-errors (unlock-buffer)))))
      (dolist (process (process-list)) (set-process-query-on-exit-flag process nil))
      (let ((kill-emacs-hook nil)) (kill-emacs 0)))))

;;;; Requests

;; An agent's restart: once the plan has nothing BLOCKED, READY holds and
;; the editor waits between commands, for `warm-restart-request-delay'
;; seconds, it restarts.  It never interrupts a command and never asks:
;; what `romacs-restart' would ask about counts as BLOCKED unless FORCE.

(defcustom warm-restart-request-delay 2
  "Seconds a `warm-restart-request' must find nothing in its way before it
restarts."
  :group 'warm-restart
  :type 'number)

(defcustom warm-restart-request-interval 1
  "Seconds between checks of a pending `warm-restart-request'."
  :group 'warm-restart
  :type 'number)

(defcustom warm-restart-request-expiry 900
  "Seconds a `warm-restart-request' waits for what is in its way to clear."
  :group 'warm-restart
  :type 'number)

(defvar warm-restart-last-result nil
  "The last request's state as a plist.
Its :status is scheduled, deferred, expired, restarting, cancelled or failed.")

(defvar warm-restart--request nil
  "The pending request, a plist, or nil.")

(defvar romacs-mcp-admission-paused)
(declare-function romacs-mcp-in-flight-p "romacs-mcp")
(declare-function romacs-mcp-resume-admission "romacs-mcp")

(defvar warm-restart-obstacle-functions nil
  "Functions, each saying what keeps a requested restart from starting now:
a list of reasons (strings), or nil when it has none.  A request waits
while any names one, as it waits for an idle session, never blocking the
editor: work a restart must not cut short (records still being written)
is done in the background meanwhile.")

(defun warm-restart--hook-obstacles ()
  "The reasons `warm-restart-obstacle-functions' give, in their order."
  (let ((reasons nil))
    (run-hook-wrapped 'warm-restart-obstacle-functions
                      (lambda (function) (setq reasons (append reasons (funcall function))) nil))
    reasons))

(defun warm-restart--obstacles (request)
  "Why REQUEST cannot restart now, as strings; nil when it can."
  (let ((ready (plist-get request :ready)))
    (cond ((not (current-idle-time)) (list "a command is running"))
          ((or (> (minibuffer-depth) 0) (> (recursion-depth) 0)) (list "the minibuffer or a recursive edit is open"))
          ((and ready (funcall ready)))
          ((and (fboundp 'romacs-mcp-in-flight-p) (romacs-mcp-in-flight-p)) (list "a Romacs tool call is in flight"))
          (t (let ((plan (warm-restart-plan)))
               (append (warm-restart--hook-obstacles)
                       (mapcar (lambda (e) (format "%s (%s)" (plist-get e :name) (plist-get e :reason)))
                               (warm-restart--entries plan 'blocked))
                       (unless (plist-get request :force)
                         (mapcar (lambda (p) (format "process %s would end" (plist-get p :process)))
                                 (cl-remove-if-not (lambda (p) (plist-get p :query)) (plist-get plan :processes))))))))))

(defun warm-restart--request-check (request)
  (when (eq request warm-restart--request)
    (let ((obstacles (warm-restart--obstacles request)) (now (float-time)))
      (cond ((> now (plist-get request :deadline))
             (warm-restart--request-end (list :status 'expired :obstacles obstacles))
             (when-let* ((failed (plist-get request :failed)))
               (ignore-errors (funcall failed (format "it waited %d s and these were still in the way: %s"
                                                      (round (- now (plist-get request :since-request)))
                                                      (string-join obstacles "; "))))))
            (obstacles
             (setf (plist-get request :since) nil)
             (setq warm-restart-last-result (list :status 'deferred :obstacles obstacles)))
            ((null (plist-get request :since)) (setf (plist-get request :since) now))
            ;; Quiet since the first clean check, and idle all that time: a
            ;; command between two checks starts the wait again.
            ((and (>= (- now (plist-get request :since)) (plist-get request :delay))
                  (>= (float-time (or (current-idle-time) 0)) (plist-get request :delay)))
             (warm-restart--request-run request))
            ((< (float-time (or (current-idle-time) 0)) (- now (plist-get request :since)))
             (setf (plist-get request :since) now))))))

(defun warm-restart--request-end (result)
  (when-let* ((timer (plist-get warm-restart--request :timer))) (cancel-timer timer))
  (setq warm-restart--request nil warm-restart-last-result result))

(defun warm-restart--resume-admission ()
  (if (fboundp 'romacs-mcp-resume-admission) (romacs-mcp-resume-admission)
    (setq romacs-mcp-admission-paused nil)))

(defun warm-restart--request-run (request)
  "Restart for REQUEST: new tool calls wait from here, and what is in the
way is asked once more first.  Any failure lets them run again and says
why."
  (setq romacs-mcp-admission-paused t)
  (condition-case err
      (let ((obstacles (warm-restart--obstacles request)))
        (if obstacles
            (progn (warm-restart--resume-admission)
                   (setf (plist-get request :since) nil)
                   (setq warm-restart-last-result (list :status 'deferred :obstacles obstacles)))
          (warm-restart--request-end (list :status 'restarting :target (plist-get request :target)))
          (pcase-let ((`(,command . ,environment) (and (plist-get request :target)
                                                       (warm-restart--target (plist-get request :target)))))
            (let ((romacs-restart-command (or command romacs-restart-command))
                  (romacs-restart-environment environment)
                  (warm-restart-fresh (plist-get request :fresh)))
              (when (plist-get request :before) (funcall (plist-get request :before)))
              (romacs-restart t)))))
    ((error quit)
     (warm-restart--resume-admission)
     (when (eq warm-restart--request request) (warm-restart--request-end nil))
     (setq warm-restart-last-result (list :status 'failed :error (error-message-string err)))
     (when (plist-get request :failed)
       (ignore-errors (funcall (plist-get request :failed) (error-message-string err)))))))

(cl-defun warm-restart-request (&key ready target delay expiry force before failed fresh)
  "Restart once nothing is in the way, as an agent asks.
Nothing BLOCKED, the editor between commands with no minibuffer open, no
Romacs tool call in flight and READY (a function, when given, returning
nil when ready or a list of reasons) for DELAY seconds (default
`warm-restart-request-delay'), checked every `warm-restart-request-interval';
up to EXPIRY seconds (default `warm-restart-request-expiry').  TARGET is a
build directory or binary to restart into (`warm-restart--target'), else
`romacs-restart-command''s.  A process that would end counts as in the way
unless FORCE.  BEFORE runs just before the restart; FAILED is called with
the error when the restart fails (the session goes on).  FRESH, `buffers'
or `unsaved', makes it a reset (`warm-restart-fresh').  A new request
replaces a pending one.  Return `warm-restart-last-result'."
  (when target (warm-restart--target target))
  (warm-restart-cancel)
  ;; Every key the checks set is present: `setf' of a missing one would
  ;; cons a new head the timer's copy never sees.
  (let ((request (list :timer nil :since nil :since-request (float-time) :ready ready :target target :force force
                       :before before :failed failed :fresh fresh
                       :delay (or delay warm-restart-request-delay)
                       :deadline (+ (float-time) (or expiry warm-restart-request-expiry)))))
    (setf (plist-get request :timer)
          (run-at-time warm-restart-request-interval warm-restart-request-interval
                       #'warm-restart--request-check request))
    (setq warm-restart--request request
          warm-restart-last-result (list :status 'scheduled :target target))))

(defun warm-restart-cancel ()
  "Cancel a pending `warm-restart-request'."
  (interactive)
  (when warm-restart--request (warm-restart--request-end (list :status 'cancelled))))

(provide 'warm-restart)
;;; warm-restart.el ends here
