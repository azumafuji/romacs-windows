;;; romacs-agent-picker-tests.el --- Choosing what a session runs on -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
(require 'ert)
(require 'cl-lib)
(require 'romacs-mcp)

;; Loading romacs-agent installs romacs-agent-tools: the endpoint's
;; registrations are left as they were.
(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent)
  (require 'romacs-agent-tools)
  (require 'romacs-agent-ui)
  (require 'romacs-agent-board)
  (require 'romacs-agent-menu))

;; These tests start no supervisor or harness: the build's own (beside the
;; binary) are not needed to make a session.
(advice-add 'romacs-agent--check-companions :override #'ignore)

(defmacro romacs-agent-picker--with (bindings &rest body)
  "BODY in a private state directory, with `root' its temporary root and
`program' an executable there; BINDINGS, of `let*', see them."
  (declare (indent 1))
  `(let* ((root (make-temp-file "romacs-picker-" t))
          (program (expand-file-name "fake-claude" root))
          (process-environment (cons (concat "XDG_STATE_HOME=" root) process-environment))
          (romacs-agent--models-probes (make-hash-table :test #'equal))
          ,@bindings)
     (ignore program)
     (with-temp-file program (insert "#!/bin/sh\n"))
     (set-file-modes program #o755)
     (unwind-protect (progn ,@body)
       (delete-directory root t))))

(defun romacs-agent-picker--answer (&rest models)
  "An `initialize' answer of MODELS, as Claude Code gives it."
  (let ((answer (romacs-mcp--object "models" (vconcat models)
                                    "account" (romacs-mcp--object "email" "someone@example.org"))))
    answer))

(defun romacs-agent-picker--model (value resolved label &optional efforts)
  (let ((model (romacs-mcp--object "value" value "resolvedModel" resolved "displayName" label)))
    (when efforts (puthash "supportedEffortLevels" (vconcat efforts) model))
    model))

(ert-deftest romacs-agent-picker-claude-models ()
  ;; The default alias is no model; an alias goes by what it resolves to.
  (should (equal (romacs-agent--claude-models
                  (romacs-agent-picker--answer
                   (romacs-agent-picker--model "default" "claude-opus-5-5" "Default (recommended)" '("low"))
                   (romacs-agent-picker--model "opus" "claude-opus-5-5" "Opus 5.5" '("low" "max"))
                   (romacs-agent-picker--model "claude-haiku-4-5" "claude-haiku-4-5" "Haiku 4.5")))
                 '(("claude-opus-5-5" :label "Opus 5.5" :efforts ("low" "max"))
                   ("claude-haiku-4-5" :label "Haiku 4.5" :efforts nil))))
  (should-not (romacs-agent--claude-models (romacs-mcp--object))))

(ert-deftest romacs-agent-picker-a-json-write-takes-no-other-writer-s-file ()
  ;; Another process writing the same file at once (a temporary of its
  ;; own beside it): this write neither takes nor removes that one.
  (let* ((dir (make-temp-file "romacs-json-" t)) (file (expand-file-name "models.json" dir))
         (other (concat file ".tmp")))
    (unwind-protect
        (progn
          (with-temp-file other (insert "theirs"))
          (romacs-agent--write-json file (romacs-mcp--object "a" 1))
          (should (equal (gethash "a" (romacs-agent--read-json file)) 1))
          (should (equal (with-temp-buffer (insert-file-contents other) (buffer-string)) "theirs"))
          ;; None of its own left behind.
          (should (equal (directory-files dir nil "\\.tmp\\'") '("models.json.tmp"))))
      (delete-directory dir t))))

(ert-deftest romacs-agent-picker-models-not-kept-are-in-no-one-s-way ()
  ;; The models cache not written (its file taken by another writer, a
  ;; full disk): reported, never signalled into the answer it came in.
  (romacs-agent-picker--with
      ((romacs-agent-providers `(("claude" :program ,program))))
    (cl-letf (((symbol-function 'romacs-agent--write-json) (lambda (&rest _) (error "Taken"))))
      (romacs-agent--keep-models (romacs-agent--configured "claude") '(("a" :label "A"))))))

(ert-deftest romacs-agent-picker-models-merge ()
  (romacs-agent-picker--with
      ((romacs-agent-providers `(("claude" :program ,program)))
       (romacs-agent-models '((claude ("a" :label "Seed A" :efforts ("low" "high") :default-effort "high")
                                      ("b" :label "Seed B" :efforts ("low"))))))
    (romacs-agent--keep-models (romacs-agent--configured "claude")
                               '(("a" :label "Reported A" :efforts ("low")) ("c" :label "Reported C")
                                 ("b" :label "Reported B" :efforts nil)))
    (let ((instance (romacs-agent--configured "claude")))
      ;; What the harness says goes first; the catalogue fills in the rest.
      (let ((rows (romacs-agent--models instance)))
        (should (equal (mapcar #'car rows) '("a" "c" "b")))
        (should (equal (plist-get (cdr (assoc "a" rows)) :label) "Reported A"))
        (should (equal (plist-get (cdr (assoc "a" rows)) :efforts) '("low")))
        ;; The catalogue's default, gone from what the harness takes, is none.
        (should-not (plist-get (cdr (assoc "a" rows)) :default-effort))
        ;; No efforts reported stays none, whatever the catalogue says.
        (should-not (plist-get (cdr (assoc "b" rows)) :efforts)))
      ;; The instance's own go before both.
      (let ((rows (romacs-agent--models (append (list :models '(("c" :label "Mine"))) instance))))
        (should (equal (mapcar #'car rows) '("c" "a" "b")))
        (should (equal (plist-get (cdr (assoc "c" rows)) :label) "Mine")))
      ;; An effort the harness took away is not asked for or carried over.
      (should-not (romacs-agent--effort-fits-p instance "b" "low"))
      ;; Only the account's model rows are kept.
      (should-not (string-search "account" (with-temp-buffer
                                             (insert-file-contents (romacs-agent--models-file "claude"))
                                             (buffer-string))))
      ;; The same program, its file's time changed (a version manager's
      ;; shim never changes it; a new build may): still its own.
      (set-file-times program (time-add (current-time) 100))
      (should (equal (mapcar #'car (romacs-agent--models instance)) '("a" "c" "b")))
      ;; Another program: what was kept no longer holds.
      (let ((other (expand-file-name "other-claude" root)))
        (copy-file program other)
        (should (equal (mapcar #'car (romacs-agent--models (plist-put (copy-sequence instance) :program other)))
                       '("a" "b")))))))

(defun romacs-agent-picker--record-output (session line)
  "Fold LINE and collect the public events raised for SESSION."
  (let* ((events nil)
         (romacs-agent-event-functions
          (list (lambda (_ event) (push (romacs-agent--without event '(:seq :last :time)) events)))))
    (romacs-agent--record session (romacs-mcp--object "seq" (1+ (romacs-agent-seq session)) "out" line))
    (nreverse events)))

(ert-deftest romacs-agent-picker-the-run-s-initialize-brings-the-models ()
  (romacs-agent-picker--with
      ((session (romacs-agent--make :id "s" :harness 'claude :provider "claude" :caught-up t
                                    :driver-state (list :initialize "romacs-init-1")))
       (romacs-agent--sessions (let ((table (make-hash-table :test #'equal))) (puthash "s" session table) table))
       (romacs-agent-providers `(("claude" :program ,program))))
    (let* ((response (lambda (request-id body)
                       (romacs-mcp--object "type" "control_response"
                                           "response" (romacs-mcp--object "subtype" "success" "request_id" request-id
                                                                          "response" body))))
           (answer (romacs-agent-picker--answer (romacs-agent-picker--model "x" "model-x" "X" '("low")))))
      ;; Another's answer is nothing to keep.
      (should-not (romacs-agent-picker--record-output session (funcall response "other" answer)))
      (should-not (file-exists-p (romacs-agent--models-file "claude")))
      ;; Decoding alone leaves the cache unchanged.
      (romacs-agent--decode-driver-record session 'out (funcall response "romacs-init-1" answer))
      (should-not (file-exists-p (romacs-agent--models-file "claude")))
      ;; The run's own: its models kept, and the run is initialized.
      (should (equal (romacs-agent-picker--record-output session (funcall response "romacs-init-1" answer))
                     '((:type handshake :state (:initialized t)))))
      (should (assoc "model-x" (romacs-agent--models (romacs-agent--configured "claude")))))))

(ert-deftest romacs-agent-picker-a-replayed-initialize-keeps-nothing ()
  ;; The cache written while another program was configured: a journal
  ;; replayed in a copy (a batch process filling turns, a chat drawn
  ;; again) brings an old initialize, under that process's settings.
  ;; Kept, its stamp named the default program, and the configured one's
  ;; rows were gone from every picker.  Only the live session keeps.
  (romacs-agent-picker--with
      ((live (romacs-agent--make :id "s" :harness 'claude :provider "claude" :caught-up t))
       (copy (romacs-agent--make :id "s" :harness 'claude :provider "claude" :caught-up t
                                 :driver-state (list :initialize "romacs-init-1")))
       (romacs-agent--sessions (let ((table (make-hash-table :test #'equal))) (puthash "s" live table) table))
       (romacs-agent-providers `(("claude" :program ,program))))
    (romacs-agent--keep-models (romacs-agent--configured "claude") '(("kept" :label "Kept")))
    (let ((answer (romacs-agent-picker--answer (romacs-agent-picker--model "x" "model-x" "X" '("low")))))
      (should (equal (romacs-agent-picker--record-output
                      copy (romacs-mcp--object "type" "control_response"
                                               "response" (romacs-mcp--object "subtype" "success"
                                                                              "request_id" "romacs-init-1"
                                                                              "response" answer)))
                     '((:type handshake :state (:initialized t)))))
      (should (equal (mapcar #'car (romacs-agent--models (romacs-agent--configured "claude"))) '("kept"))))))

(ert-deftest romacs-agent-picker-refused-answer-keeps-nothing ()
  (romacs-agent-picker--with
      ((session (romacs-agent--make :id "s" :harness 'claude :provider "claude" :caught-up t
                                    :driver-state (list :initialize "r")))
       (romacs-agent--sessions (let ((table (make-hash-table :test #'equal))) (puthash "s" session table) table))
       (romacs-agent-providers `(("claude" :program ,program))))
    ;; Refused, it keeps nothing, yet the run goes on: messages are not held.
    (should (equal (romacs-agent-picker--record-output
                    session (romacs-mcp--object "type" "control_response"
                                                "response" (romacs-mcp--object "subtype" "error" "request_id" "r" "error" "no")))
                   '((:type handshake :state (:initialized t)))))
    (should-not (file-exists-p (romacs-agent--models-file "claude")))))

(ert-deftest romacs-agent-picker-rows ()
  (romacs-agent-picker--with
      ((claude (expand-file-name "claude" root))
       (romacs-agent-providers
        `(("claude" :display "Claude" :config-dir ,claude :program ,program :model "a" :effort "high")
          ("claude2" :display "Claude" :config-dir ,(expand-file-name "gone" root) :program ,program)
          ("claude3" :config-dir ,claude :program ,program :enabled nil)
          ("codex" :display "Codex" :config-dir ,claude :program ,program :model "b")))
       (romacs-agent-default-provider "codex")
       (romacs-agent-models '((claude ("a" :label "Model A" :efforts ("low" "high")))
                              (codex ("b" :label "Model B" :efforts ("medium") :default-effort "medium")))))
    (make-directory claude)
    ;; Each harness once, its pool its provider, the default's first.
    (let* ((rows (romacs-agent--picker-rows)) (texts (mapcar #'car rows)))
      (should (equal texts '("Codex · default" "Codex · Model B" "Claude Code · default" "Claude Code · Model A")))
      (should (equal (delete-dups (mapcar (lambda (row) (plist-get (cdr row) :provider)) rows)) '(codex claude)))
      (should (equal (plist-get (cdr (assoc "Claude Code · default" rows)) :note) "a · effort high")))
    ;; Accounts, asked for: the default instance first, the disabled not at all, alike ones apart.
    (let* ((rows (romacs-agent--picker-rows t)) (texts (mapcar #'car rows)))
      (should (equal texts '("Codex · default" "Codex · Model B" "Claude · default" "Claude · Model A"
                             "Claude (claude2) · default" "Claude (claude2) · Model A")))
      (should (equal (plist-get (cdr (assoc "Codex · default" rows)) :note) "b · effort medium"))
      (should (string-suffix-p "default" (plist-get (cdr (car rows)) :group)))
      (should (equal (plist-get (cdr (assoc "Claude · default" rows)) :note) "a · effort high"))
      (should (equal (plist-get (cdr (assoc "Claude · Model A" rows)) :note) "effort low...high"))
      (should (equal (plist-get (cdr (assoc "Claude (claude2) · default" rows)) :note) "dir missing"))
      (should (equal (plist-get (cdr (assoc "Claude · Model A" rows)) :model) "a"))
      (should-not (plist-get (cdr (assoc "Claude · default" rows)) :model)))))

(ert-deftest romacs-agent-picker-handoff-selects-model-within-current-pool ()
  (let ((session (romacs-agent--make :harness 'claude :provider "claude2"
                                     :options '(:effort "max")))
        selected)
    (cl-letf (((symbol-function 'romacs-agent-menu--session) (lambda () session))
              ((symbol-function 'romacs-agent--instance)
               (lambda (name harness)
                 (list :name name :harness harness :models '(("opus" :efforts ("high"))))))
              ((symbol-function 'romacs-agent-select)
               (lambda (&rest arguments) (setq selected arguments))))
      (romacs-agent-chat-handoff 'claude "opus" nil)
      (should (equal selected (list session "opus" nil "claude2"))))))

(defun romacs-agent-picker--reader (answers asked)
  "A `completing-read' giving ANSWERS in turn, each prompt, group and
affixation it saw pushed on the list in cell ASKED."
  (lambda (prompt table &rest _)
    (let* ((metadata (completion-metadata "" table nil))
           (group (completion-metadata-get metadata 'group-function))
           (affix (completion-metadata-get metadata 'affixation-function))
           (answer (pop (car answers))))
      (push (list prompt
                  (and group (funcall group answer nil))
                  (and affix (nth 2 (car (funcall affix (list answer)))))
                  (all-completions "" table))
            (car asked))
      answer)))

(ert-deftest romacs-agent-picker-handoff-asks-for-named-model-and-effort ()
  (romacs-agent-picker--with
      ((romacs-agent-providers `(("claude" :config-dir ,root :program ,program)
                                 ("codex" :config-dir ,root :program ,program)))
       (romacs-agent-models '((codex ("c" :label "C" :efforts ("low" "high") :default-effort "high"))))
       (session (romacs-agent--make :harness 'claude :provider "claude"))
       (answers (list (list "Codex · C" "low"))) (asked (list nil))
       selected)
    (cl-letf (((symbol-function 'romacs-agent--want-models) #'ignore)
              ((symbol-function 'romacs-agent-menu--session) (lambda () session))
              ((symbol-function 'completing-read) (romacs-agent-picker--reader answers asked))
              ((symbol-function 'read-string) (lambda (&rest _) "Continue"))
              ((symbol-function 'romacs-agent-menu--hand-off)
               (lambda (&rest args) (setq selected args))))
      (call-interactively #'romacs-agent-chat-handoff)
      (should (equal selected (list session "codex" "c" "Continue" "low")))
      (should (equal (nth 3 (cadr (car asked))) '("Codex · C")))
      (should (string-match-p "Effort.*high" (caar (car asked)))))))

(ert-deftest romacs-agent-picker-handoff-keeps-the-chat-buffer ()
  ;; Another harness: the same session goes on, so the chat stays its own,
  ;; its draft as it was.
  (let* ((romacs-agent-log--chats (make-hash-table :test #'equal))
         (source (romacs-agent--make :id "source" :title "Source" :harness 'claude :state 'idle))
         (buffer (romacs-agent-log-chat source t))
         (switched nil))
    (unwind-protect
        (with-current-buffer buffer
          (setq romacs-agent-log--filled t)
          (goto-char (point-max))
          (insert "Draft to keep")
          (cl-letf (((symbol-function 'romacs-agent--configured) (lambda (name) (list :name name :harness 'codex)))
                    ((symbol-function 'romacs-agent-switch-harness-soon)
                     (lambda (&rest args) (setq switched (butlast args)) 'now)))
            (romacs-agent-menu--hand-off source "codex" "astra" "Continue" "high"))
          (should (equal switched (list source "codex" "astra" "high" "Continue")))
          (should (eq romacs-agent-log--session source))
          (should (equal (romacs-agent-log--draft) "Draft to keep")))
      (kill-buffer buffer))))

(ert-deftest romacs-agent-picker-handoff-default-matches-the-path ()
  (romacs-agent-picker--with
      ((romacs-agent-providers `(("claude" :program ,program :effort "high")
                                 ("codex" :program ,program :effort "high")))
       (romacs-agent-models '((claude ("a" :efforts ("medium" "high") :default-effort "medium"))
                              (codex ("c" :efforts ("medium" "high") :default-effort "medium"))))
       (session (romacs-agent--make :harness 'claude :provider "claude" :options '(:model "a" :effort "high")))
       (fields (list :provider "claude" :model "a" :efforts '("medium" "high") :default-effort "medium"))
       answer selection)
    (cl-letf (((symbol-function 'romacs-agent-menu--session) (lambda () session))
              ((symbol-function 'romacs-agent--pick-row) (lambda (&rest _) (cons "model" fields)))
              ((symbol-function 'completing-read)
               (lambda (_ table &rest _)
                 (should (member answer (all-completions "" table)))
                 answer))
              ((symbol-function 'read-string) (lambda (&rest _) "Continue"))
              ((symbol-function 'romacs-agent-select) (lambda (&rest args) (setq selection args)))
              ((symbol-function 'romacs-agent-menu--hand-off) (lambda (&rest args) (setq selection args))))
      (setq answer "Default (medium)")
      (call-interactively #'romacs-agent-chat-handoff)
      (should (equal selection (list session "a" nil "claude")))
      (setq fields (plist-put (plist-put fields :provider "codex") :model "c")
            answer "Default (high)")
      (call-interactively #'romacs-agent-chat-handoff)
      (should (equal selection (list session "codex" "c" "Continue" nil))))))

(ert-deftest romacs-agent-picker-switch-routes-by-instance-and-harness ()
  ;; One list: its own account's model is selected, another account of its
  ;; harness takes the conversation there, another harness is switched to
  ;; once its turn ends.
  (romacs-agent-picker--with
      ((romacs-agent-providers `(("claude" :program ,program) ("claude2" :harness claude :program ,program)
                                 ("codex" :program ,program)))
       (session (romacs-agent--make :harness 'claude :provider "claude" :options '(:model "a" :effort "high")))
       (fields nil) (selected nil) (switched nil) (result t))
    (cl-letf (((symbol-function 'romacs-agent-menu--session) (lambda () session))
              ((symbol-function 'romacs-agent--pick-row) (lambda (&rest _) (cons "row" fields)))
              ((symbol-function 'romacs-agent-ui--current-effort) (lambda (_) "high"))
              ((symbol-function 'romacs-agent-select) (lambda (&rest args) (setq selected args) result))
              ((symbol-function 'romacs-agent-switch-harness-soon)
               (lambda (&rest args) (setq switched (butlast args)) 'soon)))
      ;; Its own account: the effort kept where the model takes it.
      (setq fields (list :provider "claude" :model "b" :efforts '("low" "high") :default-effort "low"))
      (call-interactively #'romacs-agent-chat-switch)
      (should (equal selected (list session "b" "high" "claude")))
      ;; Another account of its harness.
      (setq fields (list :provider "claude2" :model "a" :efforts '("low" "medium") :default-effort "medium"))
      (call-interactively #'romacs-agent-chat-switch)
      (should (equal selected (list session "a" "medium" "claude2")))
      (should-not switched)
      ;; Another harness: once its turn ends, told the default next prompt.
      (setq fields (list :provider "codex" :model "c" :efforts '("high") :default-effort "high") selected nil)
      (call-interactively #'romacs-agent-chat-switch)
      (should-not selected)
      (should (equal switched (list session "codex" "c" "high" nil)))
      ;; With a prefix argument, the effort is asked for.
      (setq fields (list :provider "claude" :model "b" :efforts '("low" "high") :default-effort "low"))
      (cl-letf (((symbol-function 'romacs-agent--read-effort) (lambda (efforts default) (should (equal default "high"))
                                                                (car efforts))))
        (let ((current-prefix-arg '(4))) (call-interactively #'romacs-agent-chat-switch)))
      (should (equal selected (list session "b" "low" "claude")))
      ;; Nothing to change: said so.
      (setq result nil)
      (let ((said nil))
        (cl-letf (((symbol-function 'message) (lambda (&rest args) (setq said (apply #'format args)))))
          (call-interactively #'romacs-agent-chat-switch))
        (should (equal said "Already on b · high"))))))

(ert-deftest romacs-agent-picker-switch-rows-note-the-current ()
  (romacs-agent-picker--with
      ((romacs-agent-providers `(("claude" :program ,program) ("codex" :program ,program)))
       (romacs-agent-models '((claude ("a" :efforts ("low" "high")) ("b")) (codex ("c"))))
       (session (romacs-agent--make :harness 'claude :provider "claude" :options '(:model "a"))))
    (let ((rows (romacs-agent-menu--switch-rows session)))
      ;; Named models only, every account's.
      (should (equal (mapcar (lambda (row) (plist-get (cdr row) :model)) rows) '("a" "b" "c")))
      (should (string-prefix-p "● now" (plist-get (cdar rows) :note)))
      (should-not (string-suffix-p " " (plist-get (cdar rows) :note)))
      (should-not (cl-some (lambda (row) (string-search "now" (plist-get (cdr row) :note))) (cdr rows)))
      ;; What runs, not what waits to.
      (setf (romacs-agent-pending-selection session) '(:state armed :model "b" :provider "claude"))
      (should (string-prefix-p "● now" (plist-get (cdar (romacs-agent-menu--switch-rows session)) :note))))))

(ert-deftest romacs-agent-picker-switch-has-its-keys ()
  (should (eq (keymap-lookup romacs-agent-log-mode-map "C-c C-m") #'romacs-agent-chat-switch))
  (should (eq (keymap-lookup romacs-agent-composer-mode-map "C-c C-m") #'romacs-agent-composer-switch))
  ;; A click on the composer's chip runs the composer's own.
  (should (eq (keymap-lookup romacs-agent-composer-mode-map "<remap> <romacs-agent-chat-switch>")
              #'romacs-agent-composer-switch)))

(ert-deftest romacs-agent-picker-reads-compatible-legacy-model-cache ()
  (romacs-agent-picker--with
      ((instance (list :name "claude" :program program))
       (cache (romacs-agent--models-file "claude")))
    (make-directory (file-name-directory cache) t)
    (let* ((path (file-truename program))
           (time (file-attribute-modification-time (file-attributes path)))
           (legacy (concat path " " (format-time-string "%s.%N" time)))
           (object (romacs-mcp--object "stamp" legacy "models" (vector (romacs-mcp--object "id" "opus")))))
      (romacs-agent--write-json cache object)
      (should (equal (caar (romacs-agent--models-kept instance)) "opus"))
      (puthash "stamp" (concat path " 0.000000000") object)
      (romacs-agent--write-json cache object)
      (should-not (romacs-agent--models-kept instance)))))

(ert-deftest romacs-agent-picker-selection ()
  (romacs-agent-picker--with
      ((romacs-agent-providers `(("claude" :config-dir ,root :program ,program)
                                 ("codex" :config-dir ,root :program ,program)))
       (romacs-agent-models '((claude ("a" :label "A" :efforts ("low" "high") :default-effort "high")
                                      ("b" :label "B" :efforts ("low")))
                              (codex ("c" :label "C"))))
       (answers (list nil)) (asked (list nil)))
    (cl-letf (((symbol-function 'completing-read) (romacs-agent-picker--reader answers asked)))
      ;; RET on a row: its model, no effort asked: the harness's.
      (setcar answers (list "Claude Code · A"))
      (should (equal (romacs-agent--read-selection nil) '(claude :model "a")))
      (pcase-let ((`(,prompt ,group ,note ,all) (car (car asked))))
        (should (string-match-p "Agent.*Claude Code · default" prompt))
        (should (string-prefix-p "Claude Code" group))
        (should (string-search "effort low...high" note))
        (should (equal (car all) "Claude Code · default")))
      ;; An instance's defaults: nothing named.
      (setcar answers (list "Codex · default"))
      (should (equal (romacs-agent--read-selection nil) '(codex)))
      ;; C-u asks for the effort, the model's default offered.
      (setcar answers (list "Claude Code · A" "low"))
      (setcar asked nil)
      (should (equal (romacs-agent--read-selection '(4)) '(claude :model "a" :effort "low")))
      (should (string-match-p "Effort.*high" (car (car (car asked)))))
      (should (equal (nth 3 (car (car asked))) '("low" "high")))
      ;; No default anywhere: not asked, the harness's own.
      (setcar answers (list "Claude Code · B"))
      (should (equal (romacs-agent--read-selection nil) '(claude :model "b")))
      ;; A model with no efforts asks none, even with C-u.
      (setcar answers (list "Codex · C"))
      (should (equal (romacs-agent--read-selection '(4)) '(codex :model "c"))))))

(ert-deftest romacs-agent-picker-one-instance-asks-nothing ()
  (romacs-agent-picker--with
      ((romacs-agent-providers `(("claude" :config-dir ,root :program ,program)
                                 ("codex" :config-dir ,root :program ,program :enabled nil)))
       (answers (list (list "Claude Code · default"))) (asked (list nil)))
    (cl-letf (((symbol-function 'completing-read) (romacs-agent-picker--reader answers asked)))
      (should (equal (romacs-agent--read-selection nil) '(claude)))
      (should-not (car asked))
      ;; C-u shows the palette anyway.
      (romacs-agent--read-selection '(4))
      (should (car asked)))))

(ert-deftest romacs-agent-picker-instance-effort-only-where-it-fits ()
  (romacs-agent-picker--with
      ((romacs-agent-providers `(("claude" :config-dir ,root :program ,program :model "a" :effort "xhigh")))
       (romacs-agent-models '((claude ("a" :efforts ("low" "xhigh")) ("b" :efforts ("low")))))
       (romacs-agent--sessions (make-hash-table :test #'equal))
       (made nil))
    (cl-letf (((symbol-function 'romacs-agent--create)
               (lambda (&rest fields) (setq made (plist-get fields :options)) (apply #'romacs-agent--make fields)))
              ((symbol-function 'romacs-agent--launch) #'ignore)
              ((symbol-function 'romacs-agent--attach) #'ignore)
              ((symbol-function 'romacs-agent--when-attached) #'ignore)
              ((symbol-function 'romacs-agent--argv) #'ignore))
      (romacs-agent-start root nil nil "claude" nil)
      (should (equal (plist-get made :model) "a"))
      (should (equal (plist-get made :effort) "xhigh"))
      ;; A model that does not take it is not started with it.
      (romacs-agent-start root nil nil "claude" '(:model "b"))
      (should (equal (plist-get made :model) "b"))
      (should-not (plist-get made :effort))
      ;; One the catalogue does not know: the user's word stands.
      (romacs-agent-start root nil nil "claude" '(:model "z"))
      (should (equal (plist-get made :effort) "xhigh")))))

(ert-deftest romacs-agent-picker-new-offers-the-exact-directory ()
  ;; A section or session in a repository's subdirectory: that directory,
  ;; not the repository's root.
  (romacs-agent-picker--with
      ((sub (file-name-as-directory (expand-file-name "repository/sub" root)))
       (offered nil) (started nil))
    (cl-letf (((symbol-function 'romacs-agent--project-default) (lambda () (expand-file-name "repository/" root)))
              ((symbol-function 'read-directory-name) (lambda (_prompt directory) (setq offered directory)))
              ((symbol-function 'romacs-agent--read-selection) (lambda (&rest _) '("claude")))
              ((symbol-function 'read-string) (lambda (_prompt) ""))
              ((symbol-function 'romacs-agent-start)
               (lambda (&rest _) (interactive) (setq started (called-interactively-p 'any)))))
      (with-temp-buffer
        (insert (propertize "row\n" 'romacs-list-row (list :kind 'project :cwd (directory-file-name sub))))
        (goto-char (point-min))
        (romacs-agent-board-new)
        (should (equal offered sub))
        (should started)
        ;; Off every section: the current project's.
        (goto-char (point-max))
        (romacs-agent-board-new)
        (should (equal offered (expand-file-name "repository/" root))))
      (let ((romacs-agent-log--session (romacs-agent--make :id "s" :cwd (directory-file-name sub))))
        (setq offered nil)
        (romacs-agent-chat-new)
        (should (equal offered sub))))))

(ert-deftest romacs-agent-picker-capabilities-list-models ()
  (romacs-agent-picker--with
      ((romacs-agent-providers `(("codex" :config-dir ,root :program ,program)))
       (romacs-agent-models '((codex ("c" :label "C" :efforts ("low" "high") :default-effort "low") ("d")))))
    (cl-letf (((symbol-function 'romacs-mcp-check-instance) #'ignore))
      (let* ((provider (aref (gethash "providers" (romacs-agent-tools--capabilities (romacs-mcp--object))) 0))
             (models (gethash "models" provider))
             (option (aref (gethash "options" (aref models 0)) 0)))
        (should (equal (gethash "id" (aref models 0)) "c"))
        (should (equal (gethash "id" option) "reasoningEffort"))
        (should (equal (gethash "values" option) ["low" "high"]))
        (should (equal (gethash "default" option) "low"))
        (should (equal (gethash "label" (aref models 1)) "d"))
        (should (equal (gethash "options" (aref models 1)) []))))))

(provide 'romacs-agent-picker-tests)
;;; romacs-agent-picker-tests.el ends here
