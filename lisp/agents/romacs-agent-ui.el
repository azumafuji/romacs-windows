;;; romacs-agent-ui.el --- Agent view hooks and chat headers -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Romacs's own interface to agent sessions (romacs-agent.el), beside the
;; chat itself (romacs-agent-log.el, its menu romacs-agent-menu.el):
;;
;; - One state for a session (`romacs-agent-ui--state-key'), every view's:
;;   the header, the workers' rows and the agent board
;;   (romacs-agent-board.el, `romacs-agents').
;; - What runs under a session: its delegated sessions and its harness's
;;   own subagents, as rows, summarised in its header.
;; - A chat's header: harness, permission mode, model, context used.

;;; Code:
(require 'romacs-truncate)
(require 'romacs-ui-faces)
(require 'cl-lib)
(require 'romacs-agent)
(require 'romacs-agent-summary)
(require 'romacs-agent-status)
(require 'romacs-agent-workers)
(require 'romacs-agent-glyphs)
(require 'romacs-agent-ui-marks)
(require 'romacs-key-hint)
(require 'romacs-agent-rows)
(require 'romacs-agent-ask)
(require 'romacs-markdown)
(require 'romacs-agent-log)
(require 'romacs-agent-menu)

;;;###autoload
(defvar romacs-agents-map
  (let ((map (make-sparse-keymap)))
    (define-key map "n" #'romacs-agent-start)
    (define-key map "b" #'romacs-agent-switch)
    (define-key map "B" #'romacs-agent-switch-all)
    (define-key map "a" #'romacs-agents)
    map)
  "Global prefix map for starting and finding agent sessions.
\\{romacs-agents-map}")

;; Global, so under C-x (C-c C-<key> is a major mode's).  Its keys are plain
;; letters: gud's and edebug's under C-x C-a are control keys, and the
;; prefix maps merge.
;;;###autoload (define-key ctl-x-map "\C-a" romacs-agents-map)
;; gud binds its own global map on C-x C-a as it loads: the agents' map
;; goes under it, gud's keys first (LISP-GUD-PREFIX).
;;;###autoload (with-eval-after-load 'gud (unless (keymap-parent gud-global-map) (set-keymap-parent gud-global-map romacs-agents-map)))

(declare-function romacs-agents "romacs-agent-board" ())
(declare-function romacs-agent-switch "romacs-agent-switch" (&optional all))
(declare-function romacs-agent-switch-all "romacs-agent-switch" ())

;;; Faces

(defface romacs-agent-prompt '((t :inherit highlight :extend t))
  "A user's prompt in a chat: a band across the window, so what the user
said stands apart from what agents and sessions said.")
(defface romacs-agent-note '((t :inherit romacs-agent-dim :slant italic))
  "A note of what happened to the session (a compaction, a model switch, a
fork), said by no one: the quietest row.")
(defface romacs-agent-rule '((t :inherit romacs-ui-rule))
  "The rule closing a turn and above the composer: the kit's rule colour.")
;; `romacs-agent-dim' (`romacs-agent-ui-marks') derived with the chat's
;; other dim faces, now they are defined.
(romacs-agent-log--derive)
(defface romacs-agent-section '((t :inherit font-lock-function-name-face :weight bold))
  "A project heading on the home page.")
(defface romacs-agent-link '((t :inherit link))
  "Face of a link to a delegated task's thread.")
(defface romacs-agent-unread '((t :weight bold))
  "A session whose last turn ended since its chat was shown.")

;;; What the board and the header share

(require 'keymap-popup)
(require 'romacs-agent-diff)
(require 'romacs-agent-rollback)
(require 'romacs-agent-renew)
(require 'romacs-agent-handoff)
(require 'romacs-agent-idle)

(defalias 'romacs-agent-ui--tool-name #'romacs-agent-rows-name)

(defun romacs-agent-ui--context-share (used window)
  "How full a context of WINDOW tokens is with USED of them, as \"NN%\",
or nil when either is not known."
  (and (numberp used) (numberp window) (> window 0)
       (format "%d%%" (round (* 100.0 (/ used (float window)))))))

(add-hook 'romacs-agent-loaded-functions #'romacs-agent-ui--restore-workers)
(add-hook 'romacs-agent-event-functions #'romacs-agent-ui--on-event)
(add-hook 'romacs-agent-caught-up-functions #'romacs-agent-ui--caught-up)
(add-hook 'romacs-agent-replay-aborted-functions #'romacs-agent-ui--caught-up)
(add-hook 'romacs-agent-event-functions #'romacs-agent-ui--reparented)
(add-hook 'romacs-agent-restored-hook #'romacs-agent-ui--batch)

;;; The header
;;
;; A value, never a form: the buffer's `header-line-format' is the string
;; `romacs-agent-log--header-show' last made, so showing it runs no Lisp.
;; It is made where the board's views are told a session changed: after
;; each of the session's events (a `changed' one too, for what no harness
;; event says), when the batch remakes the session's rows, and when what
;; draws a glyph changes.  It makes and writes nothing while the header
;; would read the same.  The string is the whole line, the same for every
;; window: what depends on a window is display's, which clips the band
;; where the window ends.

(defun romacs-agent-ui--harness-icon (harness)
  (let* ((icon (or (plist-get (cdr (gethash harness romacs-agent--driver-table)) :icon) 'chip-working))
         ;; Keep the header-line glyph unstyled so it shares the band's default
         ;; face run; an extra span here costs ~5-8k per idle/tick expansion.
         (icon (if (symbolp icon) (romacs-agent-glyph icon) icon)))
    (if (romacs-agent-ui--drawable-p icon) icon (symbol-name harness))))

(defun romacs-agent-ui--effort (effort)
  "EFFORT for a person, in its level's face: one Romacs does not know in
`romacs-agent-effort', none as \"default\"."
  (if effort
      (let ((face (intern (concat "romacs-agent-effort-" effort))))
        (propertize effort 'face (if (facep face) face 'romacs-agent-effort)))
    (propertize "default" 'face 'romacs-agent-effort-default)))

(defun romacs-agent-ui--default-effort (session selection)
  "The model default for SELECTION, using SESSION's running model when known."
  (let* ((current (equal selection (romacs-agent--selection session)))
         (model (and current (romacs-agent-model session)))
         (reported (and current (plist-get (romacs-agent-driver-state session) :reported-effort))))
    (or (and reported (equal model (car reported)) (cdr reported))
        (romacs-agent--model-default-effort
         session (if model (plist-put (copy-sequence selection) :model model) selection)))))

(defvar-local romacs-agent-ui--header-default-effort nil
  "The chat's running model and catalogue state, with its default effort.")

(defun romacs-agent-ui--current-effort (session)
  "The effort to display for SESSION, without reading a catalogue per event."
  (or (plist-get (romacs-agent-options session) :effort)
      (let* ((selection (romacs-agent--selection session))
             (key (list selection (romacs-agent-model session) (romacs-agent-harness session)
                        (plist-get (romacs-agent-driver-state session) :reported-effort)
                        (gethash (romacs-agent-provider session) romacs-agent--models-probes)
                        romacs-agent-models (romacs-agent--providers))))
        (unless (equal key (car romacs-agent-ui--header-default-effort))
          (setq romacs-agent-ui--header-default-effort
                (cons key (romacs-agent-ui--default-effort session selection))))
        (cdr romacs-agent-ui--header-default-effort))))

(defun romacs-agent-ui--header-inputs (session &optional summary)
  "All that SESSION's header reads of it, a plist, with whether glyphs
are on: the header is made from it (`romacs-agent-ui--header-text'), and
made again when it differs.  Its state is as every view of it says it,
its SUMMARY's (`romacs-agent-summary'), when given."
  (let* ((key (if summary (romacs-agent-summary-state-key summary) (romacs-agent-ui--state-key session))))
    (list :harness (romacs-agent-harness session) :provider (romacs-agent-provider session)
          :mode (romacs-agent-mode-kind session) :mode-said (romacs-agent-permission-mode session)
          :model (romacs-agent-model session) :effort (romacs-agent-ui--current-effort session)
          :switch (romacs-agent-ui--switch-of session) :speed (plist-get (romacs-agent-driver-state session) :speed)
          :workers (romacs-agent-children-summary session)
          :share (romacs-agent-ui--context-share (romacs-agent-context-used session)
                                                 (romacs-agent-context-window session))
          :resume (romacs-agent-resume-time session)
          :state key :unit (and (eq key 'watching) (romacs-agent-watch-unit session))
          :glyphs romacs-agent-glyphs)))

(defun romacs-agent-ui--mode (kind said)
  "Permission mode KIND (`romacs-agent-mode-kind') as a chat's header
shows it, each in its colour, \"?\" when not known; SAID, the harness's
own name for it, on hover."
  (propertize (if kind (symbol-name kind) "?")
              'face (pcase kind
                      ('bypass 'romacs-agent-mode-bypass) ('auto 'romacs-agent-mode-auto)
                      ('ask 'romacs-agent-mode-ask) ('edits 'romacs-agent-mode-edits)
                      ('plan 'romacs-agent-mode-plan) (_ 'romacs-agent-mode-unknown))
              'help-echo (if said (format "Permission mode: %s" said) "Permission mode not known yet")))

(defun romacs-agent-ui--switch-of (session)
  "What SESSION switches to once it can, a plist (:harness :provider
:model :effort), or nil: a selection armed (`romacs-agent-select'), or
another harness at its turn's end (`romacs-agent-renew-pending-switch')."
  (or (when-let* ((switch (romacs-agent-pending-selection session))
                  ;; In effect already, its harness coming back.
                  ((not (eq (plist-get switch :state) 'resuming))))
        (list :harness (romacs-agent-harness session) :provider (plist-get switch :provider)
              :model (plist-get switch :model) :effort (plist-get switch :effort)))
      (romacs-agent-renew-pending-switch session)))

;;; The model chip shared by chat header and composer

(defvar-keymap romacs-agent-ui-chip-map
  :doc "Keys of a chat's chip: what it runs on."
  "<header-line> <mouse-1>" #'romacs-agent-ui-chip-click)

(defun romacs-agent-ui-chip-click (event)
  "Switch the model or harness of the chat whose chip EVENT clicked:
`romacs-agent-chat-switch', or what the clicked window's keys remap it to."
  (interactive "e")
  (with-selected-window (posn-window (event-start event))
    (call-interactively (or (command-remapping #'romacs-agent-chat-switch) #'romacs-agent-chat-switch))))

;; A mouse event's command: never one for M-x.
(put 'romacs-agent-ui-chip-click 'completion-predicate #'ignore)

(defun romacs-agent-ui--chip-model (harness model)
  "MODEL short (`romacs-agent-ui--instance'), \"...\" when not known yet."
  (let ((short (and model (romacs-agent-ui--instance nil harness model nil))))
    (if (or (null short) (string-empty-p short)) "..." short)))

(defun romacs-agent-ui--chip-side (glyph harness provider model effort face &optional whole)
  "Show GLYPH, PROVIDER, MODEL of HARNESS and EFFORT.
Use FACE throughout when WHOLE."
  (concat (and glyph (concat (if whole (propertize glyph 'face face) glyph) " "))
          (propertize (concat (and provider (concat provider " · "))
                              (romacs-agent-ui--chip-model harness model)) 'face face)
          (and effort (propertize " · " 'face 'romacs-agent-dim))
          (and effort (if whole (propertize effort 'face face) (romacs-agent-ui--effort effort)))))

(defun romacs-agent-ui--chip-help (harness provider model effort switch speed)
  "The chip's help: in full what it shows in short."
  (let ((said (lambda (harness provider model effort)
                (format "%s%s: %s, effort %s"
                        ;; A session not started yet may have none.
                        (cond ((gethash harness romacs-agent--driver-table) (romacs-agent--harness-display harness))
                              (harness (symbol-name harness))
                              (t "Agent"))
                        (if provider (format " (%s)" provider) "")
                        (or model "not reported yet") (or effort "the harness's own")))))
    (concat (funcall said harness provider model effort) (and speed (concat ", speed " speed))
            (and switch (concat "\nNext, once it can: "
                                (funcall said (plist-get switch :harness)
                                         (or (plist-get switch :provider)
                                             (and (eq (plist-get switch :harness) harness) provider))
                                         (or (plist-get switch :model) "its default")
                                         (plist-get switch :effort))))
            (substitute-command-keys
             "\n\\<romacs-agent-log-mode-map>mouse-1 or \\[romacs-agent-chat-switch]: switch model or harness"))))

(defun romacs-agent-ui--chip-text (harness provider model effort switch &optional speed)
  "The chip for HARNESS under PROVIDER on MODEL at EFFORT and reported
SPEED, followed by any pending SWITCH (`romacs-agent-ui--switch-of')."
  (let* ((next-harness (plist-get switch :harness))
         (other (and switch (not (eq next-harness harness))))
         (next-provider (plist-get switch :provider))
         (next-effort (plist-get switch :effort))
         ;; While a switch waits, what it leaves dims and where it goes reads first.
         (text (concat (romacs-agent-ui--chip-side (romacs-agent-ui--harness-icon harness) harness nil model effort
                                                   (if switch 'romacs-agent-model-was 'romacs-agent-model) switch)
                       (when (and speed (not (equal speed "standard")))
                         (let ((face (if switch 'romacs-agent-model-was 'romacs-agent-speed)))
                           (concat " " (romacs-agent-ui--glyph 'speed "speed" face)
                                   (propertize (concat " " speed) 'face face))))
                       (and switch
                            (concat (propertize " → " 'face 'romacs-agent-model-was)
                                    (romacs-agent-ui--chip-side
                                     (and other (romacs-agent-ui--harness-icon next-harness)) next-harness
                                     (and next-provider (not other) (not (equal next-provider provider)) next-provider)
                                     (or (plist-get switch :model) "default")
                                     ;; The effort its harness keeps is said once.
                                     (and (or other (not (equal next-effort effort)))
                                          ;; Left to the harness again, within it.
                                          (or next-effort (and (not other) "default")))
                                     'romacs-agent-model-next t))))))
    (add-text-properties 0 (length text)
                         (list 'help-echo (romacs-agent-ui--chip-help harness provider model effort switch speed)
                               'mouse-face 'highlight 'keymap romacs-agent-ui-chip-map)
                         text)
    text))

(defun romacs-agent-ui--chip (inputs)
  "The chip of INPUTS (`romacs-agent-ui--header-inputs'), made again only
when what it reads of them changed (`romacs-agent-ui--chip')."
  (let ((key (list (plist-get inputs :harness) (plist-get inputs :provider) (plist-get inputs :model)
                   (plist-get inputs :effort) (plist-get inputs :switch) (plist-get inputs :speed) (plist-get inputs :glyphs))))
    (unless (equal key (car romacs-agent-ui--chip))
      (setq romacs-agent-ui--chip (cons key (apply #'romacs-agent-ui--chip-text (butlast key)))))
    (cdr romacs-agent-ui--chip)))

(defun romacs-agent-ui-chip-of (chat)
  "The chip CHAT's header last showed, or nil."
  (cdr (buffer-local-value 'romacs-agent-ui--chip chat)))

(defun romacs-agent-ui--header-text (inputs)
  "A chat's header for INPUTS (`romacs-agent-ui--header-inputs'), only what
is worth a glance, what matters most first: what it runs on (its chip:
harness, model, effort and a switch waiting, where the composer shows it
too, never moved by what follows), its state, its permission mode, its
workers, and how full its context is.  The whole line: a window
too narrow for it shows its start, display clipping the band where the
window ends."
  (cl-destructuring-bind (&key mode mode-said workers share state unit resume &allow-other-keys)
      inputs
    (mapconcat
     #'identity
     (delq nil
           (list (romacs-agent-ui--chip inputs)
                 (romacs-agent-ui--label (romacs-agent-ui--state-of state unit))
                 (romacs-agent-ui--mode mode mode-said)
                 (and resume (propertize (concat (romacs-agent-glyph 'resume) (format-time-string "%H:%M" resume)) 'face 'warning
                                         'help-echo "Resumes by itself when its limit resets; z in the actions menu cancels"))
                 workers
                 (and share (propertize share 'face 'romacs-agent-context))))
     "  ")))

(defun romacs-agent-ui--models-reported (instance)
  "Refresh the default effort in chats of INSTANCE."
  (let ((provider (plist-get instance :name)))
    (dolist (buffer (buffer-list))
      (when-let* ((session (buffer-local-value 'romacs-agent-log--session buffer))
                  ((equal (romacs-agent-provider session) provider)))
        (with-current-buffer buffer
          (setq romacs-agent-ui--header-default-effort nil)
          (romacs-agent-log--header-show))))))

(add-hook 'romacs-agent-models-changed-functions #'romacs-agent-ui--models-reported)

(add-hook 'after-setting-font-hook #'romacs-agent-ui--glyphs-changed)
(add-hook 'romacs-agent-glyph-alist-changed-hook #'romacs-agent-ui--glyphs-changed)

;;; Words rows share

(defun romacs-agent-ui--ago (time)
  "How long ago TIME was, compactly."
  (if (not (numberp time)) ""
    (let ((seconds (max 0 (- (float-time) time))))
      (cond ((< seconds 60) "now")
            ((< seconds 3600) (format "%dm" (/ seconds 60)))
            ((< seconds 86400) (format "%dh" (/ seconds 3600)))
            (t (format "%dd" (/ seconds 86400)))))))

(defun romacs-agent-ui--instance (provider harness model default)
  "The model column: PROVIDER when not DEFAULT, then MODEL without its
HARNESS's prefix (claude-opus-5-5 is opus-5-5)."
  (let ((provider (and provider (not (equal provider default)) provider))
        (model (if (and model harness) (string-remove-prefix (concat (symbol-name harness) "-") model) model)))
    (mapconcat #'identity (delq nil (list provider model)) " · ")))

;; Loaded into a running session, its open chats' headers are this file's:
;; an older version's form names functions this one has changed.
(romacs-agent-ui--headers-remake)

(provide 'romacs-agent-ui)
;;; romacs-agent-ui.el ends here
