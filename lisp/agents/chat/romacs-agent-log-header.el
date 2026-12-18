;;; romacs-agent-log-header.el --- Chat headers and the composer's model chip  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; The chat keeps its header as a string.  Rebuild it on changes to
;; the session or its workers.  Redisplay only has to draw the result.
;; The composer reads the same chip from its chat buffer.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'romacs-key-hint)
(require 'romacs-agent-core)
(require 'romacs-agent-drivers)
(require 'romacs-agent-status)
(require 'romacs-agent-summary)
(require 'romacs-agent-selection)
(require 'romacs-agent-ui-marks)
(require 'romacs-agent-glyphs)
(require 'romacs-agent-log-core)
(require 'romacs-agent-composer)

(defun romacs-agent-ui--context-share (used window)
  "Rounded percentage of WINDOW tokens USED, or nil if unknown."
  (and (numberp used) (numberp window) (> window 0)
       (round (* 100.0 (/ used (float window))))))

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
          :glyphs romacs-agent-glyphs :bindings (romacs-key-hint-generation))))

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

;; A pending harness change exists only while the renewal handler is
;; installed. Reading a transcript must not install that handler.
(declare-function romacs-agent-renew-pending-switch "romacs-agent-renew" (session))

(defun romacs-agent-ui--switch-of (session)
  "What SESSION switches to once it can, a plist (:harness :provider
:model :effort), or nil: a selection armed (`romacs-agent-select'), or
another harness at its turn's end (`romacs-agent-renew-pending-switch')."
  (or (when-let* ((switch (romacs-agent-pending-selection session))
                  ;; In effect already, its harness coming back.
                  ((not (eq (plist-get switch :state) 'resuming))))
        (list :harness (romacs-agent-harness session) :provider (plist-get switch :provider)
              :model (plist-get switch :model) :effort (plist-get switch :effort)))
      (and (featurep 'romacs-agent-renew)
           (romacs-agent-renew-pending-switch session))))

;;; The model chip shared by chat header and composer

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
            (when (featurep 'romacs-agent-menu) "\nClick to switch model or harness"))))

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
                   (plist-get inputs :effort) (plist-get inputs :switch) (plist-get inputs :speed)
                   (plist-get inputs :glyphs) (featurep 'romacs-agent-menu))))
    (unless (equal key (car romacs-agent-ui--chip))
      (setq romacs-agent-ui--chip (cons key (apply #'romacs-agent-ui--chip-text (butlast key 2)))))
    (cdr romacs-agent-ui--chip)))

(defun romacs-agent-ui--resume (time)
  (propertize (concat (romacs-agent-glyph 'resume) (format-time-string "%H:%M" time))
              'face 'warning 'help-echo
              (if (featurep 'romacs-agent-menu)
                  (romacs-key-hint
                   "Resumes at the next limit reset. \\<romacs-agent-menu-map>\\[romacs-agent-chat-cancel-resume] in the actions menu cancels it.")
                "Resumes at the next limit reset.")))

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
           (list (romacs-agent-ui-chip-copy (romacs-agent-ui--chip inputs) "\\[romacs-agent-chat-switch]")
                 (romacs-agent-ui--label (romacs-agent-ui--state-of state unit))
                 (romacs-agent-ui--mode mode mode-said)
                 (and resume (romacs-agent-ui--resume resume))
                 workers
                 (and share (propertize (format "%d%%" share) 'face 'romacs-agent-context))))
     "  ")))

(defun romacs-agent-log--header-inputs (session)
  "What SESSION's header reads (`romacs-agent-ui--header-inputs'), its
state as its summary says it when that summary is SESSION's: another
machine's mirror, or the session this editor has loaded.  A record no
registry holds (a transcript's, a copy) says its own, never asking the
store for a row on each tick."
  (romacs-agent-ui--header-inputs
   session (and (or (not (romacs-agent-log-source-commands-p romacs-agent-log--source))
                    (eq (romacs-agent-loaded (romacs-agent-id session)) session))
                (romacs-agent-log--summary))))

(defun romacs-agent-log--waiting-count ()
  "How many things wait on the user here: its approvals, and a plan offered."
  (+ (length romacs-agent-log--asks)
     (if (and romacs-agent-log--session (romacs-agent-plan-offer-waits romacs-agent-log--session)) 1 0)))

(defun romacs-agent-log--header-snapshot (session)
  "Read the values from SESSION and this chat that the header needs."
  (let* ((state (romacs-agent-state session))
         (pending (romacs-agent-log--waiting-count))
         (start (romacs-agent-turn-start session))
         (elapsed (and start (zerop pending) (memq state '(starting running))
                       (not (romacs-agent--background-waiting-p session))
                       (max 0 (round (- (float-time) start))))))
    (list (romacs-agent-log--header-inputs session) pending elapsed (eq state 'history))))

(defun romacs-agent-log--header-show ()
  "Make the header say what the session says now: a value, never a form,
so a redisplay runs no Lisp for it; made only when what it reads changed."
  (let ((inputs (romacs-agent-log--header-snapshot romacs-agent-log--session)))
    (unless (equal-including-properties inputs romacs-agent-log--header-made)
      (setq romacs-agent-log--header-made inputs)
      (let* ((chip romacs-agent-ui--chip)
             (header (string-replace "%" "%%" (apply #'romacs-agent-log--header inputs))))
        (unless (equal-including-properties header header-line-format)
          (setq header-line-format header)
          (force-mode-line-update))
        (when (and romacs-agent-log--floating (not (eq chip romacs-agent-ui--chip)))
          (romacs-agent-composer-refresh-header (current-buffer)))))))

(defun romacs-agent-log--header (inputs pending elapsed history)
  "Render the chat header from INPUTS, PENDING requests and ELAPSED seconds.
HISTORY says the chat shows a read-only transcript."
  (concat (romacs-agent-ui--header-text inputs)
          (when (> pending 0)
            (propertize (format "  %s %d wait%s on you" (romacs-agent-glyph 'asks) pending (if (= pending 1) "s" ""))
                        'face 'romacs-agent-log-ask))
          (when history
            (concat " read-only · "
                    (propertize (substitute-command-keys
                                 "\\<romacs-agent-history-text-map>\\[romacs-agent-history-resume-this]")
                                'face 'romacs-agent-log-header-key)
                    " resumes"))
          (when elapsed
            (concat (propertize (format "  %ds · " elapsed) 'face 'romacs-agent-log-note)
                    (romacs-key-hint "\\[romacs-agent-log-interrupt] stops" 'romacs-agent-log-note)))))

(provide 'romacs-agent-log-header)
;;; romacs-agent-log-header.el ends here
