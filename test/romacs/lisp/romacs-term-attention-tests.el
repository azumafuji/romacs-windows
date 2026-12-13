;;; romacs-term-attention-tests.el --- Tests for terminal attention & notifications -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; Tests `romacs-term-attention': unseen-done vs seen-idle transitions,
;; focus clearing vs sticky blocked/error, urgency sorting, smart
;; notification suppression when focused, `romacs-term-attention-next',
;; and `*romacs-term-attention*' rendering and actions.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'romacs-term-attention)

(defun romacs-term-attention-tests--make-term (name session)
  "Create a fake live terminal buffer NAME owning SESSION."
  (let ((buf (generate-new-buffer name)))
    (with-current-buffer buf
      (romacs-term-mode)
      (setq-local romacs-term-session session)
      (setq-local kill-buffer-query-functions '(romacs-term--kill-query))
      (setq-local default-directory "/tmp/"))
    buf))

(defmacro romacs-term-attention-tests--with-terms (bindings &rest body)
  "Create fake terminal buffers per BINDINGS `((VAR NAME SESS) ...)', run BODY."
  (declare (indent 1) (debug t))
  (let ((vars (mapcar #'car bindings)))
    `(let* (,@(mapcar (lambda (b)
                        `(,(nth 0 b) (romacs-term-attention-tests--make-term ,(nth 1 b) ,(nth 2 b))))
                      bindings))
       (cl-letf (((symbol-function 'romacs--term-running-p) (lambda (_s) t))
                 ((symbol-function 'romacs--term-state) (lambda (_s) '(:running t :cwd "/tmp/")))
                 ((symbol-function 'romacs--term-close) #'ignore))
         (unwind-protect
             (progn ,@body)
           (dolist (b (list ,@vars (get-buffer romacs-term-attention-buffer-name)))
             (when (buffer-live-p b)
               (let ((romacs-term--closing t)
                     (kill-buffer-query-functions nil))
                 (kill-buffer b)))))))))

(ert-deftest romacs-term-attention-unseen-done-vs-seen-idle ()
  "Background working->idle/done becomes unseen `done'; focusing clears it."
  (romacs-term-attention-tests--with-terms
      ((bg "*term-bg*" 101)
       (other "*term-other*" 102))
    (set-window-buffer (selected-window) other)
    (let ((romacs-term-attention-notify nil))
      (romacs-term--apply-event bg '(:status (:state working :app "codex" :message "running")))
      (should (eq (buffer-local-value 'romacs-term-attention-state bg) 'working))
      ;; Background working -> idle becomes unseen `done'.
      (romacs-term--apply-event bg '(:status (:state idle :app "codex")))
      (should (eq (buffer-local-value 'romacs-term-attention-state bg) 'done))
      ;; Focusing clears unseen `done' back to nil (seen idle).
      (set-window-buffer (selected-window) bg)
      (romacs-term-attention--on-window-change (selected-window))
      (should-not (buffer-local-value 'romacs-term-attention-state bg))
      ;; While focused, working -> idle stays nil (never unseen `done').
      (romacs-term--apply-event bg '(:status (:state working)))
      (should (eq (buffer-local-value 'romacs-term-attention-state bg) 'working))
      (romacs-term--apply-event bg '(:status (:state idle)))
      (should-not (buffer-local-value 'romacs-term-attention-state bg)))))

(ert-deftest romacs-term-attention-command-and-note-keep-blocked-and-error ()
  "Command finish & OSC 9/99 mark unseen `done' unless sticky `blocked'/`error'."
  (romacs-term-attention-tests--with-terms
      ((bg "*term-sticky*" 103)
       (other "*term-focus*" 104))
    (set-window-buffer (selected-window) other)
    (let ((romacs-term-attention-notify nil))
      ;; Background command finish marks `done'.
      (romacs-term--apply-event bg '(:completions (0)))
      (should (eq (buffer-local-value 'romacs-term-attention-state bg) 'done))
      ;; Focus clears `done'.
      (set-window-buffer (selected-window) bg)
      (romacs-term-attention--on-window-change)
      (should-not (buffer-local-value 'romacs-term-attention-state bg))
      ;; Unfocus and set `blocked': focusing must NOT clear `blocked'.
      (set-window-buffer (selected-window) other)
      (romacs-term--apply-event bg '(:status (:state blocked :message "Approve?")))
      (should (eq (buffer-local-value 'romacs-term-attention-state bg) 'blocked))
      ;; Notification in background keeps `blocked' instead of downgrading.
      (romacs-term--apply-event bg '(:notifications (("agent" . "ping"))))
      (should (eq (buffer-local-value 'romacs-term-attention-state bg) 'blocked))
      (should (equal (buffer-local-value 'romacs-term-attention--unseen-note bg) '("agent" . "ping")))
      ;; Focusing clears unseen notification flag, keeps `blocked'.
      (set-window-buffer (selected-window) bg)
      (romacs-term-attention--on-window-change)
      (should (eq (buffer-local-value 'romacs-term-attention-state bg) 'blocked))
      (should-not (buffer-local-value 'romacs-term-attention--unseen-note bg))
      ;; `error' is also preserved across focus until replaced.
      (set-window-buffer (selected-window) other)
      (romacs-term--apply-event bg '(:status (:state error :message "boom")))
      (set-window-buffer (selected-window) bg)
      (romacs-term-attention--on-window-change)
      (should (eq (buffer-local-value 'romacs-term-attention-state bg) 'error))
      (romacs-term--apply-event bg '(:status (:state idle)))
      (should-not (buffer-local-value 'romacs-term-attention-state bg)))))

(ert-deftest romacs-term-attention-entries-sorted-by-urgency ()
  "Entries sort `blocked' > `error' > `done' > `working' > `idle', with metadata."
  (romacs-term-attention-tests--with-terms
      ((b-idle "*term-a-idle*" 201)
       (b-work "*term-b-work*" 202)
       (b-done "*term-c-done*" 203)
       (b-err  "*term-d-err*"  204)
       (b-blk  "*term-e-blk*"  205))
    (set-window-buffer (selected-window) b-idle)
    (let ((romacs-term-attention-notify nil))
      (romacs-term--apply-event b-work '(:status (:state working :progress 45 :app "cargo")))
      (romacs-term--apply-event b-done '(:status (:state working :app "make")))
      (romacs-term--apply-event b-done '(:status (:state done :message "ok") :completions (0)))
      (romacs-term--apply-event b-err  '(:status (:state error :message "failed") :completions (2)))
      (romacs-term--apply-event b-blk  '(:status (:state blocked :message "Approve?") :title "Claude"))
      (let* ((all (romacs-term-attention-entries))
             (mine (cl-remove-if-not (lambda (e) (memq (plist-get e :buffer)
                                                       (list b-idle b-work b-done b-err b-blk)))
                                     all)))
        (should (equal (mapcar (lambda (e) (plist-get e :state)) mine)
                       '(blocked error done working idle)))
        (let ((first (car mine)))
          (should (eq (plist-get first :buffer) b-blk))
          (should (equal (plist-get first :title) "Claude"))
          (should (equal (plist-get first :message) "Approve?"))
          (should (equal (plist-get first :cwd) "/tmp/"))
          (should (eq (plist-get first :running) t)))
        (let ((err-entry (nth 1 mine)))
          (should (eql (plist-get err-entry :last-exit-code) 2)))
        (let ((work-entry (nth 3 mine)))
          (should (equal (plist-get work-entry :app) "cargo"))
          (should (eql (plist-get work-entry :progress) 45)))))))

(ert-deftest romacs-term-attention-smart-notify-suppresses-focused ()
  "Background working->blocked/done/error and OSC 9/99 notify; focused suppresses."
  (romacs-term-attention-tests--with-terms
      ((bg "*term-notify-bg*" 301)
       (fg "*term-notify-fg*" 302))
    (set-window-buffer (selected-window) fg)
    (let* ((alerts nil)
           (romacs-term-attention-notify t)
           (romacs-term-attention-notify-function
            (lambda (entry title body)
              (push (list (plist-get entry :buffer) (plist-get entry :state) title body) alerts))))
      ;; Background working -> blocked notifies.
      (romacs-term--apply-event bg '(:status (:state working :app "codex")))
      (should-not alerts)
      (romacs-term--apply-event bg '(:status (:state blocked :app "codex" :message "Approve?")))
      (should (= (length alerts) 1))
      (should (equal (car alerts) (list bg 'blocked "codex" "Approve?")))
      ;; Background working -> idle (becomes `done') notifies.
      (romacs-term--apply-event bg '(:status (:state working :app "codex")))
      (romacs-term--apply-event bg '(:status (:state idle :app "codex")))
      (should (= (length alerts) 2))
      (should (eq (nth 1 (car alerts)) 'done))
      ;; Background OSC 9/99 notification notifies.
      (romacs-term--apply-event bg '(:notifications (("Build" . "Passed"))))
      (should (= (length alerts) 3))
      (should (equal (nth 2 (car alerts)) "Build"))
      ;; Focused terminal suppresses both status transition and OSC 9/99.
      (romacs-term--apply-event fg '(:status (:state working :app "codex")))
      (romacs-term--apply-event fg '(:status (:state blocked :app "codex" :message "Wait")))
      (romacs-term--apply-event fg '(:notifications (("Noise" . "Ignored"))))
      (should (= (length alerts) 3))
      ;; Named faces in default alert formatting.
      (let ((formatted (romacs-term-attention--format-alert
                        (romacs-term-attention-entry bg) "Build" "Passed")))
        (should (eq (get-text-property 0 'face formatted) 'romacs-term-status-done))))))

(ert-deftest romacs-term-attention-next-jumps-cycles-and-reports ()
  "`romacs-term-attention-next' visits highest priority, cycles, and reports empty."
  (romacs-term-attention-tests--with-terms
      ((b-idle "*term-next-idle*" 401)
       (b-done "*term-next-done*" 402)
       (b-blk  "*term-next-blk*"  403))
    (set-window-buffer (selected-window) b-idle)
    (let ((romacs-term-attention-notify nil)
          (msgs nil))
      (cl-letf (((symbol-function 'message) (lambda (fmt &rest args) (push (apply #'format fmt args) msgs))))
        ;; No urgent terminals yet.
        (romacs-term-attention-next)
        (should (equal (car msgs) "No terminals need attention"))
        ;; Set blocked and unseen done.
        (romacs-term--apply-event b-blk '(:status (:state blocked)))
        (romacs-term--apply-event b-done '(:status (:state working)))
        (romacs-term--apply-event b-done '(:status (:state done)))
        ;; First call jumps to `blocked'.
        (with-current-buffer b-idle (romacs-term-attention-next))
        (should (eq (window-buffer (selected-window)) b-blk))
        ;; Second call cycles from `blocked' to `done' and clears unseen `done'.
        (with-current-buffer b-blk (romacs-term-attention-next))
        (should (eq (window-buffer (selected-window)) b-done))
        (should-not (buffer-local-value 'romacs-term-attention-state b-done))))))

(ert-deftest romacs-term-attention-list-renders-faces-and-actions ()
  "`romacs-term-attention-list' renders sorted rows with faces, visit, refresh, kill."
  (romacs-term-attention-tests--with-terms
      ((b-work "*term-list-work*" 501)
       (b-blk  "*term-list-blk*"  502))
    (set-window-buffer (selected-window) b-work)
    (let ((romacs-term-attention-notify nil))
      (romacs-term--apply-event b-work '(:status (:state working :progress 20)))
      (romacs-term--apply-event b-blk '(:status (:state blocked :message "Need input")))
      (romacs-term-attention-list)
      (let ((list-buf (get-buffer romacs-term-attention-buffer-name)))
        (should (buffer-live-p list-buf))
        (with-current-buffer list-buf
          (should (derived-mode-p 'romacs-term-attention-mode))
          (should (derived-mode-p 'romacs-list-mode))
          (should (eq (lookup-key romacs-term-attention-mode-map (kbd "RET")) 'romacs-term-attention-visit))
          (should (eq (lookup-key romacs-term-attention-mode-map (kbd "g")) 'romacs-term-attention-refresh))
          (should (eq (lookup-key romacs-term-attention-mode-map (kbd "k")) 'romacs-term-attention-kill))
          (should (eq (lookup-key romacs-term-attention-mode-map (kbd "q")) 'quit-window))
          ;; First row is the higher-priority `blocked' terminal with named face.
          (let* ((rows (romacs-list-shown-rows))
                 (first-id (plist-get (car rows) :id)))
            (should (eq first-id b-blk))
            (romacs-list-goto b-blk)
            (let ((text (buffer-substring (line-beginning-position) (line-end-position))))
              (should (string-search "blocked" text))
              (should (eq (get-text-property (string-search "blocked" text) 'face text)
                          'romacs-term-status-blocked))))
          ;; `RET' visits the terminal at point.
          (romacs-list-goto b-blk)
          (romacs-term-attention-visit)
          (should (eq (window-buffer (selected-window)) b-blk))
          ;; Back to list: `k' confirms before killing a running terminal.
          (set-buffer list-buf)
          (romacs-list-goto b-blk)
          (let (prompts)
            (cl-letf (((symbol-function 'yes-or-no-p)
                       (lambda (prompt) (push prompt prompts) nil)))
              (romacs-term-attention-kill))
            (should (= (length prompts) 1))
            (should (buffer-live-p b-blk))
            (should (cl-find b-blk (romacs-list-shown-rows) :key (lambda (r) (plist-get r :id))))
            (cl-letf (((symbol-function 'yes-or-no-p)
                       (lambda (prompt) (push prompt prompts) t)))
              (romacs-term-attention-kill))
            (should (= (length prompts) 2))
            (should-not (buffer-live-p b-blk))
            (should-not (cl-find b-blk (romacs-list-shown-rows) :key (lambda (r) (plist-get r :id))))))))))

(ert-deftest romacs-term-attention-kill-confirms-running-not-exited ()
  "`romacs-term-attention-kill' reuses `romacs-term--kill-query' for running terms."
  (romacs-term-attention-tests--with-terms
      ((b-run  "*term-kill-run*"  503)
       (b-exit "*term-kill-exit*" 504))
    (set-window-buffer (selected-window) b-run)
    (romacs-term-attention-list)
    (let ((list-buf (get-buffer romacs-term-attention-buffer-name))
          (prompts nil))
      (with-current-buffer list-buf
        (cl-letf (((symbol-function 'romacs--term-running-p)
                   (lambda (sess) (eql sess 503)))
                  ((symbol-function 'yes-or-no-p)
                   (lambda (prompt) (push prompt prompts) nil)))
          ;; Running terminal: declining keeps it alive and listed.
          (romacs-list-goto b-run)
          (romacs-term-attention-kill)
          (should (= (length prompts) 1))
          (should (string-search "*term-kill-run*" (car prompts)))
          (should (buffer-live-p b-run))
          (should (cl-find b-run (romacs-list-shown-rows) :key (lambda (r) (plist-get r :id))))
          ;; Exited terminal: killed immediately without prompting.
          (romacs-list-goto b-exit)
          (romacs-term-attention-kill)
          (should (= (length prompts) 1))
          (should-not (buffer-live-p b-exit))
          (should-not (cl-find b-exit (romacs-list-shown-rows) :key (lambda (r) (plist-get r :id)))))
        (cl-letf (((symbol-function 'romacs--term-running-p)
                   (lambda (sess) (eql sess 503)))
                  ((symbol-function 'yes-or-no-p)
                   (lambda (prompt) (push prompt prompts) t)))
          (romacs-list-goto b-run)
          (romacs-term-attention-kill)
          (should (= (length prompts) 2))
          (should-not (buffer-live-p b-run))
          (should-not (cl-find b-run (romacs-list-shown-rows) :key (lambda (r) (plist-get r :id)))))))))

(ert-deftest romacs-term-attention-list-updates-on-open-and-kill-buffer ()
  "Opening a terminal adds its row; killing it removes the dead row immediately."
  (romacs-term-attention-tests--with-terms
      ((b-one "*term-life-one*" 601))
    (set-window-buffer (selected-window) b-one)
    (romacs-term-attention-list)
    (let ((list-buf (get-buffer romacs-term-attention-buffer-name))
          (b-two nil))
      (unwind-protect
          (progn
            ;; Opening a second terminal triggers `romacs-term-mode-hook' -> list refresh.
            (setq b-two (romacs-term-attention-tests--make-term "*term-life-two*" 602))
            (with-current-buffer b-two
              (setq-local kill-buffer-hook '(romacs-term--close))
              (run-hooks 'romacs-term-mode-hook))
            (with-current-buffer list-buf
              (should (cl-find b-two (romacs-list-shown-rows) :key (lambda (r) (plist-get r :id)))))
            ;; Killing `b-two' via `kill-buffer' removes its row during `romacs-term-close-hook'.
            (let ((romacs-term--closing t) (kill-buffer-query-functions nil))
              (kill-buffer b-two))
            (with-current-buffer list-buf
              (should-not (cl-find b-two (romacs-list-shown-rows) :key (lambda (r) (plist-get r :id))))))
        (when (buffer-live-p b-two)
          (let ((romacs-term--closing t) (kill-buffer-query-functions nil))
            (kill-buffer b-two)))))))

(ert-deftest romacs-term-attention-change-hook-fires-on-notifications ()
  "`romacs-term-attention-change-functions' fires on OSC 9/99 and focus clear."
  (romacs-term-attention-tests--with-terms
      ((bg "*term-hook-bg*" 603)
       (other "*term-hook-other*" 604))
    (set-window-buffer (selected-window) other)
    (let* ((changes nil)
           (romacs-term-attention-notify nil)
           (romacs-term-attention-change-functions
            (list (lambda (old new) (push (list (current-buffer) old new) changes)))))
      (romacs-term--apply-event bg '(:notifications (("agent" . "ready"))))
      (should (equal (car changes) (list bg nil 'done)))
      (set-window-buffer (selected-window) bg)
      (romacs-term-attention--on-window-change)
      (should (equal (car changes) (list bg 'done nil))))))

(provide 'romacs-term-attention-tests)
;;; romacs-term-attention-tests.el ends here
