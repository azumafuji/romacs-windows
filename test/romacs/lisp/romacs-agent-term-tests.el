;;; romacs-agent-term-tests.el --- Tests for agent-native terminal MCP tools -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; Tests `romacs-agent-term' and `romacs-agent-term-wait': MCP registration,
;; `term_list', `term_open' (focus: false), `term_read' (all 4 sources),
;; `term_send' (atomic key validation before write + bracketed paste),
;; `term_run' (`require_prompt' guard), and non-blocking deferred `term_wait'
;; (immediate match, output match, `until_status', `until_command_done',
;; timeout cleanup, and buffer-kill cleanup).

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'romacs-agent-term)

(defun romacs-agent-term-tests--make-term (name session &optional text)
  "Create a fake terminal buffer NAME owning SESSION with optional TEXT."
  (let ((buf (generate-new-buffer name)))
    (with-current-buffer buf
      (romacs-term-mode)
      (setq-local romacs-term-session session)
      (setq-local default-directory "/tmp/")
      (when text
        (let ((inhibit-read-only t))
          (insert text))))
    buf))

(defun romacs-agent-term-tests--kill (buffers)
  "Kill BUFFERS quietly without terminal confirmation prompts."
  (let ((romacs-term--closing t))
    (dolist (b buffers)
      (when (buffer-live-p b)
        (with-current-buffer b
          (setq-local kill-buffer-query-functions nil)
          (setq-local romacs-term-session nil))
        (kill-buffer b)))))

(ert-deftest romacs-agent-term-tools-registered-and-grouped ()
  "All six `term_*' tools are registered and grouped under `terminals:'."
  (dolist (name '("term_list" "term_open" "term_read" "term_send" "term_run" "term_wait"))
    (should (assoc name romacs-mcp-tools)))
  (let ((help (romacs-mcp--help nil)))
    (should (string-match-p "^terminals:\n" help))
    (should (string-match-p "^  term_wait  " help)))
  (should (string-search "term_*" romacs-mcp-instructions))
  (should (< (length romacs-mcp-instructions) 800)))

(ert-deftest romacs-agent-term-list-returns-structured-fields ()
  "`term_list' exposes all required fields including status, attention and focus."
  (let ((buf (romacs-agent-term-tests--make-term "*agent-term-list*" 701)))
    (unwind-protect
        (cl-letf (((symbol-function 'romacs--term-running-p) (lambda (_s) t))
                  ((symbol-function 'romacs--term-state)
                   (lambda (_s)
                     '(:running t :shell-foreground t :alternate nil :cwd "/tmp/" :title "zsh")))
                  ((symbol-function 'romacs--term-close) #'ignore))
          (with-current-buffer buf
            (setq romacs-agent-term--size '(100 . 30)
                  romacs-term-program-status '(:state working :message "building" :progress 60 :app "cargo" :id "1" :updated 1.0)
                  romacs-term-progress '(:state normal :percent 60)
                  romacs-term-last-exit-code 0
                  romacs-term-attention-state 'working))
          (set-window-buffer (selected-window) buf)
          (let* ((items (append (romacs-agent-term--list (romacs-mcp--object)) nil))
                 (mine (cl-find (buffer-name buf) items :key (lambda (o) (gethash "buffer" o)) :test #'equal)))
            (should mine)
            (should (eql (gethash "session" mine) 701))
            (should (equal (gethash "cwd" mine) "/tmp/"))
            (should (equal (gethash "title" mine) "zsh"))
            (should (eq (gethash "running" mine) t))
            (should (eq (gethash "shell_foreground" mine) t))
            (should (eq (gethash "alternate_screen" mine) :false))
            (should (integerp (gethash "cols" mine)))
            (should (integerp (gethash "rows" mine)))
            (should (equal (gethash "attention_state" mine) "working"))
            (should (equal (gethash "state" (gethash "status" mine)) "working"))
            (should (eql (gethash "percent" (gethash "progress" mine)) 60))
            (should (eql (gethash "last_exit_code" mine) 0))
            (should (eq (gethash "focused" mine) t))))
      (romacs-agent-term-tests--kill (list buf)))))

(ert-deftest romacs-agent-term-open-preserves-focus-by-default ()
  "`term_open' keeps focus unchanged and launches `command' via wrapper script."
  (let* ((cwd (file-name-as-directory (make-temp-file "romacs-term-cwd-" t)))
         (other (generate-new-buffer "*agent-term-stay*"))
         (sent nil)
         (created-args nil)
         (script-contents nil)
         (opened-buf nil))
    (set-window-buffer (selected-window) other)
    (unwind-protect
        (cl-letf (((symbol-function 'romacs--term-create)
                   (lambda (shell dir &optional cols rows)
                     (setq created-args (list shell dir cols rows))
                     (when (file-exists-p shell)
                       (setq script-contents (with-temp-buffer
                                               (insert-file-contents shell)
                                               (buffer-string))))
                     777))
                  ((symbol-function 'romacs--term-running-p) (lambda (_s) t))
                  ((symbol-function 'romacs--term-state) (lambda (_s) '(:running t :following t)))
                  ((symbol-function 'romacs--term-send) (lambda (s bytes) (push (cons s bytes) sent)))
                  ((symbol-function 'romacs--term-close) #'ignore))
          (let ((res (romacs-agent-term--open
                      (romacs-mcp--object "name" "*agent-bg-term*" "cwd" cwd
                                          "shell" "/bin/sh" "command" "echo hi" "cols" 90 "rows" 25))))
            (setq opened-buf (get-buffer (gethash "buffer" res)))
            (should (buffer-live-p opened-buf))
            ;; Focus did NOT leave `other'.
            (should (eq (window-buffer (selected-window)) other))
            (should (eq (gethash "focused" res) :false))
            (should (eql (gethash "session" res) 777))
            (should (eq (gethash "running" res) t))
            ;; Launched via wrapper script (no racing `romacs--term-send').
            (should-not sent)
            (should (equal (cdr created-args) (list cwd 90 25)))
            (should (stringp script-contents))
            ;; A script for /bin/sh, so its arguments are quoted POSIXly.
            (should (string-search
                     (mapconcat (lambda (arg) (shell-quote-argument arg t)) '("/bin/sh" "-c" "echo hi") " ")
                     script-contents))))
      (romacs-agent-term-tests--kill (list other opened-buf))
      (delete-directory cwd t)
      (when (and created-args (stringp (car created-args)))
        (should-not (file-exists-p (car created-args)))))))

(ert-deftest romacs-agent-term-open-rejects-remote-cwd ()
  "`term_open' rejects remote `cwd' or remote `default-directory' before touching disk."
  (let ((probed nil)
        (created nil))
    (cl-letf (((symbol-function 'file-remote-p)
               (lambda (f &rest _) (and (stringp f) (string-prefix-p "/ssh:" f) "/ssh:host:")))
              ((symbol-function 'file-directory-p)
               (lambda (f) (push f probed) t))
              ((symbol-function 'romacs--term-create)
               (lambda (&rest _) (setq created t) 1)))
      (should-error
       (romacs-agent-term--open (romacs-mcp--object "cwd" "/ssh:host:/work"))
       :type 'user-error)
      (let ((default-directory "/ssh:host:/work/"))
        (should-error
         (romacs-agent-term--open (romacs-mcp--object))
         :type 'user-error))
      (should-not probed)
      (should-not created))))

(ert-deftest romacs-agent-term-read-all-four-sources ()
  "`term_read' supports visible, recent, recent-unwrapped, and last-output."
  (let ((buf (romacs-agent-term-tests--make-term "*agent-term-read*" 702)))
    (unwind-protect
        (progn
          (with-current-buffer buf
            (let ((inhibit-read-only t))
              (insert "line1\n"
                      "soft-part1" (propertize "\n" 'romacs-term-soft-wrap t) "soft-part2\n"
                      "screen-top\n"
                      "out-a\nout-b\n")))
          (let* ((screen-pos (with-current-buffer buf
                               (goto-char (point-min))
                               (search-forward "screen-top")
                               (line-beginning-position)))
                 (out-start (with-current-buffer buf
                              (goto-char (point-min))
                              (search-forward "out-a")
                              (line-beginning-position)))
                 (out-end (with-current-buffer buf (point-max)))
                 (marks (list (list 1 1 out-start out-end 0))))
            (cl-letf (((symbol-function 'romacs--term-running-p) (lambda (_s) t))
                      ((symbol-function 'romacs--term-state)
                       (lambda (_s) (list :running t :screen-start screen-pos :cursor (with-current-buffer buf (point-max)))))
                      ((symbol-function 'romacs--term-marks) (lambda (_s) marks))
                      ((symbol-function 'romacs--term-close) #'ignore))
              ;; visible
              (let ((vis (romacs-agent-term--read
                          (romacs-mcp--object "buffer" (buffer-name buf) "source" "visible"))))
                (should (equal (gethash "text" vis) "screen-top\nout-a\nout-b\n"))
                (should (equal (gethash "source" vis) "visible")))
              ;; recent (preserves raw lines, respects `lines' limit)
              (let ((rec (romacs-agent-term--read
                          (romacs-mcp--object "session" 702 "source" "recent" "lines" 2))))
                (should (equal (gethash "text" rec) "out-a\nout-b"))
                (should (eql (gethash "lines" rec) 2)))
              ;; recent-unwrapped joins `romacs-term-soft-wrap' rows
              (let ((unw (romacs-agent-term--read
                          (romacs-mcp--object "buffer" (buffer-name buf) "source" "recent-unwrapped" "lines" 10))))
                (should (string-search "soft-part1soft-part2" (gethash "text" unw))))
              ;; last-output with OSC 133 marks
              (let ((out (romacs-agent-term--read
                          (romacs-mcp--object "buffer" (buffer-name buf) "source" "last-output"))))
                (should (equal (gethash "text" out) "out-a\nout-b\n"))
                (should-not (gethash "note" out)))
              ;; last-output without marks returns structured note
              (setq marks nil)
              (let ((empty (romacs-agent-term--read
                            (romacs-mcp--object "buffer" (buffer-name buf) "source" "last-output"))))
                (should (equal (gethash "text" empty) ""))
                (should (stringp (gethash "note" empty)))))))
      (romacs-agent-term-tests--kill (list buf)))))

(ert-deftest romacs-agent-term-send-validates-keys-before-write-and-pastes ()
  "`term_send' validates all keys before any write and honors bracketed paste."
  (let ((buf (romacs-agent-term-tests--make-term "*agent-term-send*" 703))
        (sent nil)
        (bracketed t)
        (running t))
    (unwind-protect
        (cl-letf (((symbol-function 'romacs--term-running-p) (lambda (_s) running))
                  ((symbol-function 'romacs--term-state)
                   (lambda (_s) (list :running running :bracketed-paste bracketed
                                      :application-cursor nil :kitty-flags 0)))
                  ((symbol-function 'romacs--term-send) (lambda (_s bytes) (push bytes sent)))
                  ((symbol-function 'romacs--term-close) #'ignore))
          ;; Invalid second key rejects BEFORE sending text or first key.
          (should-error
           (romacs-agent-term--send
            (romacs-mcp--object "buffer" (buffer-name buf) "text" "hello"
                                "keys" ["RET" "not-a-valid-key"]))
           :type 'user-error)
          (should-not sent)
          ;; Valid logical keys (Emacs & Herdr aliases) + bracketed multiline paste.
          (let ((res (romacs-agent-term--send
                      (romacs-mcp--object "buffer" (buffer-name buf)
                                          "text" "line1\nline2"
                                          "keys" ["ctrl+c" "esc" "RET"]))))
            (should (eq (gethash "sent_text" res) t))
            (should (eql (gethash "sent_keys" res) 3))
            (should (eq (gethash "bracketed_paste" res) t))
            (should (equal (nreverse sent)
                           (list "\e[200~line1\nline2\e[201~" "\C-c" "\e" "\r"))))
          ;; Without bracketed paste, multiline paste converts newlines to CR.
          (setq sent nil bracketed nil)
          (romacs-agent-term--send
           (romacs-mcp--object "buffer" (buffer-name buf) "text" "a\nb" "paste" t))
          (should (equal sent '("a\rb")))
          ;; Exited terminal is rejected before any write.
          (setq sent nil running nil)
          (should-error
           (romacs-agent-term--send (romacs-mcp--object "buffer" (buffer-name buf) "text" "x"))
           :type 'user-error)
          (should-not sent))
      (romacs-agent-term-tests--kill (list buf)))))

(ert-deftest romacs-agent-term-run-respects-require-prompt ()
  "`term_run' refuses non-shell foreground by default, allows with `require_prompt: false'."
  (let ((buf (romacs-agent-term-tests--make-term "*agent-term-run*" 704))
        (sent nil)
        (shell-fg nil))
    (unwind-protect
        (cl-letf (((symbol-function 'romacs--term-running-p) (lambda (_s) t))
                  ((symbol-function 'romacs--term-state)
                   (lambda (_s) (list :running t :shell-foreground shell-fg :alternate nil :bracketed-paste nil)))
                  ((symbol-function 'romacs--term-send) (lambda (_s bytes) (push bytes sent)))
                  ((symbol-function 'romacs--term-close) #'ignore))
          ;; Default `require_prompt: true' blocks when TUI/subcommand is foreground.
          (should-error
           (romacs-agent-term--run (romacs-mcp--object "buffer" (buffer-name buf) "command" "ls"))
           :type 'user-error)
          (should-not sent)
          ;; Explicit `require_prompt: false' sends anyway.
          (let ((res (romacs-agent-term--run
                      (romacs-mcp--object "buffer" (buffer-name buf) "command" "ls" "require_prompt" :false))))
            (should (eq (gethash "sent" res) t))
            (should (equal sent '("ls\r"))))
          ;; When shell is foreground, default succeeds atomically.
          (setq sent nil shell-fg t)
          (let ((res (romacs-agent-term--run
                      (romacs-mcp--object "buffer" (buffer-name buf) "command" "pwd"))))
            (should (eq (gethash "shell_foreground" res) t))
            (should (equal sent '("pwd\r")))))
      (romacs-agent-term-tests--kill (list buf)))))

(ert-deftest romacs-agent-term-wait-immediate-and-deferred-output ()
  "`term_wait' matches immediately when present, else defers on output hook and cleans up."
  (let ((buf (romacs-agent-term-tests--make-term "*agent-term-wait-out*" 705 "booting...\n"))
        (romacs-agent-term--watches nil)
        (romacs-term-output-hook nil)
        (wakes 0))
    (unwind-protect
        (cl-letf (((symbol-function 'romacs--term-running-p) (lambda (_s) t))
                  ((symbol-function 'romacs--term-state) (lambda (_s) '(:running t)))
                  ((symbol-function 'romacs--term-close) #'ignore)
                  ((symbol-function 'romacs-mcp-deferred-wake) (lambda () (setq wakes (1+ wakes)))))
          ;; Immediate substring match returns JSON directly with zero hooks installed.
          (let ((imm (romacs-agent-term--wait
                      (romacs-mcp--object "buffer" (buffer-name buf) "match" "booting"))))
            (should (hash-table-p imm))
            (should (eq (gethash "matched" imm) t))
            (should (equal (gethash "reason" imm) "match"))
            (should-not romacs-agent-term--watches)
            (should-not romacs-term-output-hook))
          ;; Deferred regex match installs output hook, wakes on output event, cleans up.
          (let ((deferred (romacs-agent-term--wait
                           (romacs-mcp--object "buffer" (buffer-name buf)
                                               "regex" "READY [0-9]+" "timeout_ms" 5000))))
            (should (eq (car deferred) 'romacs-mcp--deferred))
            (should (memq #'romacs-agent-term-wait--on-output romacs-term-output-hook))
            (let ((poll (nth 1 deferred)))
              (should-not (funcall poll))
              (with-current-buffer buf
                (let ((inhibit-read-only t))
                  (goto-char (point-max))
                  (insert "READY 42\n")))
              (romacs-term--apply-event buf '(:output t))
              (should (= wakes 1))
              (let ((done (funcall poll)))
                (should (consp done))
                (should (eq (gethash "matched" (car done)) t))
                (should (equal (gethash "reason" (car done)) "regex"))
                (should (string-search "READY 42" (gethash "text" (car done))))
                ;; Cleanup ran: no watches or output hook remain.
                (should-not romacs-agent-term--watches)
                (should-not romacs-term-output-hook)))))
      (romacs-agent-term-tests--kill (list buf)))))

(ert-deftest romacs-agent-term-wait-status-and-command-done ()
  "`term_wait' wakes on `until_status' and next `until_command_done' with exit & output."
  (let ((buf (romacs-agent-term-tests--make-term "*agent-term-wait-ev*" 706 "$ make\nok\n"))
        (romacs-agent-term--watches nil)
        (romacs-term-output-hook nil)
        (romacs-term-attention-notify nil)
        (marks '((1 3 8 11 0))))
    (unwind-protect
        (cl-letf (((symbol-function 'romacs--term-running-p) (lambda (_s) t))
                  ((symbol-function 'romacs--term-state) (lambda (_s) '(:running t)))
                  ((symbol-function 'romacs--term-marks) (lambda (_s) marks))
                  ((symbol-function 'romacs--term-close) #'ignore)
                  ((symbol-function 'romacs-mcp-deferred-wake) #'ignore))
          ;; Invalid `until_status' rejected upfront.
          (should-error
           (romacs-agent-term--wait
            (romacs-mcp--object "buffer" (buffer-name buf) "until_status" ["bogus"]))
           :type 'user-error)
          ;; `until_status' waits through `working', wakes on `blocked'.
          (romacs-term--apply-event buf '(:status (:state working)))
          (let* ((def (romacs-agent-term--wait
                       (romacs-mcp--object "buffer" (buffer-name buf)
                                           "until_status" ["blocked" "done"])))
                 (poll (nth 1 def)))
            (should (eq (car def) 'romacs-mcp--deferred))
            (should-not (funcall poll))
            (romacs-term--apply-event buf '(:status (:state blocked :message "Approve?")))
            (let ((done (funcall poll)))
              (should (consp done))
              (should (equal (gethash "reason" (car done)) "status"))
              (should (equal (gethash "matched_state" (car done)) "blocked"))))
          ;; `until_command_done' waits for the NEXT OSC 133;D even if old exit exists.
          (with-current-buffer buf (setq romacs-term-last-exit-code 0))
          (let* ((def (romacs-agent-term--wait
                       (romacs-mcp--object "buffer" (buffer-name buf) "until_command_done" t)))
                 (poll (nth 1 def)))
            (should (eq (car def) 'romacs-mcp--deferred))
            (should-not (funcall poll))
            (romacs-term--apply-event buf '(:completions (7)))
            (let ((done (funcall poll)))
              (should (consp done))
              (should (eq (gethash "matched" (car done)) t))
              (should (equal (gethash "reason" (car done)) "command_done"))
              (should (eql (gethash "exit_code" (car done)) 7))
              (should (equal (gethash "last_output" (car done)) "ok\n"))
              (should-not romacs-agent-term--watches)
              (should-not romacs-term-output-hook))))
      (romacs-agent-term-tests--kill (list buf)))))

(ert-deftest romacs-agent-term-wait-timeout-and-kill-cleanup ()
  "`term_wait' cleans up all hooks on timeout and on watched buffer kill."
  (let ((buf (romacs-agent-term-tests--make-term "*agent-term-wait-clean*" 707))
        (romacs-agent-term--watches nil)
        (romacs-term-output-hook nil)
        (now 1000.0))
    (unwind-protect
        (cl-letf (((symbol-function 'romacs--term-running-p) (lambda (_s) t))
                  ((symbol-function 'romacs--term-state) (lambda (_s) '(:running t)))
                  ((symbol-function 'romacs--term-close) #'ignore)
                  ((symbol-function 'float-time) (lambda (&optional _) now))
                  ((symbol-function 'romacs-mcp-deferred-wake) #'ignore))
          ;; Timeout path cleans up hooks and returns `timed_out: t'.
          (let* ((def (romacs-agent-term--wait
                       (romacs-mcp--object "buffer" (buffer-name buf)
                                           "match" "never" "timeout_ms" 1000)))
                 (poll (nth 1 def)))
            (should (eq (car def) 'romacs-mcp--deferred))
            (should-not (funcall poll))
            (setq now 1002.0)
            (let ((done (funcall poll)))
              (should (consp done))
              (should (eq (gethash "matched" (car done)) :false))
              (should (eq (gethash "timed_out" (car done)) t))
              (should (equal (gethash "reason" (car done)) "timeout"))
              (should-not romacs-agent-term--watches)
              (should-not romacs-term-output-hook)
              (should-not (memq #'romacs-agent-term-wait--on-kill-buffer
                                (buffer-local-value 'kill-buffer-hook buf)))))
          ;; Buffer-kill path wakes and cleans up hooks even with buffer-local kill-buffer-hook.
          (with-current-buffer buf
            (setq-local kill-buffer-hook '(romacs-term--close)))
          (let* ((def (romacs-agent-term--wait
                       (romacs-mcp--object "buffer" (buffer-name buf) "match" "never")))
                 (poll (nth 1 def)))
            (should (eq (car def) 'romacs-mcp--deferred))
            (romacs-agent-term-tests--kill (list buf))
            (let ((done (funcall poll)))
              (should (consp done))
              (should (eq (gethash "matched" (car done)) :false))
              (should (equal (gethash "reason" (car done)) "killed"))
              (should-not romacs-agent-term--watches)
              (should-not romacs-term-output-hook))))
      (romacs-agent-term-tests--kill (list buf)))))

(ert-deftest romacs-agent-term-wait-until-exit-and-validation ()
  "`term_wait' supports `until_exit' and validates arguments before deferring."
  (let ((buf (romacs-agent-term-tests--make-term "*agent-term-wait-exit*" 708))
        (romacs-agent-term--watches nil)
        (romacs-term-output-hook nil)
        (running t))
    (unwind-protect
        (cl-letf (((symbol-function 'romacs--term-running-p) (lambda (_s) running))
                  ((symbol-function 'romacs--term-state) (lambda (_s) (list :running running)))
                  ((symbol-function 'romacs--term-close) #'ignore)
                  ((symbol-function 'romacs-mcp-deferred-wake) #'ignore))
          ;; Validation errors before deferring.
          (should-error (romacs-agent-term--wait (romacs-mcp--object "buffer" (buffer-name buf))) :type 'user-error)
          (should-error (romacs-agent-term--wait
                         (romacs-mcp--object "buffer" (buffer-name buf) "match" "a" "regex" "b"))
                        :type 'user-error)
          (should-error (romacs-agent-term--wait
                         (romacs-mcp--object "buffer" (buffer-name buf) "regex" "[unclosed"))
                        :type 'user-error)
          (should-error (romacs-agent-term--wait
                         (romacs-mcp--object "buffer" (buffer-name buf) "until_exit" t "timeout_ms" 0))
                        :type 'user-error)
          ;; Deferred `until_exit' wakes and matches when session closes / stops running.
          (let* ((def (romacs-agent-term--wait
                       (romacs-mcp--object "buffer" (buffer-name buf) "until_exit" t)))
                 (poll (nth 1 def)))
            (should (eq (car def) 'romacs-mcp--deferred))
            (should-not (funcall poll))
            (setq running nil)
            (with-current-buffer buf (run-hooks 'romacs-term-close-hook))
            (let ((done (funcall poll)))
              (should (consp done))
              (should (eq (gethash "matched" (car done)) t))
              (should (equal (gethash "reason" (car done)) "exit"))
              (should-not romacs-agent-term--watches)
              (should-not romacs-term-output-hook))))
      (romacs-agent-term-tests--kill (list buf)))))

(ert-deftest romacs-agent-term-run-rejects-osc133-non-empty-prompt ()
  "`term_run' refuses active OSC 133 command or non-empty typed input at prompt."
  (let ((buf (romacs-agent-term-tests--make-term "*agent-term-osc133*" 709 "$ git st"))
        (sent nil)
        (marks nil))
    (unwind-protect
        (cl-letf (((symbol-function 'romacs--term-running-p) (lambda (_s) t))
                  ((symbol-function 'romacs--term-state)
                   (lambda (_s) '(:running t :shell-foreground t :alternate nil :bracketed-paste nil)))
                  ((symbol-function 'romacs--term-marks) (lambda (_s) marks))
                  ((symbol-function 'romacs--term-send) (lambda (_s bytes) (push bytes sent)))
                  ((symbol-function 'romacs--term-close) #'ignore))
          ;; Active command (`OUTPUT' non-nil) refused.
          (setq marks '((1 3 5 nil nil)))
          (should-error (romacs-agent-term--run (romacs-mcp--object "buffer" (buffer-name buf) "command" "ls"))
                        :type 'user-error)
          (should-not sent)
          ;; Prompt (`OUTPUT' nil) with non-whitespace input after `INPUT' (pos 3) refused.
          (setq marks '((1 3 nil nil nil)))
          (should-error (romacs-agent-term--run (romacs-mcp--object "buffer" (buffer-name buf) "command" "ls"))
                        :type 'user-error)
          (should-not sent)
          ;; Empty prompt (whitespace-only after `INPUT') succeeds.
          (with-current-buffer buf
            (let ((inhibit-read-only t))
              (erase-buffer)
              (insert "$   \n")))
          (let ((res (romacs-agent-term--run (romacs-mcp--object "buffer" (buffer-name buf) "command" "ls"))))
            (should (eq (gethash "sent" res) t))
            (should (equal sent '("ls\r")))))
      (romacs-agent-term-tests--kill (list buf)))))

(ert-deftest romacs-agent-term-read-narrowed-and-concealed-visible ()
  "`term_read' handles narrowed buffers safely and redacts SGR-8/hidden text in `visible'."
  (let ((buf (romacs-agent-term-tests--make-term "*agent-term-conceal*" 710)))
    (unwind-protect
        (progn
          (with-current-buffer buf
            (let ((inhibit-read-only t))
              (insert "$ echo\nout\npass: secret\n"
                      (propertize "tok" 'romacs-term-hidden t) "!\n"))
            ;; Narrow to a tiny middle slice.
            (narrow-to-region 2 5))
          (let* ((screen-pos (with-current-buffer buf (save-restriction (widen) 12)))
                 (marks '((1 3 8 12 0))))
            (cl-letf (((symbol-function 'romacs--term-running-p) (lambda (_s) t))
                      ((symbol-function 'romacs--term-state)
                       (lambda (_s) (list :running t :screen-start screen-pos
                                          :hidden-ranges '((18 . 24)))))
                      ((symbol-function 'romacs--term-marks) (lambda (_s) marks))
                      ((symbol-function 'romacs--term-close) #'ignore))
              ;; `last-output' succeeds despite narrowing (no args-out-of-range).
              (let ((out (romacs-agent-term--read
                          (romacs-mcp--object "buffer" (buffer-name buf) "source" "last-output"))))
                (should (equal (gethash "text" out) "out\n")))
              ;; `visible' masks both native `:hidden-ranges' ("secret") and `romacs-term-hidden' ("tok").
              (let ((vis (romacs-agent-term--read
                          (romacs-mcp--object "buffer" (buffer-name buf) "source" "visible"))))
                (should (equal (gethash "text" vis) "pass:       \n   !\n"))))))
      (romacs-agent-term-tests--kill (list buf)))))

(ert-deftest romacs-agent-term-wait-silent-exit-and-notification-status ()
  "`term_wait' wakes on silent `:exited' event and notification-driven `done'."
  (let ((buf (romacs-agent-term-tests--make-term "*agent-term-silent*" 711))
        (other (generate-new-buffer "*agent-term-other*"))
        (romacs-agent-term--watches nil)
        (romacs-term-output-hook nil)
        (romacs-term-attention-notify nil)
        (attention-hooks (copy-sequence romacs-term-attention-change-functions))
        (running t)
        (wakes 0))
    (set-window-buffer (selected-window) other)
    (unwind-protect
        (cl-letf (((symbol-function 'romacs--term-running-p) (lambda (_s) running))
                  ((symbol-function 'romacs--term-state) (lambda (_s) (list :running running)))
                  ((symbol-function 'romacs--term-close) #'ignore)
                  ((symbol-function 'romacs-mcp-deferred-wake) (lambda () (setq wakes (1+ wakes)))))
          ;; Notification-driven attention transition wakes `until_status: ["done"]'.
          (let* ((def (romacs-agent-term--wait
                       (romacs-mcp--object "buffer" (buffer-name buf) "until_status" ["done"])))
                 (poll (nth 1 def)))
            (should (eq (car def) 'romacs-mcp--deferred))
            (should-not (funcall poll))
            (romacs-term--apply-event buf '(:notifications (("agent" . "done"))))
            (should (>= wakes 1))
            (let ((done (funcall poll)))
              (should (consp done))
              (should (equal (gethash "matched_state" (car done)) "done"))))
          (should (equal romacs-term-attention-change-functions attention-hooks))
          ;; Silent exit (`:exited t', no grid change) fires `romacs-term-exit-hook' and wakes `until_exit'.
          (setq wakes 0)
          (let* ((def (romacs-agent-term--wait
                       (romacs-mcp--object "buffer" (buffer-name buf) "until_exit" t)))
                 (poll (nth 1 def)))
            (should (eq (car def) 'romacs-mcp--deferred))
            (should-not (funcall poll))
            (setq running nil)
            (romacs-term--apply-event buf '(:exited t))
            (should (>= wakes 1))
            (let ((done (funcall poll)))
              (should (consp done))
              (should (eq (gethash "matched" (car done)) t))
              (should (equal (gethash "reason" (car done)) "exit"))
              (should-not romacs-agent-term--watches))))
      (romacs-agent-term-tests--kill (list buf other)))))

(ert-deftest romacs-agent-term-mcp-cancel-and-disconnect-retire-deferred ()
  "MCP cancel and peer close retire deferred `term_wait' and cancel its alarm immediately."
  (let ((buf (romacs-agent-term-tests--make-term "*agent-term-cancel*" 712))
        (romacs-agent-term--watches nil)
        (romacs-term-output-hook nil)
        (romacs-mcp--deferred nil)
        (romacs-mcp--deferred-index (make-hash-table :test #'equal))
        (romacs-mcp--deferred-alarm nil)
        (romacs-mcp--deferred-timer nil)
        (romacs-mcp--peers nil)
        (romacs-mcp--queue nil)
        (romacs-mcp--active nil)
        (romacs-mcp--generation 99))
    (unwind-protect
        (cl-letf (((symbol-function 'romacs--term-running-p) (lambda (_s) t))
                  ((symbol-function 'romacs--term-state) (lambda (_s) '(:running t)))
                  ((symbol-function 'romacs--term-close) #'ignore)
                  ((symbol-function 'process-live-p) (lambda (p) (eq p 'fake-peer)))
                  ((symbol-function 'process-get) (lambda (_p _k) nil))
                  ((symbol-function 'delete-process) #'ignore))
          (setq romacs-mcp--peers (list 'fake-peer))
          ;; Cancel path retires deferred entry and alarm immediately.
          (let* ((def (romacs-agent-term--wait
                       (romacs-mcp--object "buffer" (buffer-name buf) "match" "never" "timeout_ms" 300000)))
                 (req (list :peer 'fake-peer :generation 99 :cancelled nil
                            :message (romacs-mcp--object "id" 42))))
            (romacs-mcp--defer-request req 42 (nth 1 def) t (nth 2 def) (nth 3 def))
            (should (romacs-mcp-in-flight-p))
            (should romacs-mcp--deferred-alarm)
            (romacs-mcp--cancel 'fake-peer 42)
            (should-not romacs-mcp--deferred)
            (should-not romacs-mcp--deferred-alarm)
            (should-not (romacs-mcp-in-flight-p))
            (should-not romacs-agent-term--watches)
            (should-not romacs-term-output-hook))
          ;; Peer disconnect (`romacs-mcp--close') retires deferred entry and alarm immediately.
          (let* ((def (romacs-agent-term--wait
                       (romacs-mcp--object "buffer" (buffer-name buf) "match" "never" "timeout_ms" 300000)))
                 (req (list :peer 'fake-peer :generation 99 :cancelled nil
                            :message (romacs-mcp--object "id" 43))))
            (romacs-mcp--defer-request req 43 (nth 1 def) t (nth 2 def) (nth 3 def))
            (should romacs-mcp--deferred-alarm)
            (romacs-mcp--close 'fake-peer)
            (should-not romacs-mcp--deferred)
            (should-not romacs-mcp--deferred-alarm)
            (should-not (romacs-mcp-in-flight-p))
            (should-not romacs-agent-term--watches)))
      (when romacs-mcp--deferred-alarm (cancel-timer romacs-mcp--deferred-alarm))
      (when romacs-mcp--deferred-timer (cancel-timer romacs-mcp--deferred-timer))
      (romacs-agent-term-tests--kill (list buf)))))

(ert-deftest romacs-agent-term-full-access-gating ()
  "`term_open', `term_send', `term_run' require `romacs-mcp-full-access'; read-only tools stay available."
  (let ((romacs-mcp-full-access nil))
    (let ((names (mapcar #'car (romacs-mcp--available-tools))))
      (dolist (gated '("term_open" "term_send" "term_run"))
        (should-not (member gated names)))
      (dolist (ro '("term_list" "term_read" "term_wait"))
        (should (member ro names)))))
  (let ((romacs-mcp-full-access t))
    (let ((names (mapcar #'car (romacs-mcp--available-tools))))
      (dolist (tool '("term_list" "term_open" "term_read" "term_send" "term_run" "term_wait"))
        (should (member tool names))))))

(provide 'romacs-agent-term-tests)
;;; romacs-agent-term-tests.el ends here
