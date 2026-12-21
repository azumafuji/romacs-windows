;;; warm-restart-launch.el --- Launch and supervise the next Romacs process  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
;; Derived from warm-restart.el (a GNU Emacs package for the same hand-off
;; between two Emacs processes) by Thanos Apollo, version 0.4.1.

;;; Commentary:
;; Prepare the replacement process and follow its startup.  The pending
;; image belongs to the server named in the launch plan.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'warm-restart-image)

(defcustom romacs-restart-command nil
  "The program and arguments `romacs-restart' runs, before `--restore IMAGE'.
nil means the environment's ROMACS_RESTART_COMMAND (a launcher that
supervises sessions names itself there), else this executable with this
session's launch flags.  A command given here or there chooses its own
runtime: the variables of `romacs-restart-unset-environment' are removed
from its environment."
  :group 'warm-restart
  :type '(choice (const nil) (repeat string)))

(defcustom romacs-restart-unset-environment
  '("ROMACS_RUNTIME_ROOT" "ROMACS_LISP_DIR" "ROMACS_USAGE_LOG")
  "Variables removed from the environment of an explicit restart command."
  :group 'warm-restart
  :type '(repeat string))

(defun warm-restart--launch-flags (argv)
  "The launch flags of ARGV, this process's arguments: the options that
choose how a session starts, without files, forms or an image."
  (let ((plain '("--loadup" "--gnu-lisp" "--no-gnu-lisp" "-Q" "-q" "--no-init" "-no-init-file"
                 "--no-init-file" "--live" "--trace-latency" "--trace-scene"))
        (valued '("--world-store" "--geometry" "--wayland" "--gc-floor"))
        flags)
    (while argv
      (let ((arg (pop argv)))
        (cond ((member arg plain) (push arg flags))
              ((and (member arg valued) argv) (push arg flags) (push (pop argv) flags))
              ((equal arg "--") (setq argv nil)))))
    (nreverse flags)))

(defun warm-restart--argv ()
  "This process's command line."
  (if (file-readable-p "/proc/self/cmdline")
      (with-temp-buffer
        (set-buffer-multibyte nil)
        (insert-file-contents-literally "/proc/self/cmdline")
        (mapcar (lambda (arg) (decode-coding-string arg 'utf-8))
                (split-string (buffer-string) "\0" t)))
    ;; No procfs (Windows): the command line this session was given.
    (or command-line-args
        (list (expand-file-name invocation-name invocation-directory)))))

(defun romacs-restart--command ()
  "The successor's program and arguments, and whether it chooses its runtime."
  (let ((given (or romacs-restart-command
                   (and-let* ((env (getenv "ROMACS_RESTART_COMMAND"))) (split-string-and-unquote env)))))
    (if given
        (cons (cons (expand-file-name (car given)) (cdr given)) t)
      (cons (cons (expand-file-name invocation-name invocation-directory)
                  (warm-restart--launch-flags (cdr (warm-restart--argv))))
            nil))))

(defvar romacs-restart-environment nil
  "Entries (NAME=VALUE) given to the successor's environment, after
`romacs-restart-unset-environment' are removed: a restart request's target
build names its runtime here.")

(defvar romacs-server-name)

(defun romacs-restart--environment-arguments ()
  "systemd-run arguments giving a unit this environment, by name."
  (cl-loop for entry in process-environment
           when (and (string-match "\\`\\([A-Za-z_][A-Za-z0-9_]*\\)=" entry)
                     (not (member (match-string 1 entry) '("INVOCATION_ID" "JOURNAL_STREAM" "NOTIFY_SOCKET"
                                                            "MANAGERPID" "SYSTEMD_EXEC_PID"))))
           collect (concat "--setenv=" (match-string 1 entry))))

(defcustom romacs-restart-deadlines '(:exit 60 :start 180 :ready 300)
  "Seconds a server's restart gives each step: this session's end (then it
is ended), the new session's socket and window, and its init done and
answering within a second (its restore goes on after).  A step past its
deadline rolls the restart back."
  :group 'warm-restart
  :type '(plist :value-type natnum))

(defvar romacs-restart-requester nil
  "The agent session the running restart was asked for by, told its verdict.")

(defun romacs-restart--directory ()
  "Where restarts' plans, records and kept images go."
  (expand-file-name "romacs/restarts/" (or (getenv "XDG_STATE_HOME") "~/.local/state")))

(defun romacs-restart--plan (image command own-runtime server)
  "Write the plan of a supervised restart of server SERVER into COMMAND
\=(program and launch flags; with OWN-RUNTIME, one that chooses its runtime),
restoring IMAGE; return its file.  The image is kept beside it for a
rollback, as the restore consumes it."
  (let* ((dir (progn (make-directory (romacs-restart--directory) t) (romacs-restart--directory)))
         (id (file-name-base image))
         (keep (expand-file-name (concat id ".image") dir))
         (file (expand-file-name (concat id ".plan.json") dir))
         (set (let ((table (make-hash-table :test #'equal)))
                (dolist (entry romacs-restart-environment table)
                  (when (string-match "\\`\\([^=]+\\)=\\(.*\\)\\'" entry)
                    (puthash (match-string 1 entry) (match-string 2 entry) table))))))
    (condition-case nil (add-name-to-file image keep t) (file-error (copy-file image keep t)))
    (with-temp-file file
      (insert (json-serialize
               (list :id id :server server :image (expand-file-name image) :keep keep
                     :record (expand-file-name (concat id ".json") dir)
                     :requester (or romacs-restart-requester :null)
                     :old (list :pid (emacs-pid) :exe (expand-file-name invocation-name invocation-directory)
                                :flags (vconcat (warm-restart--launch-flags (cdr (warm-restart--argv)))))
                     :target (list :exe (car command) :flags (vconcat (cdr command)) :set set
                                   :unset (if own-runtime (vconcat romacs-restart-unset-environment) []))
                     :deadlines romacs-restart-deadlines))))
    (set-file-modes file #o600)
    file))

(defun romacs-restart--spawn (image)
  "Start the successor restoring IMAGE, detached from this process.  A
server's successor is the same server, started and judged by a
supervisor (`romacs --restart-supervise PLAN') outside this process's
unit, whose end would end it too; it rolls back to this build when the
successor does not come up, so it keeps this session's environment and
gives the successor's changes to the successor alone.  Another session's
successor starts once this one is gone, its output in the image's .log
file."
  (pcase-let* ((`(,command . ,own-runtime) (romacs-restart--command))
               (default-directory (or (bound-and-true-p command-line-default-directory) (expand-file-name "~/")))
               (server (bound-and-true-p romacs-server-name)))
    (if server
        (romacs-restart--supervise (romacs-restart--plan image command own-runtime server) server)
      (let ((process-environment
             (append romacs-restart-environment
                     (if own-runtime
                         (cl-remove-if (lambda (entry)
                                         (cl-some (lambda (var) (or (equal entry var) (string-prefix-p (concat var "=") entry)))
                                                  romacs-restart-unset-environment))
                                       process-environment)
                       process-environment))))
        (romacs-restart--start command image (concat (file-name-sans-extension image) ".log"))))))

(defun romacs-restart--supervise (plan server)
  "Start PLAN's supervisor for server SERVER, this build's own binary,
outside this process's unit."
  (let ((program (expand-file-name invocation-name invocation-directory)))
    (if (getenv "INVOCATION_ID")
        (unless (zerop (apply #'call-process "systemd-run" nil nil nil
                              (append (list "--user" "--quiet" "--collect"
                                            (format "--unit=romacs-restart-%s-%d" server (emacs-pid))
                                            ;; Nor the user manager's launch markers.
                                            (concat "--property=UnsetEnvironment="
                                                    (string-join (romacs--launch-markers) " ")))
                                      (romacs-restart--environment-arguments)
                                      (list "--" program "--restart-supervise" plan))))
          (error "systemd-run could not start the restart's supervisor"))
      (call-process "setsid" nil 0 nil "-f" program "--restart-supervise" plan))))

(defun romacs-restart--summary (record)
  "One line saying how RECORD's restart ended."
  (let* ((plan (gethash "plan" record))
         (phases (gethash "phases" record))
         (seconds (and (> (length phases) 0) (gethash "at" (aref phases (1- (length phases)))))))
    (pcase (gethash "verdict" record)
      ("verified" (format "Romacs restart %s verified: %s, up in %.1f s" (gethash "id" plan)
                          (gethash "exe" (gethash "target" plan)) (or seconds 0)))
      ("rolled-back" (format "Romacs restart %s rolled back to %s: %s" (gethash "id" plan)
                             (gethash "exe" (gethash "old" plan)) (gethash "failed" record)))
      (verdict (format "Romacs restart %s: %s %s" (gethash "id" plan) (or verdict (gethash "state" record))
                       (or (gethash "failed" record "") ""))))))

(defun romacs-restart--start (command image log)
  "Run COMMAND restoring IMAGE once this process is gone, detached, its
output to LOG: the successor of a session that is no server."
  (apply #'call-process "setsid" nil 0 nil "-f" "sh" "-c"
         (concat "while kill -0 \"$1\" 2>/dev/null; do sleep 0.1; done; shift; "
                 "exec \"$@\" >>\"$0\" 2>&1 </dev/null")
         log (number-to-string (emacs-pid)) (append command (list "--restore" image))))

(defun warm-restart--target (target)
  "The restart command and environment for TARGET: a build directory (its
romacs-vm-gui with its own runtime) or a binary (its runtime its own).
A build finds its Lisp in its runtime root itself, so an older or newer
layout of that tree restarts as well.  TARGET is taken by its true name:
a link to a build (an installer's `current') names the build it points
to now, so the session stays on that build when the link moves, and its
runtime root is spelled as a launcher that resolves the link spells it,
whose worlds it then boots from.  This session's own executable keeps
this session's runtime (ROMACS_RUNTIME_ROOT, ROMACS_LISP_DIR)."
  (let ((target (file-truename target)))
    (cond ((file-directory-p target)
           (let ((binary (expand-file-name "romacs-vm-gui" target)))
             (dolist (path (list binary (expand-file-name "etc" target)))
               (unless (file-exists-p path) (user-error "Not a build directory: %s has no %s" target
                                                       (file-name-nondirectory path))))
             (unless (file-executable-p binary) (user-error "%s is not executable" binary))
             (list (cons binary (warm-restart--launch-flags (cdr (warm-restart--argv))))
                   (concat "ROMACS_RUNTIME_ROOT=" target))))
          ((file-executable-p target)
           (cons (cons target (warm-restart--launch-flags (cdr (warm-restart--argv))))
                 ;; This session's own executable keeps this session's runtime.
                 (and (file-equal-p target (expand-file-name invocation-name invocation-directory))
                      (cl-loop for var in '("ROMACS_RUNTIME_ROOT" "ROMACS_LISP_DIR")
                               for value = (getenv var)
                               when value collect (concat var "=" value)))))
          (t (user-error "No build at %s" target)))))

(provide 'warm-restart-launch)
;;; warm-restart-launch.el ends here
