;;; romacs-usage-query-tests.el --- A session's errors and slow commands, grouped -*- lexical-binding: t; -*-
(require 'ert)
(require 'cl-lib)
(require 'romacs-usage-query)

(defmacro romacs-usage-query-test--logging (&rest body)
  "BODY with the session logging to FILE, a new file, and the log's
state as new."
  `(let* ((file (make-temp-file "romacs-usage-query-" nil ".jsonl"))
          (romacs-usage-log-file file) (romacs-usage-log--pending nil)
          (romacs-usage-log--slow (make-hash-table :test 'equal))
          (romacs-usage-log--counts (make-hash-table :test 'eq))
          (romacs-usage-log--traced (make-hash-table :test 'equal))
          (romacs-usage-log--captured (make-hash-table :test 'equal))
          (romacs-usage-log--capture nil) (romacs-usage-log--settling nil)
          (romacs-usage-log--redisplayed nil))
     (unwind-protect (progn ,@body)
       (delete-file file))))

(defun romacs-usage-query-test--error (command mode data)
  "Log error DATA as the command loop does, of COMMAND in MODE."
  (with-temp-buffer
    (setq major-mode mode)
    (let ((real-this-command command))
      (romacs-usage-log--command-error data nil nil))))

(defun romacs-usage-query-test--write (file &rest records)
  "Write RECORDS, plists, to FILE as a usage log's lines."
  (with-temp-file file
    (dolist (record records)
      (insert (json-serialize record) "\n"))))

(ert-deftest romacs-usage-query-groups-an-error-storm ()
  ;; Hundreds of one command's out-of-range errors, as the log writes
  ;; them, are one group in one call, the unflushed ones too.
  (romacs-usage-query-test--logging
   (dotimes (_ 300)
     (romacs-usage-query-test--error 'romacs-agent-log-send 'romacs-agent-log-mode '(args-out-of-range [1 2] 5)))
   (romacs-usage-log-flush)
   (dotimes (_ 200)
     (romacs-usage-query-test--error 'romacs-agent-log-send 'romacs-agent-log-mode '(args-out-of-range [1 2] 5)))
   (romacs-usage-query-test--error 'save-buffer 'text-mode '(file-error "Opening" "denied"))
   (let* ((answer (romacs-usage-query))
          (storm (aref (plist-get answer :errors) 0)))
     (should (equal (plist-get answer :log) file))
     (should (= (plist-get answer :errorCount) 501))
     (should (= (plist-get answer :errorGroups) 2))
     (should (equal (plist-get storm :command) "romacs-agent-log-send"))
     (should (equal (plist-get storm :mode) "romacs-agent-log-mode"))
     (should (equal (plist-get storm :error) "args-out-of-range"))
     (should (= (plist-get storm :count) 500))
     (should (string-match-p "Args out of range" (plist-get storm :message)))
     (should (<= (plist-get storm :first) (plist-get storm :last) (plist-get answer :now)))
     (should (stringp (json-serialize answer :null-object :null :false-object :false))))))

(ert-deftest romacs-usage-query-leaves-out-the-users-own-errors ()
  ;; The end of the buffer and a C-g are the user's, counted as noise
  ;; whether the log marked them or only names their symbols.
  (romacs-usage-query-test--logging
   (romacs-usage-query-test--error 'next-line 'org-mode '(end-of-buffer))
   (romacs-usage-query-test--error 'keyboard-quit 'org-mode '(quit))
   (romacs-usage-query-test--error 'kill-line 'org-mode '(wrong-type-argument stringp 1))
   (romacs-usage-log-flush)
   (write-region "{\"kind\":\"error\",\"command\":\"previous-line\",\"mode\":\"text-mode\",\"error\":\"(beginning-of-buffer . \\\"Beginning of buffer\\\")\"}\n"
                 nil file t 'silent)
   (let ((answer (romacs-usage-query)))
     (should (= (plist-get answer :noise) 3))
     (should (= (plist-get answer :errorCount) 1))
     (should (equal (plist-get (aref (plist-get answer :errors) 0) :error) "wrong-type-argument")))))

(ert-deftest romacs-usage-query-groups-slow-commands-by-command-and-mode ()
  (romacs-usage-query-test--logging
   (romacs-usage-query-test--write
    file
    '(:kind "command" :command "romacs-agents" :mode "romacs-mail-show-mode" :ms 1039 :t 100.0)
    '(:kind "command" :command "romacs-agents" :mode "romacs-mail-show-mode" :ms 400 :t 101.0)
    '(:kind "command" :command "romacs-agents" :mode "org-mode" :ms 150 :t 102.0)
    '(:kind "command" :command "save-buffer" :mode "org-mode" :ms 120 :t 103.0)
    ;; A count, not a slow command.
    '(:kind "command" :command "next-line" :mode "org-mode" :n 4000))
   (let* ((answer (romacs-usage-query))
          (slow (plist-get answer :slow))
          (first (aref slow 0)))
     (should (= (plist-get answer :slowCount) 4))
     (should (= (plist-get answer :slowGroups) 3))
     (should (equal (list (plist-get first :command) (plist-get first :mode)) '("romacs-agents" "romacs-mail-show-mode")))
     (should (equal (list (plist-get first :count) (plist-get first :totalMs) (plist-get first :maxMs)) '(2 1439 1039)))
     (should (equal (list (plist-get first :first) (plist-get first :last)) '(100.0 101.0)))
     (should (= (length (plist-get (romacs-usage-query nil 1) :slow)) 1)))))

(ert-deftest romacs-usage-query-counts-a-slow-redisplay ()
  ;; A 5 ms command whose redisplay took 80 ms is a slow turn, as the log
  ;; writes it, grouped with the command's slow runs.
  (romacs-usage-query-test--logging
   (puthash "romacs-agent-log-open romacs-agent-log-mode" (vector 1 5 85 80) romacs-usage-log--slow)
   (romacs-usage-log-flush)
   (write-region (concat (json-serialize '(:kind "command" :command "romacs-agent-log-open"
                                           :mode "romacs-agent-log-mode" :ms 120 :t 1.0))
                         "\n")
                 nil file t 'silent)
   (let* ((answer (romacs-usage-query))
          (group (aref (plist-get answer :slow) 0)))
     (should (= (plist-get answer :slowTurns) 1))
     (should (= (plist-get answer :slowCount) 1))
     (should (= (plist-get answer :slowGroups) 1))
     (should (equal (plist-get group :command) "romacs-agent-log-open"))
     (should (equal (list (plist-get group :turns) (plist-get group :turnMs) (plist-get group :redisplayMs)
                          (plist-get group :turnMaxMs))
                    '(1 5 80 85)))
     (should (equal (list (plist-get group :count) (plist-get group :totalMs)) '(1 120)))
     (should (numberp (plist-get group :last))))))

(ert-deftest romacs-usage-query-skips-records-of-the-wrong-types ()
  ;; A line that parses with a field of the wrong type is counted as
  ;; malformed; the records around it still count.
  (romacs-usage-query-test--logging
   (romacs-usage-query-test--write
    file
    '(:kind "command" :command "a" :mode "m" :ms 130 :t 1.0)
    '(:kind "command" :command "a" :mode "m" :ms "130" :t 2.0)
    '(:kind "error" :command "a" :mode "m" :error 5 :t 2.5)
    '(:kind "slow" :command "a" :mode "m" :n "1" :ms 5 :redisplay_ms 80 :max 85)
    '(:kind "error" :command "a" :mode "m" :error "(void-function . \"x\")" :t "late" :backtrace ["a"])
    '(:kind "command" :command "a" :mode "m" :ms 170 :t 3.0)
    ;; false is no time and no backtrace; a user flag false is no flag.
    '(:kind "command" :command "a" :mode "m" :ms 50 :t :false)
    '(:kind "error" :command "a" :mode "m" :error "(void-function . \"x\")" :t 4.0 :backtrace :false)
    '(:kind "error" :command "a" :mode "m" :error "(void-function . \"x\")" :t 5.0 :user :false))
   (let ((answer (romacs-usage-query)))
     (should (= (plist-get answer :malformed) 6))
     (should (= (plist-get answer :noise) 0))
     (should (= (plist-get (aref (plist-get answer :errors) 0) :count) 1))
     (should (= (plist-get answer :slowCount) 2))
     (should (= (plist-get answer :errorCount) 1))
     (should (= (plist-get (aref (plist-get answer :slow) 0) :totalMs) 300)))))

(ert-deftest romacs-usage-query-now-is-the-next-since ()
  ;; What the first call flushes is before its now: passed back as since,
  ;; the second call does not count it again.
  (romacs-usage-query-test--logging
   (puthash "romacs-agents org-mode" (vector 1 5 85 80) romacs-usage-log--slow)
   (let ((first (romacs-usage-query)))
     (should (= (plist-get first :slowTurns) 1))
     (let ((second (romacs-usage-query (plist-get first :now))))
       (should (= (plist-get second :slowTurns) 0))
       (should (= (plist-get second :undated) 0))))))

(ert-deftest romacs-usage-query-keeps-a-kinds-first-backtrace ()
  ;; Two sessions appending to one log each write a backtrace for the
  ;; kind: its group keeps the first, even when SINCE leaves that out.
  (romacs-usage-query-test--logging
   (romacs-usage-query-test--write
    file
    '(:kind "error" :command "c" :mode "m" :error "(void-function . \"foo\")" :t 100.0 :backtrace ["first" "c"])
    '(:kind "error" :command "c" :mode "m" :error "(void-function . \"foo\")" :t 200.0 :backtrace ["second" "c"])
    '(:kind "error" :command "c" :mode "m" :error "(void-function . \"foo\")" :t 300.0))
   (let ((group (aref (plist-get (romacs-usage-query 150) :errors) 0)))
     (should (= (plist-get group :count) 2))
     (should (equal (plist-get group :backtrace) ["first" "c"])))))

(ert-deftest romacs-usage-query-since-leaves-out-older-records ()
  ;; Records before SINCE are left out; one with no time is counted as
  ;; undated, not taken as recent.  A backtrace logged with a kind's first
  ;; error, before SINCE, still comes with the kind's group.
  (romacs-usage-query-test--logging
   (romacs-usage-query-test--write
    file
    '(:kind "error" :command "c" :mode "m" :error "(void-function . \"foo\")" :t 100.0 :backtrace ["signal" "c"])
    '(:kind "error" :command "c" :mode "m" :error "(void-function . \"foo\")" :t 200.0)
    '(:kind "error" :command "c" :mode "m" :error "(void-function . \"foo\")")
    '(:kind "command" :command "c" :mode "m" :ms 300 :t 50.0))
   (let* ((answer (romacs-usage-query 150))
          (group (aref (plist-get answer :errors) 0)))
     (should (= (plist-get answer :since) 150))
     (should (= (plist-get group :count) 1))
     (should (equal (plist-get group :backtrace) ["signal" "c"]))
     (should (= (plist-get answer :undated) 1))
     (should (= (plist-get answer :slowCount) 0)))
   (should (= (plist-get (romacs-usage-query (format-time-string "%FT%T%z" 150)) :errorCount) 1))
   (should (= (plist-get (romacs-usage-query) :errorCount) 3))
   (should-error (romacs-usage-query "not a time") :type 'user-error)
   (should-error (romacs-usage-query nil 0) :type 'user-error)
   (should-error (romacs-usage-query nil (1+ romacs-usage-query-max-limit)) :type 'user-error)))

(ert-deftest romacs-usage-query-answers-empty-without-a-log ()
  ;; No log, or an empty or missing one: an empty answer, not an error.
  (let ((romacs-usage-log-file nil))
    (let ((answer (romacs-usage-query)))
      (should (eq (plist-get answer :log) :null))
      (should (equal (plist-get answer :errors) []))
      (should (equal (plist-get answer :slow) []))
      (should (= (plist-get answer :errorCount) 0))))
  (romacs-usage-query-test--logging
   (should (= (plist-get (romacs-usage-query) :errorGroups) 0)))
  (let ((answer (romacs-usage-query nil nil "/nonexistent/usage.jsonl")))
    (should (equal (plist-get answer :errors) []))))

(ert-deftest romacs-usage-query-is-a-development-tool ()
  ;; The MCP tool's handler answers the same, the instance fence first.
  (require 'romacs-mcp-dev)
  (romacs-mcp-enable-dev-tools)
  (let ((tool (alist-get "romacs_usage_query" romacs-mcp-tools nil nil #'equal)))
    (should tool)
    (romacs-usage-query-test--logging
     (romacs-usage-query-test--error 'c 'text-mode '(args-out-of-range "" 3))
     (let ((answer (funcall (plist-get tool :handler) (romacs-mcp--object "limit" 5))))
       (should (= (plist-get answer :errorCount) 1)))))
  ;; Asked for by what it does, the guide finds it.
  (should (string-match-p "romacs-usage-query\\_>" (romacs-dev-guide "errors slow commands grouped" 50))))

;;; romacs-usage-query-tests.el ends here
