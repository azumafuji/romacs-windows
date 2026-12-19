;;; romacs-agent-log-header-tests.el --- Standalone chat headers  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'cl-lib)
(require 'romacs-agent-log)

(ert-deftest romacs-agent-log-draws-a-header-before-loading-the-menu ()
  (with-temp-buffer
    (let ((romacs-agent-glyphs nil)
          (romacs-agent-log--session
           (romacs-agent--make :id "preview" :harness 'claude :provider "claude"
                               :model "claude-opus-5-5" :state 'idle
                               :context-used 450 :context-window 1800)))
      (romacs-agent-log--header-show)
      (should (string-suffix-p "25%%" header-line-format))
      (let ((chip (romacs-agent-ui-chip-of (current-buffer))))
        (should (string-prefix-p chip header-line-format))
        (setf (romacs-agent-context-used romacs-agent-log--session) 900)
        (romacs-agent-log--header-show)
        (should (string-suffix-p "50%%" header-line-format))
        (should (eq chip (romacs-agent-ui-chip-of (current-buffer))))))))

(ert-deftest romacs-agent-log-header-counts-from-zero-for-a-future-turn ()
  (with-temp-buffer
    (let ((romacs-agent-glyphs nil)
          (romacs-agent-log--session
           (romacs-agent--make :id "preview" :harness 'claude :provider "claude"
                               :state 'running :turn-start 100.0))
          (now 90.0))
      (cl-letf (((symbol-function 'float-time) (lambda (&optional _) now)))
        (romacs-agent-log--header-show)
        (should (string-search "  0s · " header-line-format))
        (should (string-suffix-p " stops" header-line-format))
        (setq now 102.6)
        (romacs-agent-log--header-show)
        (should (string-search "  3s · " header-line-format))))))

(defun romacs-agent-log-header-tests--make-chat (id)
  "Create a minimal chat buffer for session ID with a live separator."
  (let ((session (romacs-agent--make :id id :harness 'claude :provider "claude" :state 'running
                                     :tools (make-hash-table :test #'equal)
                                     :streamed (make-hash-table :test #'equal)))
        (buf (generate-new-buffer (format " *header-test-%s*" id))))
    (with-current-buffer buf
      (romacs-agent-log-mode)
      (setq romacs-agent-log--session session
            romacs-agent-log--session-id id
            romacs-agent-log--end (point-min-marker)
            romacs-agent-log--input (point-min-marker))
      (set-marker-insertion-type romacs-agent-log--end t)
      (romacs-agent-log--separator t))
    (cons buf session)))

(ert-deftest romacs-agent-log-headers-refresh-visits-only-visible-and-active-buried-chats ()
  (let* ((romacs-agent-log-activity--buffers (make-hash-table :test #'eq))
         (romacs-agent-ui--children-changed (make-hash-table :test #'eq))
         (romacs-agent-ui--children-timer 'coalesced)
         (romacs-agent-ui-changed-hook '(romacs-agent-log--headers-refresh))
         (romacs-agent--held nil)
         (romacs-agent--admitting 0)
         (vis (romacs-agent-log-header-tests--make-chat "vis"))
         (active (romacs-agent-log-header-tests--make-chat "active"))
         (idle (romacs-agent-log-header-tests--make-chat "idle"))
         (plain (generate-new-buffer " *header-test-plain*"))
         (visited nil))
    (unwind-protect
        (save-window-excursion
          (switch-to-buffer (car active))
          (romacs-agent-ui-track-workers
           (cdr active) '(:type task :id "s1" :task "s1" :state started :subagent t :background t :title "Work"))
          (romacs-agent-ui--children-flush)
          (setq romacs-agent-ui--children-timer 'coalesced)
          (should (gethash (car active) romacs-agent-log-activity--buffers))
          ;; Bury ACTIVE and IDLE; show VIS.
          (switch-to-buffer (car vis))
          (let ((orig (symbol-function 'romacs-agent-log--activity-refresh)))
            (cl-letf (((symbol-function 'buffer-list)
                       (lambda (&rest _) (error "headers-refresh must not scan buffer-list")))
                      ((symbol-function 'romacs-agent-log--activity-refresh)
                       (lambda () (push (current-buffer) visited) (funcall orig))))
              (romacs-agent-log--headers-refresh)
              (should (equal visited (list (car active) (car vis))))
              ;; End the buried chat's worker: refreshed once to clear, then untracked.
              (setq visited nil)
              (romacs-agent-ui-track-workers (cdr active) '(:type status :text "asleep"))
              (romacs-agent-ui--summarize-children (cdr active))
              (romacs-agent-log--headers-refresh)
              (should (equal visited (list (car active) (car vis))))
              (with-current-buffer (car active)
                (should-not (romacs-agent-log-activity-bounds))
                (should-not romacs-agent-log-activity--threads))
              (should-not (gethash (car active) romacs-agent-log-activity--buffers))
              ;; Next refresh visits only the visible chat.
              (setq visited nil)
              (romacs-agent-log--headers-refresh)
              (should (equal visited (list (car vis)))))))
      (dolist (buf (list (car vis) (car active) (car idle) plain))
        (when (buffer-live-p buf) (kill-buffer buf))))))

(ert-deftest romacs-agent-log-activity-teardown-on-kill-and-mode-change ()
  (let* ((romacs-agent-log-activity--buffers (make-hash-table :test #'eq))
         (a (romacs-agent-log-header-tests--make-chat "kill-me"))
         (b (romacs-agent-log-header-tests--make-chat "mode-change"))
         (stale (generate-new-buffer " *header-test-stale*")))
    (unwind-protect
        (progn
          (dolist (pair (list a b))
            (romacs-agent-ui-track-workers
             (cdr pair) '(:type task :id "w1" :task "w1" :state started :subagent t :background t :title "T"))
            (romacs-agent-ui--summarize-children (cdr pair))
            (with-current-buffer (car pair)
              (romacs-agent-log--activity-refresh)
              (should (romacs-agent-log-activity-bounds))
              (should (= (length romacs-agent-log-activity--threads) 1))
              (should (gethash (current-buffer) romacs-agent-log-activity--buffers))))
          ;; Killing buffer A stops its working thread and untracks it.
          (let ((thread-id (with-current-buffer (car a) (caar romacs-agent-log-activity--threads))))
            (should (romacs-working--element thread-id))
            (kill-buffer (car a))
            (should-not (gethash (car a) romacs-agent-log-activity--buffers))
            (should-not (romacs-working--element thread-id)))
          ;; Changing major mode on B stops its thread, clears bounds, and untracks it.
          (let ((thread-id (with-current-buffer (car b) (caar romacs-agent-log-activity--threads))))
            (should (romacs-working--element thread-id))
            (with-current-buffer (car b)
              (fundamental-mode)
              (should-not (romacs-agent-log-activity-bounds))
              (should-not romacs-agent-log-activity--threads))
            (should-not (gethash (car b) romacs-agent-log-activity--buffers))
            (should-not (romacs-working--element thread-id)))
          ;; Stale entries without an activity view are pruned on lookup.
          (puthash stale t romacs-agent-log-activity--buffers)
          (should-not (romacs-agent-log-activity-buffers))
          (should (= 0 (hash-table-count romacs-agent-log-activity--buffers))))
      (dolist (buf (list (car a) (car b) stale))
        (when (buffer-live-p buf) (kill-buffer buf))))))

(ert-deftest romacs-agent-log-shown-retracks-buried-chat-with-new-activity ()
  (let* ((romacs-agent-log-activity--buffers (make-hash-table :test #'eq))
         (pair (romacs-agent-log-header-tests--make-chat "retrack"))
         (other (generate-new-buffer " *header-test-other*")))
    (unwind-protect
        (save-window-excursion
          (switch-to-buffer other)
          ;; Worker starts while chat is buried without prior activity.
          (romacs-agent-ui-track-workers
           (cdr pair) '(:type task :id "w2" :task "w2" :state started :subagent t :background t :title "Late"))
          (romacs-agent-ui--summarize-children (cdr pair))
          (should-not (gethash (car pair) romacs-agent-log-activity--buffers))
          ;; Showing the chat populates and tracks live activity.
          (with-current-buffer (car pair)
            (setq romacs-agent-log--filled t)
            (romacs-agent-log--shown (selected-window))
            (should (romacs-agent-log-activity-bounds)))
          (should (gethash (car pair) romacs-agent-log-activity--buffers))
          ;; Bury again and end worker: headers-refresh must clear it.
          (romacs-agent-ui-track-workers (cdr pair) '(:type status :text "asleep"))
          (romacs-agent-ui--summarize-children (cdr pair))
          (romacs-agent-log--headers-refresh)
          (with-current-buffer (car pair)
            (should-not (romacs-agent-log-activity-bounds)))
          (should-not (gethash (car pair) romacs-agent-log-activity--buffers)))
      (dolist (buf (list (car pair) other))
        (when (buffer-live-p buf) (kill-buffer buf))))))

;;; romacs-agent-log-header-tests.el ends here
