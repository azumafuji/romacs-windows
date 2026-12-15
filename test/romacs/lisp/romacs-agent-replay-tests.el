;;; romacs-agent-replay-tests.el --- Replay without a live driver -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'romacs-agent-state)

(ert-deftest romacs-agent-replay-increment-reaches-observers-without-a-view ()
  (let* ((romacs-agent--summaries (make-hash-table :test #'equal))
         (session (romacs-agent--make :id "replay" :harness 'claude))
         (seen nil)
         (romacs-agent-event-functions
          (list (lambda (s event) (push (list (romacs-agent-last-time s) (plist-get event :text)) seen)))))
    (romacs-agent--raise session '(:type delta :time 7.0 :text "a"))
    (should (equal seen '((7.0 "a"))))
    (should (zerop (hash-table-count romacs-agent--summaries)))))

(ert-deftest romacs-agent-replay-caught-up-record-without-a-live-driver ()
  (let* ((romacs-agent--sessions (make-hash-table :test #'equal))
         (session (romacs-agent--make :id "replay" :harness 'claude :caught-up t))
         (note (romacs-mcp--object "type" "plan" "on" t))
         (record (romacs-mcp--object "seq" 3 "note" note))
         (seen nil)
         (romacs-agent-event-functions (list (lambda (_ event) (push (plist-get event :type) seen)))))
    (puthash "replay" session romacs-agent--sessions)
    (romacs-agent--record session record)
    (romacs-agent--record session record)
    (should (= (romacs-agent-seq session) 3))
    (should (equal (nreverse seen) '(plan-switch status)))))

(ert-deftest romacs-agent-replay-prepares-a-parent-prompt-without-the-task-service ()
  (require 'romacs-agent-launch)
  (let ((message '(:kind "parent" :id "m-reply" :from (:session "parent"))))
    (dolist (rule '(nil "end" "all" "none" "failure"))
      (let* ((session (romacs-agent--make :id "child" :harness 'claude
                                         :options (list :parent "parent" :wake rule)))
             (prompt (car (romacs-agent--prepare-prompt "Help" (list message) 5 session))))
        (should (string-match-p "from-session=\"parent\"" prompt))
        (if (member rule '("failure" "none"))
            (should (string-suffix-p "romacs_task_reply(messageId=\"m-reply\", text=...)." prompt))
          (should (string-suffix-p "Your turn's reply answers this message from your parent." prompt)))))))

;;; romacs-agent-replay-tests.el ends here
