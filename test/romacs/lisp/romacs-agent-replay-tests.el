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

;;; romacs-agent-replay-tests.el ends here
