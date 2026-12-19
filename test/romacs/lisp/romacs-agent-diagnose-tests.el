;;; romacs-agent-diagnose-tests.el --- What an agent's failed Lisp likely means -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; A failed romacs_eval answers its message, then the error as data: its
;; symbol, data, failing form and frames, and for the patterns agents fall
;; into, the likely cause, next step and dev guide query; an ordinary
;; error gets none of those, and a user-error or quit goes on as it was.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'romacs-mcp)

;; Loading romacs-agent installs romacs-agent-tools: the endpoint's
;; registrations are left as they were.
(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent)
  (require 'romacs-agent-tools))
(require 'romacs-agent-diagnose)

(defun romacs-agent-diagnose-tests--eval (code &optional budget)
  "Call romacs_eval on CODE, within BUDGET milliseconds, as a client
would: (TEXT FAILED DIAGNOSIS), DIAGNOSIS its second line parsed."
  (let ((romacs-mcp--active (list :peer nil :message nil :quit nil))
        (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
    (cl-letf (((symbol-function 'run-at-time) #'ignore))
      (romacs-mcp-register-tool "romacs_eval" "Diagnosed."
                                (romacs-mcp--schema '(("code" . "string") ("budgetMs" . "integer")) '("code"))
                                #'romacs-agent-tools--eval))
    (let* ((result (romacs-mcp--call
                    (romacs-mcp--object "name" "romacs_eval"
                                        "arguments" (romacs-mcp--object "code" code "budgetMs" (or budget 0)))
                    t))
           (text (gethash "text" (aref (gethash "content" result) 0)))
           (lines (split-string text "\n")))
      (list text (eq (gethash "isError" result) t)
            (and (cdr lines) (json-parse-string (cadr lines) :object-type 'plist :array-type 'list
                                                :null-object nil))))))

(ert-deftest romacs-agent-diagnose-an-error-as-data ()
  "The error's symbol, data, form and frames, innermost first, without
the evaluation's own; an ordinary error has no cause, step or query."
  (pcase-let ((`(,text ,failed ,data)
               (romacs-agent-diagnose-tests--eval
                "(defun romacs-agent-diagnose-tests--inner (x) (let ((y (* x 2))) (car y)))
                 (romacs-agent-diagnose-tests--inner 3)")))
    (should failed)
    (should (string-prefix-p "Wrong type argument: listp, 6\n{" text))
    (should (equal (plist-get data :error) "wrong-type-argument"))
    (should (equal (plist-get data :data) '("listp" "6")))
    (should (equal (plist-get data :failingForm) "(car 6)"))
    (let ((frames (plist-get data :frames)))
      (should (equal (car frames) '(:fn "car" :args ("6"))))
      (should (equal (cadr frames) '(:fn "romacs-agent-diagnose-tests--inner" :args ("3"))))
      (should-not (cl-find-if (lambda (frame) (member (plist-get frame :fn) '("eval" "romacs-mcp-eval-string")))
                              frames)))
    (should (string-prefix-p "unavailable" (plist-get data :locals)))
    (should-not (plist-get data :likelyCause))
    (should-not (plist-get data :nextStep))
    (should-not (plist-get data :devGuideQuery))))

(ert-deftest romacs-agent-diagnose-plain-errors-get-no-cause ()
  "A plain `error' gives its form and no cause; an error the agent's own
code caught leaves no frames behind."
  (pcase-let ((`(,text ,failed ,data)
               (romacs-agent-diagnose-tests--eval "(ignore-errors (car 1)) (error \"Plain failure\")")))
    (should failed)
    (should (string-prefix-p "Plain failure\n" text))
    (should (equal (plist-get data :error) "error"))
    (should (equal (plist-get data :failingForm) "(error \"Plain failure\")"))
    (should-not (member "car" (mapcar (lambda (frame) (plist-get frame :fn)) (plist-get data :frames))))
    (should-not (plist-get data :likelyCause)))
  (should-not (plist-get (romacs-agent-diagnose '(arith-error)) :cause)))

(ert-deftest romacs-agent-diagnose-user-error-and-success-stay ()
  "A user-error's text is its message alone; a value is a value."
  (should (equal (romacs-agent-diagnose-tests--eval "(user-error \"Mine\")") '("Mine" t nil)))
  (should (equal (romacs-agent-diagnose-tests--eval "(+ 1 2)") '("3" nil nil))))

(ert-deftest romacs-agent-diagnose-a-synchronous-wait ()
  "A wait past budgetMs: the deadline's message, the wait named."
  (pcase-let ((`(,text ,failed ,data) (romacs-agent-diagnose-tests--eval "(sleep-for 0.5) 'slept" 100)))
    (should failed)
    (should (string-prefix-p "Deadline: the call ran past its budgetMs" text))
    (should (equal (plist-get data :error) "romacs-agent-deadline"))
    (should (string-match-p "synchronous wait in `sleep-for'" (plist-get data :likelyCause)))
    (should (string-match-p "run-at-time" (plist-get data :nextStep)))
    (should (equal (plist-get data :devGuideQuery) "(romacs-dev-guide \"sleep-for\")"))))

(ert-deftest romacs-agent-diagnose-work-past-its-budget ()
  "Work past budgetMs with no wait on its stack is said as work."
  (pcase-let ((`(,_ ,failed ,data) (romacs-agent-diagnose-tests--eval "(while t (+ 1 1))" 20)))
    (should failed)
    (should (equal (plist-get data :error) "romacs-agent-deadline"))
    (should (string-match-p "computed past budgetMs" (plist-get data :likelyCause)))
    (should-not (string-match-p "synchronous wait" (plist-get data :likelyCause)))
    (should (string-match-p "isolate-spawn" (plist-get data :nextStep)))
    (should (equal (plist-get data :devGuideQuery) "(romacs-dev-guide \"isolate-spawn\")"))))

(ert-deftest romacs-agent-diagnose-a-subprocess-past-its-budget ()
  "A synchronous subprocess past budgetMs is said as a wait in it."
  (skip-unless (executable-find "sleep"))
  (pcase-let ((`(,_ ,failed ,data)
               (romacs-agent-diagnose-tests--eval
                (format "(call-process %S nil nil nil \"0.3\")" (executable-find "sleep")) 20)))
    (should failed)
    (should (equal (plist-get data :error) "romacs-agent-deadline"))
    (should (string-match-p "synchronous wait in `\\(?:romacs--\\)?call-process" (plist-get data :likelyCause)))))

(ert-deftest romacs-agent-diagnose-absent-by-design ()
  "A GNU primitive left out by design, live or as GNU's void-function."
  (pcase-let ((`(,_ ,failed ,data) (romacs-agent-diagnose-tests--eval "(make-byte-code 0 \"\" [] 0)")))
    (should failed)
    (should (equal (plist-get data :failingForm) "(make-byte-code ...)"))
    (should (string-match-p "absent from Romacs by design" (plist-get data :likelyCause)))
    (should (string-match-p "make-interpreted-closure" (plist-get data :nextStep)))
    (should (equal (plist-get data :devGuideQuery) "(romacs-dev-guide \"make-byte-code\")")))
  (let ((found (romacs-agent-diagnose '(void-function make-terminal-frame))))
    (should (string-match-p "absent from Romacs by design" (plist-get found :cause)))
    (should (string-match-p "make-frame" (plist-get found :next)))))

(ert-deftest romacs-agent-diagnose-a-title-for-a-session ()
  "A session's title given to its struct's accessor: find it first."
  (pcase-let ((`(,_ ,failed ,data) (romacs-agent-diagnose-tests--eval "(romacs-agent-title \"Fix the build\")")))
    (should failed)
    (should (string-match-p "id or title was given where its record" (plist-get data :likelyCause)))
    (should (string-match-p "(romacs-agent-find \"Fix the build\")" (plist-get data :nextStep)))
    (should (equal (plist-get data :devGuideQuery) "(romacs-dev-guide \"romacs-agent-find\")"))))

(ert-deftest romacs-agent-diagnose-an-agent-internal ()
  "A session reader that never existed: the public API instead."
  (pcase-let ((`(,_ ,_ ,data) (romacs-agent-diagnose-tests--eval "(romacs-agent-native-id \"x\")")))
    (should (string-match-p "`romacs-agent-native-id' is no function here" (plist-get data :likelyCause)))
    (should (string-match-p "romacs-agent-info SESSION" (plist-get data :nextStep)))
    (should (equal (plist-get data :devGuideQuery) "(romacs-dev-guide \"romacs-agent-info\")"))))

(ert-deftest romacs-agent-diagnose-a-missing-require ()
  "A function of a library on the load path but not loaded."
  (let* ((dir (make-temp-file "romacs-diagnose-" t))
         (load-path (cons dir load-path)))
    (unwind-protect
        (progn
          (with-temp-file (expand-file-name "romacs-diagnose-probe.el" dir)
            (insert "(provide 'romacs-diagnose-probe)\n"))
          (let ((found (romacs-agent-diagnose '(void-function romacs-diagnose-probe-run))))
            (should (string-match-p "library romacs-diagnose-probe, which is not loaded" (plist-get found :cause)))
            (should (equal (plist-get found :next) "(require 'romacs-diagnose-probe) first"))))
      (delete-directory dir t)))
  ;; A loaded library that provides no feature is no missing require.
  (dolist (missing '(subr-no-such-function bindings-no-such-function window-no-such-function))
    (should-not (plist-get (romacs-agent-diagnose (list 'void-function missing)) :cause))))

(ert-deftest romacs-agent-diagnose-a-macro-as-a-function ()
  "A macro given to funcall."
  (pcase-let ((`(,_ ,failed ,data) (romacs-agent-diagnose-tests--eval "(funcall 'when t 1)")))
    (should failed)
    (should (equal (plist-get data :error) "invalid-function"))
    (should (string-match-p "macro given to funcall" (plist-get data :likelyCause)))))

(ert-deftest romacs-agent-diagnose-secrets-are-redacted ()
  "An argument that reads as a secret is not shown."
  (pcase-let ((`(,_ ,_ ,data)
               (romacs-agent-diagnose-tests--eval "(car (list :password \"hunter2\"))
                                                   (string-to-number '(:token \"abc\"))")))
    (should (member "<redacted>" (plist-get (car (plist-get data :frames)) :args)))
    (should-not (string-match-p "abc" (format "%S" data))))
  ;; A function whose name reads as a secret shows none of its arguments.
  (pcase-let ((`(,text ,_ ,data)
               (romacs-agent-diagnose-tests--eval
                "(defun romacs-agent-diagnose-tests--password-check (pw) (ignore pw) (car 1))
                 (romacs-agent-diagnose-tests--password-check \"hunter2\")")))
    (should (equal (plist-get (cadr (plist-get data :frames)) :args) '("<redacted>")))
    (should-not (string-match-p "hunter2" text))))

(ert-deftest romacs-agent-diagnose-long-arguments-are-cut ()
  "A long string argument is cut before it is printed."
  (pcase-let ((`(,_ ,_ ,data) (romacs-agent-diagnose-tests--eval "(car (make-string 100000 ?x))")))
    (should (<= (length (car (plist-get (car (plist-get data :frames)) :args))) 100))))

(ert-deftest romacs-agent-diagnose-secrets-after-their-keys ()
  "A value after a key that reads as a secret is redacted, in frames and
data, and a step never echoes a secret it names."
  (pcase-let ((`(,_ ,_ ,data)
               (romacs-agent-diagnose-tests--eval
                "(defun romacs-agent-diagnose-tests--login (&rest _) (car 1))
                 (romacs-agent-diagnose-tests--login :token \"secret-123\")")))
    (should (equal (plist-get (cadr (plist-get data :frames)) :args) '("<redacted>" "<redacted>")))
    (should-not (string-match-p "secret-123" (format "%S" data))))
  (should (equal (romacs-agent-diagnose--print-all '(:user "me" :password "p" 3)) '(":user" "\"me\"" "<redacted>" "<redacted>" "3")))
  (pcase-let ((`(,_ ,_ ,data) (romacs-agent-diagnose-tests--eval "(romacs-agent-title \"password-hunter2\")")))
    (should (string-match-p "(romacs-agent-find ID-OR-TITLE)" (plist-get data :nextStep)))
    (should-not (string-match-p "hunter2" (format "%S" data)))))

(ert-deftest romacs-agent-diagnose-secrets-by-string-key-and-environment ()
  "A value after a string key that reads as a secret, and a KEY=VALUE
environment string whose KEY does, are redacted in frames and form."
  (pcase-let ((`(,text ,_ ,data)
               (romacs-agent-diagnose-tests--eval
                "(defun romacs-agent-diagnose-tests--stash (&rest _) (car 1))
                 (romacs-agent-diagnose-tests--stash \"token\" \"T27-CANARY\" \"OPENAI_API_KEY=T27-ENV\")")))
    (should (equal (plist-get (cadr (plist-get data :frames)) :args) '("<redacted>" "<redacted>" "<redacted>")))
    (should-not (string-match-p "T27-CANARY\\|T27-ENV" text)))
  (pcase-let ((`(,text ,_ ,data) (romacs-agent-diagnose-tests--eval "(puthash \"token\" \"T27-CANARY\" nil)")))
    (should (equal (plist-get data :failingForm) "(puthash <redacted> <redacted> nil)"))
    (should-not (string-match-p "T27-CANARY" (cadr (split-string text "\n")))))
  (should (equal (romacs-agent-diagnose--print-all '(("PATH=/bin" "OPENAI_API_KEY=x"))) '("<redacted>"))))

(ert-deftest romacs-agent-diagnose-keeps-its-size ()
  "A diagnosis stays a few KiB whatever its error holds, and a message
too long to leave it room goes alone."
  (pcase-let ((`(,text ,_ ,data) (romacs-agent-diagnose-tests--eval "(romacs-agent-title (make-string 50000 ?x))")))
    (should (string-match-p "ID-OR-TITLE" (plist-get data :nextStep)))
    (should (<= (string-bytes (cadr (split-string text "\n"))) romacs-agent-diagnose--bytes))
    (should (< (string-bytes text) 65536)))
  (let* ((frames (make-list 12 (cons 'f (make-list 6 (make-string 100 ?y)))))
         (text (romacs-agent-diagnose-text '(error "Wide") frames)))
    (should (<= (string-bytes (cadr (split-string text "\n"))) romacs-agent-diagnose--bytes)))
  (let ((long (make-string 130000 ?z)))
    (should (equal (romacs-agent-diagnose-text (list 'error long) nil) long))))

(ert-deftest romacs-agent-diagnose-keeps-unicode ()
  "Text outside ASCII stays itself in the diagnosis."
  (pcase-let ((`(,text ,_ ,data) (romacs-agent-diagnose-tests--eval "(error \"Γεια\")")))
    (should (string-prefix-p "Γεια\n" text))
    (should (equal (plist-get data :data) '("\"Γεια\"")))
    (should (equal (plist-get data :failingForm) "(error \"Γεια\")"))
    (should-not (string-search "\ufffd" text))))

;;; romacs-agent-diagnose-tests.el ends here
