;;; romacs-term-compat-tests.el --- Tests for `term.el' retirement and `romacs-term' shims  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; Verifies `lisp/term.el' is retired (`(require 'term)' fails), cold autoloads
;; resolve `romacs-term-run-command' when a migrated caller invokes it, `term'
;; and `ansi-term' split command strings into fresh `romacs-term' buffers, the
;; exec wrapper strips `-i' and preserves exact argv with self-removal and
;; error/attach-failed/kill cleanup, and migrated callers work cleanly.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'em-term)
(require 'browse-url)
(require 'url-misc)
(require 'mm-decode)

(defvar romacs-term-open-function)

;; Exercise cold autoloading end-to-end by invoking a migrated caller before
;; `romacs-term-compat' is loaded.
(defconst romacs-term-compat-tests--cold-autoload-ok
  (and (not (featurep 'romacs-term-compat))
       (autoloadp (symbol-function 'romacs-term-run-command))
       (let ((captured nil))
         (cl-letf (((symbol-function 'romacs-select-buffer) #'switch-to-buffer)
                   ((symbol-function 'romacs--term-running-p) (lambda (_id) t))
                   ((symbol-function 'romacs--term-state) (lambda (_id) '(:running t)))
                   ((symbol-function 'romacs--term-close) #'ignore))
           (let ((romacs-term-open-function
                  (lambda (shell _dir) (setq captured shell) 1)))
             (let ((buf (url-do-terminal-emulator 'telnet "cold.example" "23" nil)))
               (unwind-protect
                   (and (featurep 'romacs-term-compat)
                        (buffer-live-p buf)
                        (stringp captured)
                        (file-exists-p captured))
                 (when (buffer-live-p buf)
                   (let ((kill-buffer-query-functions nil))
                     (kill-buffer buf)))))))))
  "Non-nil if invoking a migrated caller resolved `romacs-term-compat' cold.")

(require 'romacs-term-compat)
(require 'romacs-term-events)

(defmacro romacs-term-compat-tests--with-stub (calls &rest body)
  "Run BODY with `romacs-term-open-function' stubbed, recording calls in CALLS."
  (declare (indent 1))
  `(let* ((,calls nil)
          (next-id 100)
          (romacs-term-open-function
           (lambda (shell dir)
             (push (list :buffer (buffer-name) :shell shell :dir dir) ,calls)
             (setq next-id (1+ next-id))))
          (created nil))
     (cl-letf (((symbol-function 'romacs-select-buffer) #'switch-to-buffer)
               ((symbol-function 'romacs--term-running-p) (lambda (_id) t))
               ((symbol-function 'romacs--term-state) (lambda (_id) '(:running t)))
               ((symbol-function 'romacs--term-close) #'ignore))
       (unwind-protect
           (progn ,@body)
         (dolist (buf created)
           (when (buffer-live-p buf)
             (let ((kill-buffer-query-functions nil))
               (kill-buffer buf))))))))

(defun romacs-term-compat-tests--run-wrapper (script)
  "Execute wrapper SCRIPT with `-i' (as the helper does) and return output.
On Windows the wrapper is a POSIX shell script, so run it with `sh'."
  (with-temp-buffer
    (let* ((sh (and (eq system-type 'windows-nt)
                    (or (executable-find "sh") (executable-find "bash"))))
           (status (if sh
                       (call-process sh nil t nil script "-i")
                     (call-process script nil t nil "-i"))))
      (should (eql status 0))
      (buffer-string))))

(defun romacs-term-compat-tests--read-file (path)
  "Return the text contents of file PATH."
  (with-temp-buffer
    (insert-file-contents path)
    (buffer-string)))

(ert-deftest romacs-term-compat-term-feature-is-retired ()
  (should romacs-term-compat-tests--cold-autoload-ok)
  (should-error (require 'term) :type 'file-missing)
  (should-not (featurep 'term))
  (should-not (fboundp 'term-mode))
  (should-not (fboundp 'make-term))
  (should-not (fboundp 'serial-term))
  (should (get 'term 'byte-obsolete-info))
  (should (get 'ansi-term 'byte-obsolete-info)))

(ert-deftest romacs-term-compat-term-and-ansi-term-split-args-and-allocate-fresh ()
  (let ((temp-dir (file-name-as-directory (make-temp-file "romacs-term-cwd-" t))))
    (unwind-protect
        (romacs-term-compat-tests--with-stub calls
          (let ((default-directory temp-dir)
                (plain (get-buffer-create "*custom*")))
            (push plain created)
            (let* ((buf1 (with-no-warnings (term "/bin/sh -c 'printf ok'")))
                   (script1 (plist-get (car calls) :shell)))
              (push buf1 created)
              (should (eq (buffer-local-value 'major-mode buf1) 'romacs-term-mode))
              (should (equal (plist-get (car calls) :dir) temp-dir))
              (should (equal (romacs-term-compat-tests--run-wrapper script1) "ok"))
              (should-not (file-exists-p script1)))
            ;; Non-terminal `*custom*' must stay intact; `ansi-term' allocates a unique name.
            (let* ((buf2 (with-no-warnings (ansi-term "/bin/sh -c 'printf hi'" "custom")))
                   (script2 (plist-get (car calls) :shell)))
              (push buf2 created)
              (should (buffer-live-p plain))
              (should-not (eq buf2 plain))
              (should (string-prefix-p "*custom*<" (buffer-name buf2)))
              (should (eq (buffer-local-value 'major-mode buf2) 'romacs-term-mode))
              (should (equal (romacs-term-compat-tests--run-wrapper script2) "hi"))
              (should-not (file-exists-p script2)))
            (let* ((buf3 (with-no-warnings (ansi-term "/bin/sh" "*already*"))))
              (push buf3 created)
              (should (equal (buffer-name buf3) "*already*")))))
      (ignore-errors (delete-directory temp-dir t)))))

(ert-deftest romacs-term-compat-wrapper-strips-i-quotes-argv-and-self-removes ()
  (let ((probe (make-temp-file "romacs-term-probe-"))
        (temp-dir (file-name-as-directory (make-temp-file "romacs-term-cwd-" t))))
    (unwind-protect
        (progn
          (with-temp-file probe
            (insert "#!/bin/sh\nprintf 'argc=%d\\n' \"$#\"\nfor a in \"$@\"; do printf '[%s]\\n' \"$a\"; done\n"))
          (set-file-modes probe #o700)
          (romacs-term-compat-tests--with-stub calls
            (let* ((default-directory temp-dir)
                   (b0 (romacs-term-run-command "*zero*" probe))
                   (s0 (plist-get (car calls) :shell)))
              (push b0 created)
              (should (file-exists-p s0))
              ;; Windows has no executable mode bit: the private wrapper is 0600.
              (should (equal (logand (file-modes s0) #o700)
                             (if (eq system-type 'windows-nt) #o600 #o700)))
              (should (equal (romacs-term-compat-tests--run-wrapper s0) "argc=0\n"))
              (should-not (file-exists-p s0)))
            (let* ((default-directory temp-dir)
                   (b1 (romacs-term-run-command "*args*" probe "hello world" "a'b" "$HOME"))
                   (s1 (plist-get (car calls) :shell)))
              (push b1 created)
              (should (equal (romacs-term-compat-tests--run-wrapper s1)
                             "argc=3\n[hello world]\n[a'b]\n[$HOME]\n"))
              (should-not (file-exists-p s1)))))
      (ignore-errors (delete-file probe))
      (ignore-errors (delete-directory temp-dir t)))))

(ert-deftest romacs-term-compat-wrapper-cleans-up-on-errors-attach-failure-and-kill ()
  (let ((temp-dir (make-temp-file "romacs-term-cleanup-" t)))
    (unwind-protect
        (let ((temporary-file-directory temp-dir))
          ;; Creation-time quoting error must not leave a temp script behind.
          (should-error (romacs-term-run-command "*bad*" "/bin/echo" 123))
          (should-not (directory-files temp-dir nil "^romacs-term-cmd-"))
          ;; Spawn failure must remove the created script.
          (let ((captured nil))
            (cl-letf (((symbol-function 'romacs-select-buffer) #'switch-to-buffer))
              (let ((romacs-term-open-function
                     (lambda (shell _dir)
                       (setq captured shell)
                       (error "spawn boom"))))
                (let ((err (should-error (romacs-term-run-command "*fail*" "/bin/echo" "arg"))))
                  (should (equal (cadr err) "spawn boom")))
                (should (stringp captured))
                (should-not (file-exists-p captured)))))
          ;; Async attach failure must remove the script while the buffer stays live.
          (romacs-term-compat-tests--with-stub calls
            (let* ((buf (romacs-term-run-command "*attach-fail*" "/bin/echo" "x"))
                   (script (plist-get (car calls) :shell)))
              (push buf created)
              (should (file-exists-p script))
              (romacs-term--apply-event buf '(:attach-failed "handshake failed"))
              (should (buffer-live-p buf))
              (should-not (file-exists-p script))))
          ;; Killing a buffer before its script runs must remove the script too.
          (romacs-term-compat-tests--with-stub calls
            (let* ((buf (romacs-term-run-command "*unrun*" "/bin/echo" "x"))
                   (script (plist-get (car calls) :shell)))
              (should (file-exists-p script))
              (let ((kill-buffer-query-functions nil))
                (kill-buffer buf))
              (should-not (file-exists-p script)))))
      (ignore-errors (delete-directory temp-dir t)))))

(ert-deftest romacs-term-compat-migrated-callers-dispatch-and-preserve-buffer ()
  (should (equal (default-value 'eshell-term-name) "xterm-256color"))
  (should-not (featurep 'term))
  (let ((temp-dir (file-name-as-directory (make-temp-file "romacs-term-cwd-" t))))
    (unwind-protect
        (romacs-term-compat-tests--with-stub calls
          (let ((default-directory temp-dir))
      ;; `eshell-exec-visual' must keep Eshell as current buffer and return nil.
      (with-temp-buffer
        (let ((eshell-buf (current-buffer)))
          (cl-letf (((symbol-function 'eshell-find-interpreter)
                     (lambda (file _args) (list file))))
            (should-not (eshell-exec-visual "/bin/echo" "foo.txt"))
            (should (eq (current-buffer) eshell-buf))
            (let ((vbuf (get-buffer "*echo*")))
              (push vbuf created)
              (should (buffer-live-p vbuf))
              (should (eq (buffer-local-value 'major-mode vbuf) 'romacs-term-mode))
              (should (eq (buffer-local-value 'eshell-parent-buffer vbuf) eshell-buf))
              (let ((script (plist-get (car calls) :shell)))
                (should (equal (romacs-term-compat-tests--run-wrapper script) "foo.txt\n")))))))
      ;; `url-do-terminal-emulator' preserves program and host/port args.
      (let* ((b1 (url-do-terminal-emulator 'telnet "example.com" "23" "alice"))
             (s1 (plist-get (car calls) :shell)))
        (push b1 created)
        (should (equal (buffer-name b1) "*alice@example.com*"))
        (should (eq (buffer-local-value 'major-mode b1) 'romacs-term-mode))
        (should (string-match-p "exec .*telnet\\(?:\\.exe\\)? example\\.com 23\n\\'"
                                (romacs-term-compat-tests--read-file s1))))
      ;; `browse-url-text-emacs' preserves browser, extra args, and URL.
      (let ((browse-url-text-browser "lynx")
            (browse-url-text-emacs-args '("-dump" "-nolist")))
        (let* ((b2 (browse-url-text-emacs "https://example.com/a?b=1"))
               (s2 (plist-get (car calls) :shell)))
          (push b2 created)
          (should (equal (buffer-name b2) "*lynx*"))
          (should (eq (buffer-local-value 'major-mode b2) 'romacs-term-mode))
          (should (string-suffix-p
                   (concat " " (mapconcat (lambda (arg) (shell-quote-argument arg t))
                                          '("-dump" "-nolist" "https://example.com/a?b=1")
                                          " ")
                           "\n")
                   (romacs-term-compat-tests--read-file s2)))))))
      (ignore-errors (delete-directory temp-dir t)))))

(ert-deftest romacs-term-compat-mm-display-external-needsterm-in-batch ()
  ;; In non-GUI batch (`window-system' nil), `mm-display-external' with
  ;; `needsterm' must fail cleanly, delete its temp file, and register nothing.
  (let ((temp-dir (make-temp-file "romacs-mm-test-" t))
        (mm-temp-files-to-be-deleted nil)
        (window-system nil))
    (unwind-protect
        (let ((mm-tmp-directory temp-dir))
          (cl-letf (((symbol-function 'mailcap-mime-info)
                     (lambda (_type &optional _request)
                       '(("viewer" . "cat %s") ("needsterm" . "")))))
            (with-temp-buffer
              (insert "payload")
              (let ((handle (list (current-buffer) '("text/plain") nil nil nil nil nil nil)))
                (should-error
                 (mm-display-external handle "cat %s")
                 :type 'user-error)
                (should-not mm-temp-files-to-be-deleted)
                (should-not (mm-handle-undisplayer handle))
                (should-not (directory-files temp-dir nil "^emm\\."))))))
      (ignore-errors (delete-directory temp-dir t)))))

(ert-deftest romacs-term-mode-menu-keeps-control-keys-available ()
  (require 'romacs-mode-menu)
  (with-temp-buffer
    (romacs-term-mode)
    (use-local-map romacs-term--alternate)
    (let (menu)
      (cl-letf (((symbol-function 'keymap-popup) (lambda (map) (setq menu map))))
        (romacs-mode-menu)
        (should (eq menu romacs-term-mode-map))
        (should (equal (keymap-popup--meta menu 'exit-key) "C-g"))
        (should (eq (keymap-lookup menu "C-q") #'romacs-term-send-next-key))))))

(provide 'romacs-term-compat-tests)

;;; romacs-term-compat-tests.el ends here
