;;; romacs-keeper-tests.el --- A session and its keeper -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;; Each test runs its own keeper on its own socket, started detached (no
;; systemd unit), and shuts it down.

(require (quote ert))
(require 'cl-lib)
(require 'romacs-keeper)
(require 'seq)
(require 'subr-x)

(defmacro romacs-keeper-test--with (&rest body)
  "Run BODY attached to a fresh keeper, `socket' bound to its socket."
  (declare (indent 0))
  `(let* ((dir (make-temp-file "rk" t))
          (socket (expand-file-name "keeper.sock" dir))
          (romacs-keeper-use-systemd nil))
     (unwind-protect
         (progn (romacs-keeper--attach-socket socket) ,@body)
       (ignore-errors (romacs-keeper-shutdown))
       (delete-directory dir t))))

(defun romacs-keeper-test--drain (handle)
  "Everything HANDLE's first descriptor still gives, to end of file."
  (let ((chunks nil) chunk)
    (while (setq chunk (romacs-keeper-read handle 0 65536 10))
      (when (eq chunk t) (error "Nothing more from handle %s" handle))
      (push chunk chunks))
    (apply #'concat (nreverse chunks))))

(defun romacs-keeper-test--row (handle)
  (let (found)
    (dolist (row (romacs-keeper-handles) found)
      (when (eql (plist-get row :handle) handle) (setq found row)))))

(defconst romacs-keeper-test--counter
  "i=0; while [ $i -lt 30000 ]; do echo $i; i=$((i+1)); done; exit 7")

(defconst romacs-keeper-test--first-session
  '(progn
     (require 'romacs-keeper)
     (let ((romacs-keeper-use-systemd nil))
       (romacs-keeper--attach-socket socket)
       (let* ((facts (romacs-keeper-spawn
                      "test" 1 '("/bin/sh" "-c" "umask; pwd; echo \"$GREETING\"; grep SigBlk /proc/self/status; echo $PPID")
                      :environment '("PATH=/usr/bin:/bin" "GREETING=hello keeper") :directory directory
                      :umask #o027 :signal-mask (ash 1 9) :metadata "facts"))
              (counter (romacs-keeper-spawn "test" 1 (list "/bin/sh" "-c" script)
                                            :environment '("PATH=/usr/bin:/bin")))
              (handle (plist-get counter :handle))
              (read ""))
         (while (< (length read) 1000)
           (setq read (concat read (romacs-keeper-read handle 0 (- 1000 (length read)) 10))))
         ;; To a file: nothing buffered survives the kill below.
         (write-region (format "%S" (list (plist-get facts :handle) handle (plist-get counter :pid) read (emacs-pid)))
                       nil (expand-file-name "told" directory) nil 'silent)
         ;; Die as a crash does: no hook runs, nothing is closed.
         (signal-process (emacs-pid) 9)))))

(ert-deftest keeper-child-outlives-a-killed-session-and-a-second-reads-on ()
  (romacs-keeper-test--with
    (romacs-keeper-detach)
    (let* ((form `(let ((socket ,socket) (directory ,dir) (script ,romacs-keeper-test--counter))
                    ,romacs-keeper-test--first-session))
           (told (progn
                   (call-process (expand-file-name invocation-name invocation-directory) nil nil nil
                                 "-Q" "--batch" "--eval" (format "%S" form))
                   (with-temp-buffer
                     (insert-file-contents (expand-file-name "told" dir))
                     (car (read-from-string (buffer-string))))))
           (expected (mapconcat (lambda (i) (format "%d\n" i)) (number-sequence 0 29999) "")))
      (let ((facts (nth 0 told)) (counter (nth 1 told)) (pid (nth 2 told))
            (consumed (nth 3 told)) (first-session (nth 4 told)))
        (should (equal consumed (substring expected 0 1000)))
        (let ((keeper (plist-get (romacs-keeper--attach-socket socket) :pid)))
          (should (eql (romacs-session-pid) keeper))
          (let ((row (romacs-keeper-test--row counter)))
            ;; Blocked on a full pipe: alive, and owned by nobody alive.
            (should (equal (plist-get row :status) '(running)))
            (should (eql (plist-get row :owner) first-session))
            (should-not (plist-get row :owner-alive))
            (should (file-directory-p (format "/proc/%d" pid))))
          (romacs-keeper-claim counter)
          (should (equal (romacs-keeper-test--drain counter) (substring expected 1000)))
          (romacs-keeper-claim facts)
          (should (equal (split-string (romacs-keeper-test--drain facts) "\n" t)
                                (list "0027" dir "hello keeper" "SigBlk:\t0000000000000200" (number-to-string keeper))))
          (should (equal (plist-get (romacs-keeper-test--row facts) :metadata) "facts"))
          (let ((deadline (+ (float-time) 10)) status)
            (while (and (not status) (< (float-time) deadline))
              (dolist (event (romacs-keeper-events))
                (when (eql (plist-get (cdr event) :handle) counter)
                  (setq status (plist-get (cdr event) :status))))
              (unless status (sleep-for 0.01)))
            (should (equal status '(exited 7))))
          (should (equal (plist-get (romacs-keeper-test--row counter) :status) '(exited 7))))))))

(ert-deftest keeper-session-pid-is-the-keepers-while-attached ()
  (should (eql (romacs-session-pid) (emacs-pid)))
  (romacs-keeper-test--with
    (let ((keeper (plist-get (romacs-keeper-info) :pid)))
      (should-not (eql keeper (emacs-pid)))
      (should (eql (romacs-session-pid) keeper))
      (should-not (romacs-keeper-upgrade))
      (romacs-keeper-detach)
      (should (eql (romacs-session-pid) (emacs-pid)))
      (should-error (romacs-keeper-handles))
      (romacs-keeper--attach-socket socket))))

(ert-deftest keeper-handles-signals-and-slots ()
  (romacs-keeper-test--with
    (let* ((row (romacs-keeper-spawn "test" 2 '("/bin/sh" "-c" "cat; echo done")
                                     :environment '("PATH=/usr/bin:/bin")
                                     :descriptors '((0 . reads) (1 . writes) (2 . null)) :kept t))
           (handle (plist-get row :handle)))
      (should (equal (list (plist-get row :kind) (plist-get row :version) (plist-get row :kept) (plist-get row :open))
                            '("test" 2 t (0 1))))
      (should (eql (romacs-keeper-write handle 0 "through\n" 5) 8))
      (romacs-keeper-close-slot handle 0)
      (should (equal (plist-get (romacs-keeper-test--row handle) :open) '(1)))
      (should (equal (let ((chunks "") chunk)
                              (while (setq chunk (romacs-keeper-read handle 1 100 10))
                                (setq chunks (concat chunks chunk)))
                              chunks)
                            "through\ndone\n"))
      (should-error (romacs-keeper-read handle 0 1))
      (let ((sleeper (plist-get (romacs-keeper-spawn "test" 1 '("/bin/sleep" "600")) :handle)))
        (romacs-keeper-signal sleeper 15)
        (let ((deadline (+ (float-time) 10)))
          (while (and (equal (plist-get (romacs-keeper-test--row sleeper) :status) '(running)) (< (float-time) deadline))
            (sleep-for 0.01)))
        (should (equal (plist-get (romacs-keeper-test--row sleeper) :status) '(signaled 15)))
        (should-error (romacs-keeper-signal sleeper 15))
        (romacs-keeper-close sleeper)
        (should-not (romacs-keeper-test--row sleeper))))))

;; A program that does not read takes what its pipe holds and no more:
;; the write returns, short, instead of stopping the session.
(ert-deftest keeper-write-does-not-block-on-a-full-pipe ()
  (romacs-keeper-test--with
    (let* ((handle (plist-get (romacs-keeper-spawn "test" 1 '("/bin/sleep" "600")
                                                   :descriptors '((0 . reads) (1 . null) (2 . null)))
                              :handle))
           (megabyte (make-string (* 1024 1024) ?x))
           (sent (romacs-keeper-write handle 0 megabyte 5)))
      (should (< 0 sent (length megabyte)))
      (should (eql (romacs-keeper-write handle 0 megabyte 0.05) 0))
      (should-error (romacs-keeper--attach-socket socket)))))

;; A quit closes this session's handles; a restart leaves them, under the
;; deadline option when it is set.
(ert-deftest keeper-restart-leaves-handles-and-quit-closes-them ()
  (romacs-keeper-test--with
    (let ((handle (plist-get (romacs-keeper-spawn "test" 1 '("/bin/sleep" "600")) :handle))
          (romacs-keeper-unclaimed-deadline 3600))
      (let ((romacs-keeper-restarting t)) (romacs-keeper--leave))
      (should (romacs-keeper-attached-p))
      (let ((row (romacs-keeper-test--row handle)))
        (should (equal (plist-get row :status) '(running)))
        (should (< 3500 (- (plist-get row :deadline) (float-time)) 3700)))
      (romacs-keeper--leave)
      (should-not (romacs-keeper-attached-p))
      (romacs-keeper--attach-socket socket)
      (let ((deadline (+ (float-time) 10)))
        (while (and (romacs-keeper-test--row handle) (< (float-time) deadline)) (sleep-for 0.01)))
      (should-not (romacs-keeper-test--row handle)))))

;; The unit path, as a session started by systemd runs: the session is a
;; transient user unit holding a pty child through a keeper it started.
;; Killing the session's unit kills everything in its cgroup, and must not
;; reach the keeper or the child.  A late successor still finds the handle,
;; owns it alone, and the keeper leaves once nothing is left.
(defconst romacs-keeper-test--unit-session
  '(progn
     (require 'romacs-keeper)
     (let ((romacs-keeper-idle-seconds 1))
       (romacs-keeper--attach-socket socket)
       (romacs--keeper-call 'configure 1000)
       (let ((row (romacs-keeper-spawn
                   "test" 1 '("/bin/sh" "-c" "i=0; while :; do echo tick $i; i=$((i+1)); sleep 0.05; done")
                   :environment '("PATH=/usr/bin:/bin") :session t
                   :descriptors '((0 . pty) (1 . pty) (2 . pty)))))
         (write-region (format "%S" (list (plist-get row :handle) (plist-get row :pid)
                                          (romacs-keeper-attached-p) (emacs-pid)))
                       nil (expand-file-name "told" directory) nil 'silent)
         (while t (sleep-for 1))))))

(defun romacs-keeper-test--unit-of (pid)
  "The systemd unit PID runs in, from its cgroup."
  (with-temp-buffer
    (insert-file-contents (format "/proc/%d/cgroup" pid))
    (file-name-nondirectory (string-trim (buffer-string)))))

(ert-deftest keeper-outlives-a-killed-session-unit ()
  (skip-unless (and (executable-find "systemd-run")
                    (eql 0 (call-process "systemctl" nil nil nil "--user" "show-environment"))))
  (let* ((dir (make-temp-file "rk" t))
         (socket (expand-file-name "keeper.sock" dir))
         (unit (format "romacs-keeper-test-%d-%d" (emacs-pid) (random 100000)))
         (form `(let ((socket ,socket) (directory ,dir)) ,romacs-keeper-test--unit-session))
         (told-file (expand-file-name "told" dir)))
    (unwind-protect
        (progn
          (should (eql 0 (call-process "systemd-run" nil nil nil "--user" "--quiet" "--collect" "--unit" unit
                                       "--setenv" (concat "HOME=" (getenv "HOME"))
                                       "--setenv" (concat "ROMACS_LISP_DIR=" (or (getenv "ROMACS_LISP_DIR") ""))
                                       "--" (expand-file-name invocation-name invocation-directory)
                                       "-Q" "--batch" "-L" (file-name-directory (locate-library "romacs-keeper"))
                                       "--eval" (format "%S" form))))
          (let ((deadline (+ (float-time) 30)))
            (while (and (not (file-exists-p told-file)) (< (float-time) deadline)) (sleep-for 0.05)))
          (let* ((told (with-temp-buffer (insert-file-contents told-file) (car (read-from-string (buffer-string)))))
                 (handle (nth 0 told)) (child (nth 1 told)) (keeper (nth 2 told)) (session (nth 3 told)))
            ;; The keeper and the child are in a unit of the keeper's own.
            (should (equal (romacs-keeper-test--unit-of session) (concat unit ".service")))
            (should-not (equal (romacs-keeper-test--unit-of keeper) (concat unit ".service")))
            (should (equal (romacs-keeper-test--unit-of child) (romacs-keeper-test--unit-of keeper)))
            (call-process "systemctl" nil nil nil "--user" "kill" "--signal=KILL" (concat unit ".service"))
            (let ((deadline (+ (float-time) 10)))
              (while (and (file-directory-p (format "/proc/%d" session)) (< (float-time) deadline)) (sleep-for 0.05)))
            (should-not (file-directory-p (format "/proc/%d" session)))
            ;; A successor that is slow to come.
            (sleep-for 1.5)
            (should (file-directory-p (format "/proc/%d" keeper)))
            (should (file-directory-p (format "/proc/%d" child)))
            (should (eql (plist-get (romacs-keeper--attach-socket socket) :pid) keeper))
            (let ((row (romacs-keeper-test--row handle)))
              (should (equal (plist-get row :status) '(running)))
              (should-not (plist-get row :owner-alive)))
            (romacs-keeper-claim handle)
            (should (eql (plist-get (romacs-keeper-test--row handle) :owner) (emacs-pid)))
            ;; The shell on the pty kept printing: its ticks are there, in order.
            (let ((text "") (deadline (+ (float-time) 10)))
              (while (and (< (length (split-string text "\n" t)) 5) (< (float-time) deadline))
                (let ((chunk (romacs-keeper-read handle 0 4096 1)))
                  (when (stringp chunk) (setq text (concat text chunk)))))
              (let ((ticks (mapcar (lambda (line) (string-to-number (substring line 5)))
                                   (seq-filter (lambda (line) (string-match-p "\\`tick [0-9]+\r?\\'" line))
                                               (split-string text "\n" t)))))
                (should (>= (length ticks) 3))
                (should (equal ticks (number-sequence (car ticks) (+ (car ticks) (length ticks) -1))))))
            ;; Cleanup happens: a quit closes the handle, the shell gets its
            ;; hangup, and the idle keeper leaves with its unit.
            (romacs-keeper-detach t)
            (let ((deadline (+ (float-time) 15)))
              (while (and (file-directory-p (format "/proc/%d" keeper)) (< (float-time) deadline)) (sleep-for 0.1)))
            (should-not (file-directory-p (format "/proc/%d" child)))
            (should-not (file-directory-p (format "/proc/%d" keeper)))))
      (ignore-errors (call-process "systemctl" nil nil nil "--user" "stop" (concat unit ".service")))
      (ignore-errors (when (romacs-keeper-attached-p) (romacs-keeper-shutdown)))
      (delete-directory dir t))))

;; romacs#122: a runtime directory deeper than a socket address holds.
(ert-deftest keeper-attaches-through-a-socket-deeper-than-an-address ()
  (let* ((top (make-temp-file "rk" t))
         (temporary-file-directory
          (file-name-as-directory (expand-file-name (concat (make-string 60 ?d) "/" (make-string 60 ?e)) top))))
    (make-directory temporary-file-directory t)
    (unwind-protect
        (romacs-keeper-test--with
          (should (> (string-bytes socket) 107))
          (should (romacs-keeper-attached-p))
          (let ((row (romacs-keeper-spawn "test" 1 '("/bin/sh" "-c" "echo deep")
                                          :environment '("PATH=/usr/bin:/bin"))))
            (should (equal (romacs-keeper-test--drain (plist-get row :handle)) "deep\n"))))
      (delete-directory top t))))

(defvar romacs-server-name)
(defvar romacs-term-open-function)

;; A session meant to keep its terminals that cannot reach a keeper says
;; so, naming the socket and the cause, and starts no terminal without one.
(ert-deftest keeper-a-failed-attach-is-loud-and-starts-no-terminal ()
  (unless (fboundp 'romacs-select-buffer) (load "romacs-buffer-switch" nil t))
  (require 'romacs-term)
  (require 'romacs-term-keep)
  (let* ((romacs-server-name (format "rk-unreachable-%d-%d" (emacs-pid) (random 100000)))
         (socket (romacs-keeper-socket))
         (romacs-keeper-enabled t)
         (romacs-keeper-use-systemd nil)
         (romacs-keeper-program (expand-file-name "no-such-keeper" temporary-file-directory))
         (failed (should-error (romacs-keeper-attach) :type 'romacs-keeper-unreachable)))
    (should (equal (error-message-string failed)
                   (format "Cannot attach to this session's keeper: %s, No keeper executable at %s"
                           socket romacs-keeper-program)))
    (should-not (romacs-keeper-attached-p))
    (should (eq romacs-term-open-function #'romacs-term-keep-open))
    (should-error (romacs-term "/bin/sh") :type 'romacs-keeper-unreachable)
    (should-not (get-buffer "*romacs-term*"))))

(defun romacs-keeper-test--await-death (pid)
  "Wait up to five seconds until process PID is gone or a zombie."
  (let ((tries 500))
    (while (and (> tries 0)
                (let ((state (alist-get 'state (process-attributes pid))))
                  (and state (not (equal state "Z")))))
      (setq tries (1- tries))
      (sleep-for 0.01))))

;; romacs#161: an attach tells each failure as itself.  The socket is the
;; one `romacs-keeper-socket' names in the session's runtime directory.  A
;; session attached already is told so, with the keeper's pid and socket.
;; An idle time that is no natural number is the caller's error, before
;; any attach.  A keeper that fails the session's settings (here, killed
;; between the attach and the configure) is named with the socket and the
;; cause, and leaves the session detached, so a retry attaches afresh.
(ert-deftest keeper-attach-tells-each-failure-as-itself ()
  (let* ((dir (make-temp-file "rk" t))
         (process-environment (cons (concat "XDG_RUNTIME_DIR=" dir) process-environment))
         (romacs-server-name "causes")
         (socket (romacs-keeper-socket))
         (romacs-keeper-use-systemd nil))
    (unwind-protect
        (progn
          (should (equal socket (expand-file-name "romacs/causes/keeper.sock" dir)))
          (let ((romacs-keeper-idle-seconds "sixty"))
            (should (eq (car (should-error (romacs-keeper-attach))) 'wrong-type-argument))
            (should-not (romacs-keeper-attached-p)))
          (let ((pid (plist-get (romacs-keeper-attach) :pid)))
            (should (equal (should-error (romacs-keeper-attach))
                           (list 'error (format "This session is attached to the keeper with pid %d at %s; detach first"
                                                pid socket))))
            (romacs-keeper-detach)
            (let* ((attach (symbol-function 'romacs-keeper--attach-socket))
                   (refused
                    (cl-letf (((symbol-function 'romacs-keeper--attach-socket)
                               (lambda (socket)
                                 (prog1 (funcall attach socket)
                                   (signal-process pid 'SIGKILL)
                                   (romacs-keeper-test--await-death pid)))))
                      (should-error (romacs-keeper-attach) :type 'romacs-keeper-unconfigured))))
              (should (string-prefix-p (format "The keeper refused this session's settings: %s, " socket)
                                       (error-message-string refused)))
              (should-not (romacs-keeper-attached-p))
              (should-not romacs-keeper-attachment)))
          (should (romacs-keeper-attach)))
      (ignore-errors (romacs-keeper-shutdown))
      (delete-directory dir t))))

(ert-deftest keeper-failed-reattach-releases-claim-for-retry-and-closes-spawned ()
  (require 'romacs-term)
  (require 'romacs-term-keep)
  (romacs-keeper-test--with
    ;; Case 1: failed reattachment releases the keeper claim so a retry can claim it.
    (let* ((row (romacs-keeper-spawn "terminal" romacs-term-keep-protocol-version '("/bin/sh" "-c" "sleep 30")
                                     :environment '("PATH=/usr/bin:/bin")
                                     :kept t))
           (handle (plist-get row :handle)))
      (unwind-protect
          (with-temp-buffer
            (romacs-keeper-release handle)
            (should-not (plist-get (romacs-keeper-test--row handle) :owner))
            (romacs-keeper-claim handle)
            (should (eql (plist-get (romacs-keeper-test--row handle) :owner) (emacs-pid)))
            (setq romacs-term-handle handle
                  romacs-term-keep--spawned nil
                  desktop-save-buffer #'romacs-term--desktop-save)
            (romacs-term-keep--on-attach-failed "handshake timed out")
            (should-not romacs-term-handle)
            (should-not desktop-save-buffer)
            (let ((after (romacs-keeper-test--row handle)))
              (should after)
              (should-not (plist-get after :owner))
              (should-not (plist-get after :owner-alive)))
            ;; Retrying claim succeeds without needing supersedes.
            (romacs-keeper-claim handle)
            (should (eql (plist-get (romacs-keeper-test--row handle) :owner) (emacs-pid))))
        (ignore-errors (romacs-keeper-close handle 9))))
    ;; Case 2: failed newly spawned terminal closes its handle.
    (let* ((row (romacs-keeper-spawn "terminal" romacs-term-keep-protocol-version '("/bin/sh" "-c" "sleep 30")
                                     :environment '("PATH=/usr/bin:/bin")))
           (handle (plist-get row :handle)))
      (with-temp-buffer
        (setq romacs-term-handle handle
              romacs-term-keep--spawned t
              desktop-save-buffer #'romacs-term--desktop-save)
        (romacs-term-keep--on-attach-failed "helper died")
        (should-not romacs-term-handle)
        (let ((deadline (+ (float-time) 5)))
          (while (and (romacs-keeper-test--row handle) (< (float-time) deadline))
            (sleep-for 0.05)))
        (should-not (romacs-keeper-test--row handle))))))

(ert-deftest keeper-old-protocol-blocks-reattach-claim-and-failed-release-retains-handle ()
  (require 'romacs-term)
  (require 'romacs-term-keep)
  (let ((romacs-keeper-enabled t))
    (romacs-keeper-test--with
      (should (>= (romacs-keeper-protocol-version) 2))
      ;; Spawn an ordinary UNKEPT terminal handle (matching `romacs-term-keep-open').
      (let* ((row (romacs-keeper-spawn "terminal" romacs-term-keep-protocol-version '("/bin/sh" "-c" "sleep 30")
                                       :environment '("PATH=/usr/bin:/bin")))
             (handle (plist-get row :handle))
             (incarnation (plist-get romacs-keeper-attachment :incarnation)))
        (unwind-protect
            (progn
              (should-not (plist-get (romacs-keeper-test--row handle) :kept))
              ;; Case 1: warm-restart preflight blocks when keeper stays on protocol v1.
              (with-temp-buffer
                (setq romacs-term-handle handle
                      romacs-term-session 1)
                (cl-letf (((symbol-function 'romacs--term-helper-version) (lambda (_s) romacs-term-keep-protocol-version))
                          ((symbol-function 'romacs-term--successor-versions)
                           (lambda () (cons romacs-term-keep-protocol-version romacs-term-keep-protocol-version)))
                          ((symbol-function 'romacs-keeper-protocol-version) (lambda () 1))
                          ((symbol-function 'romacs-keeper-upgrade) (lambda () nil)))
                  (let ((reason (romacs-term--restart-blocker)))
                    (should (stringp reason))
                    (should (string-match-p "protocol version 1" reason)))))
              ;; Case 2: if attached keeper stays at protocol v1 during restore,
              ;; reattach refuses before claiming AND preserves the unkept handle
              ;; across `romacs-keeper-close-orphans' so it can be reclaimed later.
              (romacs-keeper-release handle)
              (should-not (plist-get (romacs-keeper-test--row handle) :owner))
              (with-temp-buffer
                (cl-letf (((symbol-function 'romacs-keeper-protocol-version) (lambda () 1))
                          ((symbol-function 'romacs-keeper-upgrade) (lambda () nil)))
                  (romacs-term--reattach-1 (list :handle handle :incarnation incarnation :session 0)))
                (should-not romacs-term-handle)
                (should (string-match-p "protocol version 1" (buffer-string)))
                (should-not (plist-get (romacs-keeper-test--row handle) :owner))
                (should (plist-get (romacs-keeper-test--row handle) :kept)))
              ;; Run the exact warm-restart orphan sweep: refused terminal survives!
              (should (eql (romacs-keeper-close-orphans) 0))
              (let ((surviving (romacs-keeper-test--row handle)))
                (should surviving)
                (should (equal (plist-get surviving :status) '(running)))
                (should-not (plist-get surviving :owner)))
              ;; Reclaiming the temporarily protected unkept handle restores :kept to nil.
              (with-temp-buffer
                (cl-letf (((symbol-function 'romacs--term-adopt) (lambda (&rest _) 42))
                          ((symbol-function 'romacs-term--bound) #'ignore))
                  (romacs-term--claim-and-adopt handle (list :session 0)))
                (should-not (plist-get (romacs-keeper-test--row handle) :kept))
                (setq romacs-term-handle nil romacs-term-session nil))
              ;; Case 3: an explicitly kept terminal retains :kept t across reattachment.
              (let* ((kept-row (romacs-keeper-spawn "terminal" romacs-term-keep-protocol-version '("/bin/sh" "-c" "sleep 30")
                                                    :environment '("PATH=/usr/bin:/bin")
                                                    :kept t))
                     (kept-handle (plist-get kept-row :handle)))
                (unwind-protect
                    (progn
                      (romacs-keeper-release kept-handle)
                      (with-temp-buffer
                        (cl-letf (((symbol-function 'romacs--term-adopt) (lambda (&rest _) 43))
                                  ((symbol-function 'romacs-term--bound) #'ignore))
                          (romacs-term--claim-and-adopt kept-handle (list :session 0)))
                        (should (plist-get (romacs-keeper-test--row kept-handle) :kept))
                        (setq romacs-term-handle nil romacs-term-session nil)))
                  (ignore-errors (romacs-keeper-close kept-handle 9))))
              ;; Case 4: if keeper release errors during attach failure, retain handle
              ;; and desktop-save-buffer and report the cleanup failure.
              (romacs-keeper-claim handle)
              (with-temp-buffer
                (setq romacs-term-handle handle
                      romacs-term-keep--spawned nil
                      desktop-save-buffer #'romacs-term--desktop-save)
                (cl-letf (((symbol-function 'romacs-keeper-release)
                           (lambda (_h) (error "keeper refused release"))))
                  (romacs-term-keep--on-attach-failed "handshake timed out"))
                (should (eql romacs-term-handle handle))
                (should (eq desktop-save-buffer #'romacs-term--desktop-save))
                (should (string-match-p "keeper refused release" (buffer-string)))))
          (ignore-errors (romacs-keeper-close handle 9)))))
    ;; Case 5: protection recorded for handle 1 in keeper A must NOT clear :kept
    ;; on an explicitly kept handle 1 in a different keeper B.
    (let ((romacs-term-keep--protected nil))
      (romacs-keeper-test--with
        (let* ((row (romacs-keeper-spawn "terminal" romacs-term-keep-protocol-version '("/bin/sh" "-c" "sleep 30")
                                         :environment '("PATH=/usr/bin:/bin")))
               (handle (plist-get row :handle))
               (inc-a (plist-get romacs-keeper-attachment :incarnation)))
          (should (eql handle 1))
          (romacs-keeper-release handle)
          (with-temp-buffer
            (cl-letf (((symbol-function 'romacs-keeper-protocol-version) (lambda () 1))
                      ((symbol-function 'romacs-keeper-upgrade) (lambda () nil)))
              (romacs-term--reattach-1 (list :handle handle :incarnation inc-a :session 0))))
          (should (member (cons inc-a 1) romacs-term-keep--protected))))
      (romacs-keeper-test--with
        (let* ((row (romacs-keeper-spawn "terminal" romacs-term-keep-protocol-version '("/bin/sh" "-c" "sleep 30")
                                         :environment '("PATH=/usr/bin:/bin")
                                         :kept t))
               (handle (plist-get row :handle)))
          (unwind-protect
              (progn
                (should (eql handle 1))
                (romacs-keeper-release handle)
                (with-temp-buffer
                  (cl-letf (((symbol-function 'romacs--term-adopt) (lambda (&rest _) 44))
                            ((symbol-function 'romacs-term--bound) #'ignore))
                    (romacs-term--claim-and-adopt handle (list :session 0)))
                  (should (plist-get (romacs-keeper-test--row handle) :kept))
                  (setq romacs-term-handle nil romacs-term-session nil)))
            (ignore-errors (romacs-keeper-close handle 9))))))))

(ert-deftest keeper-planned-restart-leaves-terminal-adoption-to-the-image ()
  (require 'romacs-term-keep)
  (require 'romacs-checkpoint)
  (let ((calls 0) (warm-restart-last-report nil)
        (romacs-checkpoint--inhibit-recovery nil) (romacs-server-name nil))
    (cl-letf (((symbol-function 'romacs-term-adopt-orphans) (lambda () (cl-incf calls))))
      (let ((command-line-args '("romacs" "--restore" "session.image")))
        (romacs-term--adopt-saying-why)
        (should (zerop calls)))
      (let ((command-line-args '("romacs")))
        (romacs-term--adopt-saying-why)
        (should (= calls 1))))))

(ert-deftest keeper-restoring-a-terminal-requires-its-handle-and-incarnation ()
  (require 'romacs-term)
  (require 'romacs-term-keep)
  (require 'warm-restart)
  (let ((warm-restart-passive t) (warm-restart-activate-functions nil)
        (romacs-keeper-attachment '(:incarnation "a")))
    (with-temp-buffer
      (setq-local romacs-term-session 1 romacs-term-handle 1)
      (let ((name (buffer-name)))
        (dolist (misc '((:handle 2 :incarnation "a") (:handle 1 :incarnation "b")))
          (let ((other (romacs-term-desktop-restore nil name misc)))
            (should-not (eq (current-buffer) other))
            (kill-buffer other)))
        (should (eq (current-buffer)
                    (romacs-term-desktop-restore nil name '(:handle 1 :incarnation "a"))))))))

(provide (quote romacs-keeper-tests))
;;; romacs-keeper-tests.el ends here
