;;; romacs-agent-codex-title-tests.el --- Codex thread naming -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'romacs-mcp)
(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent))

(defun romacs-agent-codex-title-tests--fold (session direction object)
  (dolist (event (romacs-agent--decode-driver-record session direction object))
    (romacs-agent--apply-event session event)))

(defun romacs-agent-codex-title-tests--start (&optional method)
  (let ((session (romacs-agent--make :id "test" :harness 'codex :title "please fix the parser"
                                     :title-auto 'prompt :harness-session "th"
                                     :driver-state (list :experimental t :thread "th" :turn "one"))))
    (romacs-agent-codex-title-tests--fold
     session 'in (romacs-mcp--object "method" (or method "thread/start")))
    (should (eq :ready (romacs-agent--codex-next session)))
    (romacs-agent-codex-title-tests--fold
     session 'out (json-parse-string
                   "{\"method\":\"item/completed\",\"params\":{\"threadId\":\"th\",\"turnId\":\"one\",\"item\":{\"type\":\"userMessage\"}}}"))
    session))

(ert-deftest romacs-agent-codex-title-roundtrip ()
  (let* ((session (romacs-agent-codex-title-tests--start))
         (sample (romacs-agent--codex-next session)))
    (should (equal "thread/sample" (gethash "method" sample)))
    (should (equal "one" (gethash "expectedTurnId" (gethash "params" sample))))
    (romacs-agent-codex-title-tests--fold session 'in sample)
    (should (eq :ready (romacs-agent--codex-next session)))
    (romacs-agent-codex-title-tests--fold
     session 'out (romacs-mcp--object "id" (gethash "id" sample)
                                      "result" (romacs-mcp--object "sourceTurnId" "one" "text" " Fix parser ")))
    (let ((rename (romacs-agent--codex-next session)))
      (should (equal "thread/name/set" (gethash "method" rename)))
      (should (equal "Fix parser" (gethash "name" (gethash "params" rename))))
      (romacs-agent-codex-title-tests--fold session 'in rename))
    (should (eq :ready (romacs-agent--codex-next session)))
    (cl-letf (((symbol-function 'romacs-agent--manifest-later) #'always))
      (romacs-agent-codex-title-tests--fold
       session 'out (json-parse-string
                     "{\"method\":\"thread/name/updated\",\"params\":{\"threadId\":\"th\",\"threadName\":\"Fix parser\"}}")))
    (should (eq 'harness (romacs-agent-title-auto session)))
    (should (equal "Fix parser" (romacs-agent-title session)))))

(ert-deftest romacs-agent-codex-title-only-for-fresh-automatic-threads ()
  (dolist (method '("thread/resume" "thread/fork"))
    (should (eq :ready (romacs-agent--codex-next (romacs-agent-codex-title-tests--start method)))))
  (let ((session (romacs-agent-codex-title-tests--start)))
    (let ((romacs-agent-codex-auto-title nil))
      (should (eq :ready (romacs-agent--codex-next session))))
    (dolist (source '(nil harness))
      (setf (romacs-agent-title-auto session) source)
      (should (eq :ready (romacs-agent--codex-next session))))))

(ert-deftest romacs-agent-codex-title-preserves-rename-during-sample ()
  (let* ((session (romacs-agent-codex-title-tests--start))
         (sample (romacs-agent--codex-next session)))
    (romacs-agent-codex-title-tests--fold session 'in sample)
    (setf (romacs-agent-title-auto session) nil (romacs-agent-title session) "Mine")
    (romacs-agent-codex-title-tests--fold
     session 'out (romacs-mcp--object "id" (gethash "id" sample)
                                      "result" (romacs-mcp--object "sourceTurnId" "one" "text" "Late")))
    (should (eq :ready (romacs-agent--codex-next session)))
    (should (equal "Mine" (romacs-agent-title session)))))

(ert-deftest romacs-agent-codex-title-sample-fallback ()
  (dolist (text (list :null " " "two\nlines" (make-string 61 ?x) nil))
    (let* ((session (romacs-agent-codex-title-tests--start))
           (sample (romacs-agent--codex-next session))
           (response (romacs-mcp--object "id" (gethash "id" sample))))
      (romacs-agent-codex-title-tests--fold session 'in sample)
      (if text (puthash "result" (romacs-mcp--object "sourceTurnId" "one" "text" text) response)
        (puthash "error" (romacs-mcp--object "message" "Method not found") response))
      (romacs-agent-codex-title-tests--fold session 'out response)
      (should (eq :ready (romacs-agent--codex-next session)))
      (should (eq 'prompt (romacs-agent-title-auto session)))
      (should-not (romacs-agent-failed session)))))

(ert-deftest romacs-agent-codex-title-attachment-only ()
  (let ((session (romacs-agent-codex-title-tests--start)))
    (setf (romacs-agent-title-auto session) t)
    (should (equal "thread/sample" (gethash "method" (romacs-agent--codex-next session))))))

(ert-deftest romacs-agent-codex-title-recover-after-reattach ()
  (let ((romacs-agent--sessions (make-hash-table :test #'equal))
        (session (romacs-agent-codex-title-tests--start "thread/resume"))
        request)
    (puthash "test" session romacs-agent--sessions)
    (romacs-agent--apply-driver-state session '(:naming (set "Stale")))
    (setf (romacs-agent-caught-up session) t
          (romacs-agent-startup-pending session) "thread/name/set:5")
    (cl-letf (((symbol-function 'romacs-agent--line) (lambda (_ object) (setq request object)))
              ((symbol-function 'romacs-agent--manifest-later) #'always))
      (romacs-agent--codex-title-caught-up session)
      (should-not (romacs-agent-startup-pending session))
      (should (eq :ready (romacs-agent--codex-next session)))
      (should (equal "thread/read" (gethash "method" request)))
      (should (eq :false (gethash "includeTurns" (gethash "params" request))))
      (romacs-agent-codex-title-tests--fold
       session 'out (romacs-mcp--object "id" (gethash "id" request)
                                        "result" (romacs-mcp--object
                                                  "thread" (romacs-mcp--object "id" "th" "name" "Saved"))))
      (should (equal "Saved" (romacs-agent-title session)))
      (setq request nil)
      (romacs-agent--codex-title-caught-up session)
      (should-not request))))

;;; romacs-agent-codex-title-tests.el ends here
