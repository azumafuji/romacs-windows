;;; romacs-agent-board-view-tests.el --- Board reads without commands  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

(require 'ert)
(require 'romacs-agent-board-view)

(ert-deftest romacs-agent-board-view-counts-from-zero-for-a-future-turn ()
  (let* ((summary (romacs-agent-summary--make :turn-start (+ (float-time) 3600)))
         (row (list :key 'working :summary summary)))
    (should (equal (romacs-agent-board-time row) "0s"))))

(ert-deftest romacs-agent-board-view-reads-and-refreshes-without-commands ()
  (with-temp-buffer
    (let ((romacs-agent-board--name (buffer-name))
          (romacs-agent--sessions (make-hash-table :test #'equal))
          (romacs-agent--summaries (make-hash-table :test #'equal))
          (session (romacs-agent--make :id "one" :title "Review" :harness 'claude
                                       :state 'idle :cwd "/p/alpha/")))
      (puthash "one" session romacs-agent--sessions)
      (should (eq session (romacs-agent-board-source-live romacs-agent-board-source "one")))
      (should-not (romacs-agent-board-source-machine romacs-agent-board-source))
      (let ((rows (romacs-agent-board--listing-rows
                   (romacs-agent-board--listing romacs-agent-board-source) nil)))
        (should (equal "Review" (romacs-agent-board-title (car rows)))))
      (should romacs-agent-board--listing)
      (romacs-agent-board--refresh)
      (should-not romacs-agent-board--listing)
      (should-not (featurep 'romacs-agent-board)))))

(ert-deftest romacs-agent-board-view-before-sessions-keeps-delivery-order ()
  ;; Loading a read-only view brings in the summaries before the session
  ;; package. Observers still see a sent item before settling its session.
  (require 'romacs-agent)
  (should (memq #'romacs-agent-settle--written
                (memq #'romacs-agent-sent--dequeued romacs-agent-dequeued-functions)))
  (should (memq #'romacs-agent--attempt-ended
                (memq #'romacs-agent--ask-event
                      (memq #'romacs-agent--refresh-stale-usage romacs-agent-event-functions)))))

;;; romacs-agent-board-view-tests.el ends here
