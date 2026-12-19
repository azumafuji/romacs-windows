;;; romacs-agent-header-tests.el --- A chat hands display values -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; A chat's header is a string its session's setters refresh, and its
;; composer's overlay is written only where it changes: display is handed
;; values, and a value that reads the same is not handed again.

;;; Code:
(require 'ert)
(require 'cl-lib)
(require 'romacs-mcp)

;; Loading romacs-agent installs romacs-agent-tools: the endpoint's
;; registrations are left as they were.
(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent)
  (require 'romacs-agent-claude)
  (require 'romacs-agent-codex)
  (require 'romacs-agent-ui))

(defconst romacs-agent-header-tests--id "11111111-2222-4333-8444-555555555555")

(ert-deftest romacs-agent-header-watch-words-have-the-unit-on-hover ()
  (let* ((romacs-agent-glyphs nil)
         (unit "romacs-dev-check-lane-c20da114.service")
         (header (romacs-agent-ui--header-text (list :harness 'claude :state 'watching :unit unit)))
         (label "waiting: dev-check")
         (at (string-search label header)))
    (should at)
    (should-not (string-search unit header))
    (should (string-search unit (get-text-property at 'help-echo header)))))

(ert-deftest romacs-agent-header-parent-worker-hover-has-the-unit ()
  (let* ((romacs-agent-glyphs nil)
         (romacs-agent-watch--watches (make-hash-table :test #'equal))
         (unit "romacs-dev-check-lane-c20da114.service")
         (child (romacs-agent--make :id "child" :title "Worker" :harness 'claude :state 'idle
                                    :options '(:parent "parent"))))
    (puthash "child" (list (list :unit unit)) romacs-agent-watch--watches)
    (let* ((workers (romacs-agent-ui--workers-summary (list (romacs-agent-ui--child-row child))))
           (header (romacs-agent-ui--header-text (list :harness 'claude :state 'waiting :workers workers)))
           (at (string-search workers header)))
      (should at)
      (should (equal (get-text-property at 'help-echo header)
                     (concat "Worker: waiting: dev-check · " unit))))))

(defmacro romacs-agent-header-tests--with (&rest body)
  "BODY in the chat of `session', registered and live, its header made;
`written' counts what is written to display from then on: the header's
string, an overlay."
  (declare (indent 0))
  `(let* ((romacs-agent-glyphs nil)
          (romacs-agent--sessions (make-hash-table :test #'equal))
          (romacs-agent--children (make-hash-table :test #'equal))
          (romacs-agent-ui--children-changed (make-hash-table :test #'eq))
          (romacs-agent-ui--children-timer nil)
          (romacs-agent-ui--announced (make-hash-table :test #'eq :weakness 'key))
          (session (romacs-agent--make :id romacs-agent-header-tests--id :harness 'claude :provider "claude" :state 'idle :caught-up t
                                       :model "claude-opus-5-5" :permission-mode "bypassPermissions"
                                       :options (list :effort "high")
                                       :context-used 440000 :context-window 1000000
                                       :tools (make-hash-table :test #'equal)
                                       :streamed (make-hash-table :test #'equal)))
          ;; No temporary buffer: one of those runs no `kill-buffer-hook'.
          (chat (generate-new-buffer "*romacs-agent-header-tests*"))
          (written 0))
     (puthash romacs-agent-header-tests--id session romacs-agent--sessions)
     (cl-letf* ((put (symbol-function 'overlay-put)) (move (symbol-function 'move-overlay))
                (update (symbol-function 'force-mode-line-update))
                ((symbol-function 'overlay-put) (lambda (&rest args) (cl-incf written) (apply put args)))
                ((symbol-function 'move-overlay) (lambda (&rest args) (cl-incf written) (apply move args)))
                ((symbol-function 'force-mode-line-update)
                 (lambda (&rest args) (cl-incf written) (apply update args)))
                ((symbol-function 'romacs-agent--manifest-put) #'ignore)
                ((symbol-function 'romacs-agent--note) #'ignore)
                ((symbol-function 'romacs-agent-ui--dashboard-changed) #'ignore))
       (unwind-protect
           (with-current-buffer chat
             (romacs-agent-log-mode)
             (setq romacs-agent-log--session session romacs-agent-ui--session session
                   romacs-agent-log--end (point-min-marker) romacs-agent-log--input (point-min-marker))
             (set-marker-insertion-type romacs-agent-log--end t)
             (puthash romacs-agent-header-tests--id chat romacs-agent-log--chats)
             (romacs-agent-ui--header-refresh session)
             ;; Its views know its state, as a chat's do once it is shown.
             (romacs-agent-ui--announce session)
             (setq written 0)
             ,@body)
         ;; A batch a test started runs with it, never after it.
         (when (timerp romacs-agent-ui--children-timer) (cancel-timer romacs-agent-ui--children-timer))
         (remhash romacs-agent-header-tests--id romacs-agent-log--chats)
         (when (buffer-live-p chat) (kill-buffer chat))))))

;; What runs before a redisplay: a batch session has no host to run it.
(unless (fboundp 'romacs--run-window-change-functions)
  (let* ((agent (locate-library "romacs-agent.el"))
         (lisp (or (locate-dominating-file (file-name-directory agent) "bundled.json")
                   (error "No bundled.json above %s" agent))))
    (load (expand-file-name "vm/window-change.el" lisp) nil t)))

(defun romacs-agent-header-tests--header ()
  "The chat's header as its buffer hands it to display."
  (should (stringp header-line-format))
  (substring-no-properties header-line-format))

(ert-deftest romacs-agent-header-of-a-transcript-follows-glyphs ()
  ;; A transcript's view has a session no one records: its header is made
  ;; again with the others' when what draws a glyph changes.
  (require 'romacs-agent-history)
  (let ((romacs-agent-glyphs nil)
        (romacs-agent--sessions (make-hash-table :test #'equal))
        (file (make-temp-file "romacs-header-" nil ".jsonl")) (buffer nil))
    (unwind-protect
        (save-window-excursion
          (setq buffer (romacs-agent-history-open
                        (list :path file :title "h" :harness 'claude :provider "claude" :id "h1" :cwd "/")))
          (with-current-buffer buffer
            (should (string-search "History  " (romacs-agent-header-tests--header)))
            (cl-letf (((symbol-function 'char-displayable-p) (lambda (_) t)))
              (unwind-protect
                  (progn (customize-set-variable 'romacs-agent-glyphs t)
                         (should (string-search "📜  " (romacs-agent-header-tests--header))))
                (customize-set-variable 'romacs-agent-glyphs nil)))
            (should (string-search "History  " (romacs-agent-header-tests--header)))))
      (when (buffer-live-p buffer) (kill-buffer buffer))
      (delete-file file))))

;;; The chip: what a chat runs on

(defun romacs-agent-header-tests--chip (&rest arguments)
  "The chip `romacs-agent-ui--chip-text' makes of ARGUMENTS, as text."
  (substring-no-properties (apply #'romacs-agent-ui--chip-text arguments)))

(ert-deftest romacs-agent-header-chip-says-harness-model-and-effort ()
  (let* ((icon (romacs-agent-ui--harness-icon 'claude))
         (chip (romacs-agent-ui--chip-text 'claude "claude2" "claude-opus-5-5" "high" nil)))
    (should (equal (substring-no-properties chip) (concat icon " opus-5-5 · high")))
    ;; In full on hover, a click switches.
    (should (string-prefix-p "Claude Code (claude2): claude-opus-5-5, effort high\n"
                             (get-text-property 0 'help-echo chip)))
    (should (eq (get-text-property 0 'keymap chip) romacs-agent-ui-chip-map))
    (should (eq (lookup-key romacs-agent-ui-chip-map [header-line mouse-1]) #'romacs-agent-ui-chip-click))
    (should (eq (get-text-property (string-search "high" chip) 'face chip) 'romacs-agent-effort-high))
    ;; Its glyph the band's own: a face run fewer on the hot header line.
    (should-not (get-text-property 0 'face chip))
    (should (eq (get-text-property (string-search "opus" chip) 'face chip) 'romacs-agent-model))
    ;; No effort named: the model alone.
    (should (equal (romacs-agent-header-tests--chip 'claude nil "claude-opus-5-5" nil nil) (concat icon " opus-5-5")))))

(ert-deftest romacs-agent-header-chip-says-a-model-not-known-yet ()
  (let ((icon (romacs-agent-ui--harness-icon 'codex)))
    (should (equal (romacs-agent-header-tests--chip 'codex nil nil "low" nil) (concat icon " ... · low")))
    (should (equal (romacs-agent-header-tests--chip 'codex nil nil nil nil) (concat icon " ...")))
    (should (string-prefix-p "Codex: not reported yet, effort the harness's own"
                             (get-text-property 0 'help-echo (romacs-agent-ui--chip-text 'codex nil nil nil nil))))
    ;; No harness yet, as a chat made before its session starts.
    (should (string-prefix-p "Agent: not reported yet"
                             (get-text-property 0 'help-echo (romacs-agent-ui--chip-text nil nil nil nil nil))))))

(ert-deftest romacs-agent-header-chip-says-a-switch-waiting ()
  (let ((claude (romacs-agent-ui--harness-icon 'claude)) (codex (romacs-agent-ui--harness-icon 'codex)))
    ;; Another model of its own account.
    (should (equal (romacs-agent-header-tests--chip
                    'claude "claude" "claude-opus-5-5" "high"
                    '(:harness claude :provider "claude" :model "claude-sonnet-5-5" :effort "low"))
                   (concat claude " opus-5-5 · high → sonnet-5-5 · low")))
    ;; Another account of its harness: named.
    (should (equal (romacs-agent-header-tests--chip
                    'claude "claude" "claude-opus-5-5" "high" '(:harness claude :provider "claude2" :model "claude-opus-5-5"))
                   (concat claude " opus-5-5 · high → claude2 · opus-5-5 · default")))
    ;; Its harness's default.
    (should (equal (romacs-agent-header-tests--chip 'claude "claude" "claude-opus-5-5" nil '(:harness claude :provider "claude"))
                   (concat claude " opus-5-5 → default")))
    ;; Another harness: its glyph.
    (let ((chip (romacs-agent-ui--chip-text 'claude "claude" "claude-opus-5-5" "high"
                                            '(:harness codex :provider "codex" :model "gpt-6-sol" :effort "high"))))
      ;; Another harness's effort is its own: said.
      (should (equal (substring-no-properties chip) (concat claude " opus-5-5 · high → " codex " gpt-6-sol · high")))
      ;; What it leaves dims, its glyph too; where it goes reads first, whole.
      (dolist (at (list 0 (string-search "opus" chip) (string-search "high" chip)))
        (should (eq (get-text-property at 'face chip) 'romacs-agent-model-was)))
      (dolist (at (list (string-search codex chip) (string-search "gpt" chip) (string-search "high" chip 20)))
        (should (eq (get-text-property at 'face chip) 'romacs-agent-model-next)))
      (should (string-search "\nNext, once it can: Codex (codex): gpt-6-sol, effort high"
                             (get-text-property 0 'help-echo chip))))
    ;; Its own harness keeping its effort: said once.
    (should (equal (romacs-agent-header-tests--chip
                    'claude "claude" "claude-opus-5-5" "high" '(:harness claude :provider "claude" :model "claude-sonnet-5-5" :effort "high"))
                   (concat claude " opus-5-5 · high → sonnet-5-5")))
    ;; Its effort left to its harness again: said.
    (should (equal (romacs-agent-header-tests--chip
                    'claude "claude" "claude-opus-5-5" "high" '(:harness claude :provider "claude" :model "claude-opus-5-5"))
                   (concat claude " opus-5-5 · high → opus-5-5 · default")))
    ;; Another harness's pool: no account of this one named.
    (should (string-search "\nNext, once it can: Codex: gpt-6-sol"
                           (get-text-property 0 'help-echo (romacs-agent-ui--chip-text
                                                            'claude "claude" "claude-opus-5-5" "high"
                                                            '(:harness codex :model "gpt-6-sol")))))))

(ert-deftest romacs-agent-header-chip-is-made-when-what-it-says-changes ()
  (with-temp-buffer
    (let* ((inputs (list :harness 'claude :provider "claude" :model "claude-opus-5-5" :effort "high" :state 'running))
           (chip (romacs-agent-ui--chip inputs)))
      ;; Another state, the same chip: not made again.
      (should (eq (romacs-agent-ui--chip (plist-put (copy-sequence inputs) :state 'idle)) chip))
      (should (eq (romacs-agent-ui-chip-of (current-buffer)) chip))
      (should-not (eq (romacs-agent-ui--chip (plist-put (copy-sequence inputs) :effort "low")) chip)))))

(ert-deftest romacs-agent-header-chip-shows-a-harness-switch-waiting ()
  (let ((session (romacs-agent--make :id "chip" :harness 'claude :provider "claude" :state 'running)))
    (should-not (romacs-agent-ui--switch-of session))
    (unwind-protect
        (progn
          (puthash session (list :switch 'codex "gpt-6-sol" "high" nil nil) romacs-agent-renew--wanted)
          (should (equal (romacs-agent-ui--switch-of session)
                         '(:provider nil :harness codex :model "gpt-6-sol" :effort "high"))))
      (remhash session romacs-agent-renew--wanted))
    ;; A selection in effect, its harness coming back, waits for nothing.
    (setf (romacs-agent-pending-selection session) (list :state 'resuming))
    (should-not (romacs-agent-ui--switch-of session))))

(ert-deftest romacs-agent-header-is-a-string ()
  ;; No form: showing the header runs no Lisp, and its `%' is said literally.
  (romacs-agent-header-tests--with
    (should (equal (romacs-agent-header-tests--header)
                   (concat (romacs-agent-ui--harness-icon 'claude) " opus-5-5 · high  bypass  44%%")))
    ;; Its faces are its own text properties.
    (should (eq (get-text-property (string-search "44" header-line-format) 'face header-line-format)
                'romacs-agent-context))
    (should (eq (get-text-property (string-search "opus" header-line-format) 'face header-line-format)
                'romacs-agent-model))
    (should (eq (get-text-property (string-search "bypass" header-line-format) 'face header-line-format)
                'romacs-agent-mode-bypass))))

(ert-deftest romacs-agent-header-follows-each-event ()
  (romacs-agent-header-tests--with
    (cl-flet ((raise (&rest event) (romacs-agent--raise session event))
              (shows (text) (string-search text (romacs-agent-header-tests--header))))
      ;; Its model, and that it runs.
      (raise :type 'session :model "claude-fable-5-2")
      (should (shows " fable-5-2 · high  "))
      (should (shows "Working  "))
      ;; How full its context is.
      (raise :type 'usage :context-used 500000)
      (should (shows "  50%%"))
      ;; Its permission mode.
      (raise :type 'mode :permission-mode "acceptEdits")
      (should (shows "  edits  "))
      ;; Its state, in the board's words: waiting for the user, then a
      ;; turn's end, failed, while no one has seen it.
      (raise :type 'approval :request-id "r1" :tool "Bash" :user t)
      (should (shows "Needs approval  "))
      (raise :type 'answered :request-id "r1" :behavior "allow")
      (should (shows "Working  "))
      (raise :type 'done :text "over" :error t :seq 5)
      (should (shows "Failed  "))
      ;; An unseen failure outranks the next turn's work.
      (raise :type 'input :text "again" :time 10.0 :seq 6)
      (should (shows "Failed  "))
      (raise :type 'done :text "over" :seq 7)
      (should (shows "Completed  "))
      ;; Seen, it says nothing more: no event of its harness says so.
      (romacs-agent-mark-seen session)
      (should-not (shows "Completed"))
      (should (string-suffix-p "50%%" (romacs-agent-header-tests--header)))
      ;; The model a selection put in effect.
      (raise :type 'selection :from '(:model "claude-fable-5-2") :to '(:model "claude-sonnet-5-5"))
      (should (shows " sonnet-5-5 · high")))))

(ert-deftest romacs-agent-header-follows-the-state-through-a-stream ()
  ;; A stream's increments move no state: its session's summary, which
  ;; says the header's state, is not made again for them, and the header
  ;; says the state the event after them moves at once.
  (let ((romacs-agent--summaries (make-hash-table :test #'equal)))
    (romacs-agent-header-tests--with
      (cl-flet ((raise (&rest event) (romacs-agent--raise session event))
                (shows (text) (string-search text (romacs-agent-header-tests--header))))
        ;; Its state as its summary says it, as a loaded session's chat reads it.
        (setq romacs-agent-log--session-id romacs-agent-header-tests--id)
        (raise :type 'input :text "go" :time 1.0 :seq 2)
        (should (shows "Working  "))
        (let ((made 0) (of (symbol-function 'romacs-agent-summary--of)))
          (cl-letf (((symbol-function 'romacs-agent-summary--of)
                     (lambda (&rest args) (cl-incf made) (apply of args))))
            (dotimes (i 5)
              (raise :type 'delta :text "word " :message "m1" :seq (+ 3 i) :time (+ 2.0 i)))
            (raise :type 'thinking :text "hm" :seq 8 :time 8.0)
            (should (shows "Working  "))
            (should (= made 0))
            (raise :type 'done :text "over" :seq 9 :time 9.0)
            (should (shows "Completed  "))
            (should (> made 0))))))))

(ert-deftest romacs-agent-header-follows-what-no-event-says ()
  (romacs-agent-header-tests--with
    (cl-flet ((shows (text) (string-search text (romacs-agent-header-tests--header))))
      ;; Its options: an effort, plan mode and back.
      (romacs-agent--set-options session '(:effort "max"))
      (should (shows " opus-5-5 · max  "))
      (romacs-agent-set-plan session t)
      (should (shows "  plan  "))
      (romacs-agent-set-plan session nil)
      (should-not (shows "plan"))
      (should (shows "  bypass  "))
      ;; A selection waiting for its turn's end, then in effect.
      (romacs-agent--raise session (list :type 'input :text "go" :time 1.0))
      (romacs-agent-select session "claude-sonnet-5-5" "low")
      (should (shows " opus-5-5 · max → sonnet-5-5 · low  "))
      (romacs-agent--raise session (list :type 'done :text "over"))
      (romacs-agent--settle session)
      (should-not (shows "→"))
      (should (shows " · low  "))
      ;; A transcript's facts, where the session has none of its own.
      (setf (romacs-agent-context-used session) nil)
      (require 'romacs-agent-history)
      (romacs-agent-history--keep-facts session '(:context-used 900000))
      (should (shows "  90%%")))))

(ert-deftest romacs-agent-header-follows-the-harness-coming-and-going ()
  ;; A session's state set where no event says so: a turn launched, the
  ;; startup over, the connection gone, a resume, a restart for a selection.
  (romacs-agent-header-tests--with
    (let ((dir (make-temp-file "romacs-header-" t)) (live nil))
      (setf (romacs-agent-dir session) dir
            ;; No such socket, and a name short enough to be one.
            (romacs-agent-host-socket session) "/nonexistent/romacs-agent.sock")
      ;; A supervisor ran it once: its journal is there.
      (write-region "" nil (expand-file-name "journal.jsonl" dir) nil 'silent)
      (unwind-protect
          (cl-letf (((symbol-function 'romacs-agent--check-config-dir) #'ignore)
                    ((symbol-function 'romacs-agent--check-companions) #'ignore)
                    ((symbol-function 'romacs-agent--launch) #'ignore)
                    ((symbol-function 'romacs-agent--refork) #'ignore)
                    ((symbol-function 'romacs-agent--drop-relays) #'ignore)
                    ((symbol-function 'romacs-agent--caught-up-p) #'ignore)
                    ((symbol-function 'romacs-agent--stop-then) (lambda (_session then) (funcall then)))
                    ((symbol-function 'process-live-p) (lambda (_) live)))
            (cl-flet ((shows (text) (string-search text (romacs-agent-header-tests--header))))
              ;; A turn launched: starting.
              (should-not (shows "Working"))
              (cl-letf (((symbol-function 'romacs-agent--attach) #'ignore))
                (romacs-agent--turn session "go"))
              (should (shows "Working  "))
              ;; No supervisor to attach to: detached.
              (romacs-agent--attach session 0)
              (should (shows "Detached  "))
              ;; Resumed: starting.
              (cl-letf (((symbol-function 'romacs-agent--attach) #'ignore))
                (romacs-agent-resume session))
              (should (shows "Working  "))
              ;; Its startup over with no turn to take up: idle.
              (setq live t)
              (setf (romacs-agent-caught-up session) t)
              (cl-letf (((symbol-function 'romacs-agent--harness-get)
                         (lambda (_session key) (and (eq key :next) (lambda (_) :ready)))))
                (romacs-agent--step session))
              (should-not (shows "Working"))
              ;; Its connection gone.
              (setq live nil)
              (let ((process (make-pipe-process :name "romacs-agent-header-tests" :noquery t)))
                (delete-process process)
                (process-put process 'romacs-agent session)
                (setf (romacs-agent-connection session) process)
                (romacs-agent--sentinel process "finished\n"))
              (should (shows "Detached  "))
              ;; Stopped here, its supervisor not answering: ended, which
              ;; no event says.
              (write-region "" nil (expand-file-name "stopped" dir) nil 'silent)
              (romacs-agent--attach session 0)
              (should (shows "Ended  "))
              (delete-file (expand-file-name "stopped" dir))
              ;; No journal: its supervisor never started, a failure no one
              ;; has seen yet, which outranks saying it never started.
              (delete-file (expand-file-name "journal.jsonl" dir))
              (romacs-agent--attach session 0)
              (should (shows "Failed  "))
              (should (eq (romacs-agent-state session) 'unstarted))
              ;; A selection its harness is restarted for: in effect, the
              ;; harness resuming, nothing waits.
              (setf (romacs-agent-pending-selection session)
                    (list :state 'armed :model "claude-sonnet-5-5" :effort "low"))
              (cl-letf (((symbol-function 'romacs-agent-resume) #'ignore))
                (romacs-agent--restart session))
              (should (shows " · low  "))
              (should (shows "  bypass"))
              (should-not (shows "→"))
              (romacs-agent--settle session)
              (should-not (shows "→"))))
        (delete-directory dir t)))))

(ert-deftest romacs-agent-header-follows-its-workers-and-glyphs ()
  (romacs-agent-header-tests--with
    (let ((child (romacs-agent--make :id "c" :harness 'codex :provider "codex" :title "task" :state 'running
                                     :options (list :parent romacs-agent-header-tests--id))))
      (puthash "c" child romacs-agent--sessions)
      (romacs-agent--index child)
      ;; Its workers' line, made at the end of a batch of their events.
      (romacs-agent-ui--children-changed session)
      (should (timerp romacs-agent-ui--children-timer))
      (cancel-timer romacs-agent-ui--children-timer)
      (romacs-agent-ui--children-flush)
      ;; Idle while a worker works: it waits on its workers.
      (should (string-search "Waiting on its workers  " (romacs-agent-header-tests--header)))
      (should (string-search "  1 threads live  " (romacs-agent-header-tests--header)))
      ;; Glyphs turned on: the line and the state are said by them.
      (setf (romacs-agent-state session) 'running)
      (cl-letf (((symbol-function 'char-displayable-p) (lambda (_) t))
                ((symbol-function 'romacs-agent-sessions) (lambda () (list session))))
        (unwind-protect
            (progn (customize-set-variable 'romacs-agent-glyphs t)
                   (should (string-suffix-p "✳ opus-5-5 · high  🛠️  bypass  🧵1  44%%" (romacs-agent-header-tests--header))))
          (customize-set-variable 'romacs-agent-glyphs nil))
        (should (string-suffix-p "✳ opus-5-5 · high  Working  bypass  1 threads live  44%%" (romacs-agent-header-tests--header))))
      ;; A font set that cannot draw the harness's icon: its name.
      (cl-letf (((symbol-function 'char-displayable-p) #'ignore)
                ((symbol-function 'romacs-agent-sessions) (lambda () (list session))))
        (run-hooks 'after-setting-font-hook)
        (should (string-prefix-p "claude opus-5-5 · high  Working" (romacs-agent-header-tests--header)))))))

(ert-deftest romacs-agent-changed-moves-views-only-with-the-state ()
  ;; A write no harness event says is a `changed' event: the chat's header
  ;; follows it, and the board's batch (rows, status bar, the board) runs
  ;; only when the session's state key moved.
  (romacs-agent-header-tests--with
    (cl-flet ((flush () (when (timerp romacs-agent-ui--children-timer)
                          (cancel-timer romacs-agent-ui--children-timer)
                          (romacs-agent-ui--children-flush))))
      (romacs-agent--raise session (list :type 'done :text "over" :seq 3))
      (flush)
      (should (string-search "Completed  " (romacs-agent-header-tests--header)))
      ;; An option changes no state: the header follows, the views do not.
      (romacs-agent--set-options session '(:effort "max"))
      (should (string-search " max  " (romacs-agent-header-tests--header)))
      (should-not romacs-agent-ui--children-timer)
      ;; Seen, its state moves from completed to idle: the views follow.
      (romacs-agent-mark-seen session)
      (should-not (string-search "Completed" (romacs-agent-header-tests--header)))
      (should (timerp romacs-agent-ui--children-timer))
      (flush))))

(ert-deftest romacs-agent-header-refreshes-a-workers-tooltip-without-a-count-change ()
  (romacs-agent-header-tests--with
    (dolist (worker '("First worker" "Next worker"))
      (setf (romacs-agent-children-summary session)
            (propertize "Workers" 'help-echo worker))
      (romacs-agent-ui--header-refresh session)
      (let ((at (string-search "Workers" header-line-format)))
        (should at)
        (should (equal (get-text-property at 'help-echo header-line-format)
                       worker))))))

(ert-deftest romacs-agent-header-and-composer-resolve-their-own-switch-keys ()
  (romacs-agent-header-tests--with
    (let ((chat (current-buffer)))
      (use-local-map (make-sparse-keymap))
      (keymap-set (current-local-map) "C-c 5" #'romacs-agent-chat-switch)
      (romacs-agent-log--header-show)
      (with-temp-buffer
        (use-local-map (make-sparse-keymap))
        (keymap-set (current-local-map) "C-c 6" #'romacs-agent-composer-switch)
        (let* ((chip (romacs-agent-composer--chip (romacs-agent-ui-chip-of chat)))
               (hint (get-text-property 0 'help-echo chip)))
          (should (string-search "C-c 6" hint))
          (should-not (string-search "C-c 5" hint))))
      (should (string-search "C-c 5" (get-text-property 0 'help-echo header-line-format))))))

(ert-deftest romacs-agent-header-keys-follow-the-chat-and-menu ()
  (romacs-agent-header-tests--with
    (let ((romacs-agent-menu-map (make-sparse-keymap))
          (first (make-sparse-keymap))
          (second (make-sparse-keymap)))
      (keymap-set first "C-c 1" #'romacs-agent-chat-switch)
      (keymap-set second "C-c 2" #'romacs-agent-chat-switch)
      (keymap-set second "C-c 3" #'romacs-agent-log-interrupt)
      (keymap-set romacs-agent-menu-map "a" #'romacs-agent-chat-cancel-resume)
      (setf (romacs-agent-options session) '(:resume-at 1000)
            (romacs-agent-state session) 'running
            (romacs-agent-turn-start session) (float-time))
      (use-local-map first)
      (romacs-agent-log--header-show)
      (should (string-search "C-c 1" (get-text-property 0 'help-echo header-line-format)))
      ;; Neither editing a map nor replacing the active map changes SESSION.
      (use-local-map second)
      (romacs-agent-log--header-show)
      (should (string-search "C-c 2" (get-text-property 0 'help-echo header-line-format)))
      (should (string-search "C-c 3 stops" header-line-format))
      (keymap-unset second "C-c 2")
      (keymap-set second "C-c 4" #'romacs-agent-chat-switch)
      (keymap-unset romacs-agent-menu-map "a")
      (keymap-set romacs-agent-menu-map "b" #'romacs-agent-chat-cancel-resume)
      (romacs-agent-log--header-show)
      (should (string-search "C-c 4" (get-text-property 0 'help-echo header-line-format)))
      (let* ((at (string-search (format-time-string "%H:%M" 1000) header-line-format))
             (hint (get-text-property at 'help-echo header-line-format))
             (key (string-search "b in the actions menu" hint)))
        (should key)
        (should (eq 'help-key-binding (get-text-property key 'face hint)))))))

(ert-deftest romacs-agent-header-unchanged-is-not-written ()
  (romacs-agent-header-tests--with
    (let ((shown header-line-format))
      ;; Events that change nothing the header reads: a streamed delta, a
      ;; token count inside the same percent, a selection's bookkeeping.
      (romacs-agent--raise session (list :type 'usage :context-used 441000))
      (romacs-agent--raise session (list :type 'status :text "requesting"))
      (romacs-agent--changed session)
      (romacs-agent-ui--header-refresh session)
      (should (eq header-line-format shown))
      (should (= written 0))
      ;; Its views were told its state already: the board's batch waits on nothing.
      (should-not (timerp romacs-agent-ui--children-timer))
      ;; Made again, it reads the same: not written.
      (setq romacs-agent-log--header-made nil)
      (romacs-agent-ui--header-refresh session)
      (should (eq header-line-format shown))
      (should (= written 0))
      ;; A copy a journal is replayed into is not the chat's session.
      (let ((scratch (romacs-agent--scratch session)))
        (setf (romacs-agent-state scratch) 'running)
        (romacs-agent--changed scratch)
        (should (eq header-line-format shown)))
      ;; A change is written once.
      (romacs-agent--raise session (list :type 'usage :context-used 600000))
      (should-not (eq header-line-format shown))
      (should (= written 1)))))

(ert-deftest romacs-agent-header-is-one-line-for-every-window ()
  ;; Nothing of the header is a window's: two windows of one chat, one too
  ;; narrow for it, are handed the same string, which display clips where
  ;; each ends.  So what matters most comes first: what it runs on, the
  ;; chip the composer shows too, then its state.
  (romacs-agent-header-tests--with
    (romacs-agent--raise session (list :type 'input :text "go" :time (float-time)))
    (romacs-agent--raise session (list :type 'mode :permission-mode "acceptEdits"))
    ;; Then the chat's own: how long the turn has run, and how to stop it.
    (should (string-prefix-p (concat (romacs-agent-ui--harness-icon 'claude) " opus-5-5 · high  Working  edits  44%%  ")
                             (romacs-agent-header-tests--header)))
    (save-window-excursion
      (delete-other-windows)
      (switch-to-buffer chat)
      (let* ((wide (selected-window))
             (narrow (split-window wide (- (window-total-width wide) 14) t)))
        (should (< (window-body-width narrow) (string-width header-line-format) (window-body-width wide)))
        ;; The header changes; then what runs before a redisplay runs, in
        ;; the host's order (prepare_menu_bars, then the window change
        ;; functions, which see the split): nothing writes to a window.
        (romacs-agent--raise session (list :type 'mode :permission-mode "default"))
        (redisplay--pre-redisplay-functions nil)
        (romacs--run-window-change-functions)
        (dolist (window (list wide narrow))
          (should-not (seq-some (lambda (parameter) (stringp (cdr parameter))) (window-parameters window)))
          (should (eq (buffer-local-value 'header-line-format (window-buffer window)) header-line-format)))))))

(ert-deftest romacs-agent-header-says-every-harness-s-mode-alike ()
  ;; Each harness names its permission modes its own way; the header says
  ;; them in the same five words, each in its colour, else a shadowed "?".
  (cl-flet ((codex (json) (romacs-agent--codex-mode-kind
                           (romacs-agent--codex-mode (json-parse-string json))))
            (shown (session)
              (let ((text (romacs-agent-ui--header-text (romacs-agent-ui--header-inputs session))))
                (string-match "  \\([a-z?]+\\)\\'" text)
                (list (match-string-no-properties 1 text)
                      (get-text-property (match-beginning 1) 'face text)))))
    (should (equal (mapcar #'romacs-agent--claude-mode-kind
                           '("bypassPermissions" "auto" "default" "acceptEdits" "plan" "dontAsk"))
                   '(bypass auto ask edits plan nil)))
    (should (eq (codex "{\"approvalPolicy\":\"never\",\"sandbox\":{\"type\":\"dangerFullAccess\"},\"approvalsReviewer\":\"user\"}")
                'bypass))
    (should (eq (codex "{\"approvalPolicy\":\"on-request\",\"sandbox\":{\"type\":\"dangerFullAccess\"},\"approvalsReviewer\":\"auto_review\"}")
                'auto))
    (should (eq (codex "{\"approvalPolicy\":\"on-request\",\"sandbox\":{\"type\":\"workspaceWrite\"}}") 'edits))
    (should (eq (codex "{\"approvalPolicy\":\"untrusted\",\"sandbox\":{\"type\":\"readOnly\"}}") 'ask))
    (should-not (romacs-agent--codex-mode (json-parse-string "{\"model\":\"gpt\"}")))
    (let ((romacs-agent-glyphs nil)
          (session (romacs-agent--make :id "S-mode" :harness 'codex :provider "codex" :state 'idle
                                       :model "gpt-6.2-sol")))
      ;; A Codex that has not said its mode yet.
      (should (equal (shown session) '("?" romacs-agent-mode-unknown)))
      (setf (romacs-agent-permission-mode session) "never dangerFullAccess user")
      (should (equal (shown session) '("bypass" romacs-agent-mode-bypass)))
      (setf (romacs-agent-options session) '(:plan t))
      (should (equal (shown session) '("plan" romacs-agent-mode-plan))))))

(ert-deftest romacs-agent-header-reports-harness-speed-separately ()
  (romacs-agent-header-tests--with
    (cl-flet ((chip () (romacs-agent-ui--chip (romacs-agent-ui--header-inputs session))))
      (let ((normal (chip)))
        (dolist (label '("fast" "ultrafast" "standard"))
          (romacs-agent--apply-driver-state session (list :speed label))
          (should (equal (chip) (if (equal label "standard") normal (concat normal " speed " label))))
          (should (string-search (concat "speed " label) (get-text-property 0 'help-echo (chip)))))
        (romacs-agent--apply-driver-state session '(:speed nil))
        (should (equal (chip) normal))))))

(provide 'romacs-agent-header-tests)
;;; romacs-agent-header-tests.el ends here
