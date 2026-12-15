;;; romacs-agent-ui-marks.el --- An agent state's faces and marks -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; The faces a session's states are drawn in, and their marks: each
;; state key (`romacs-agent-ui--states') falls in one kind, and each kind
;; has one mark, the same in every view of agents: the board's rows, a
;; chat's chips, a worker summary's counts.

;;; Code:

(require 'cl-lib)
(require 'seq)
(require 'subr-x)
(require 'romacs-working)
(require 'romacs-agent-glyphs)

;;; A state's face

(defface romacs-agent-rule '((t :inherit romacs-ui-rule))
  "The rule closing a turn and above the composer: the kit's rule colour.")

(defface romacs-agent-running '((t :inherit romacs-working-running))
  "What is running: a tool's mark, the live rule.  The working thread's
colour, which no theme's syntax faces can make read as an error.")
(defface romacs-agent-dim '((t :inherit shadow))
  "Settled rows, thinking, folded output and metadata.")
(defface romacs-agent-done '((t :inherit success))
  "A settled mark.")
(defface romacs-agent-approval '((t :inherit romacs-working-waiting :weight bold))
  "An approval the harness waits for.")
(defface romacs-agent-error '((t :inherit error))
  "A failed tool call or turn.")
(defface romacs-agent-limited '((t :inherit warning))
  "A session stopped at its account's usage limit.")

;;; Messages and delegations

(defface romacs-agent-delegate '((t :inherit romacs-working-running))
  "Face of a delegated task's title: the theme's colour for work, never a
syntax face's, which a theme may draw as red as an error.")
(defface romacs-agent-message '((t :inherit romacs-working-running))
  "The other session on a message's row: its sender, or the one it goes
to; the theme's colour for work, never a syntax face's.")
(defface romacs-agent-message-bar '((t :inherit romacs-working-running))
  "The bar before each line of a message between sessions.")
(defface romacs-agent-ui-sent '((t :inherit shadow :slant italic))
  "A message this chat sent another thread: set apart from words for the
user.")

;;; Header faces

(defface romacs-agent-model '((t :inherit font-lock-type-face))
  "The model in a chat's header.")
(defface romacs-agent-model-next '((t :inherit romacs-agent-model :slant italic))
  "The model a session switches to once its turn ends.")
(defface romacs-agent-model-was '((t :inherit shadow))
  "The model a session runs on while a switch away from it waits.")
(defface romacs-agent-effort '((t :weight bold))
  "A reasoning effort; each level's face inherits it.")
(defface romacs-agent-effort-default '((t :inherit shadow))
  "No effort named: the harness's own.")
(defface romacs-agent-effort-low '((t :inherit (romacs-agent-effort success))) "Effort low.")
(defface romacs-agent-effort-medium '((t :inherit (romacs-agent-effort font-lock-constant-face))) "Effort medium.")
(defface romacs-agent-effort-high '((t :inherit romacs-agent-effort)) "Effort high.")
(defface romacs-agent-effort-xhigh '((t :inherit (romacs-agent-effort warning))) "Effort xhigh.")
(defface romacs-agent-effort-max '((t :inherit (romacs-agent-effort error))) "Effort max.")
(defface romacs-agent-effort-ultra '((t :inherit (romacs-agent-effort error) :underline t)) "Effort ultra.")
(defface romacs-agent-context '((t :inherit font-lock-number-face))
  "Context tokens in a chat's header.")
(defface romacs-agent-mode-bypass '((t :inherit error :weight normal))
  "A chat's header: its harness asks nothing.")
(defface romacs-agent-mode-auto '((t :inherit warning :weight normal))
  "A chat's header: a reviewer answers what its harness asks.")
(defface romacs-agent-mode-ask '((t :inherit success :weight normal))
  "A chat's header: its harness asks the user.")
(defface romacs-agent-mode-edits '((t :inherit font-lock-type-face))
  "A chat's header: its harness edits files unasked, and asks the rest.")
(defface romacs-agent-mode-plan '((t :inherit font-lock-keyword-face :weight bold))
  "A chat's header: its harness plans and changes nothing.")
(defface romacs-agent-mode-unknown '((t :inherit shadow))
  "A chat's header: its harness's permission mode not known.")
(defface romacs-agent-speed '((t :weight normal)) "A faster service tier reported by a harness.")

;;; A state's mark

;; One mark for each kind of state, the same in every view of agents (the
;; board's rows, a chat's chips): what waits for the user ◆, failed ✗,
;; at its usage limit ⏰, working ●, done ✓, nothing more ·.

(defface romacs-agent-chip '((t :weight bold :inverse-video t))
  "A state chip: a short word on its state's colour, set off from text.")
(defface romacs-agent-chip-done '((t :inherit (success romacs-agent-chip)))
  "A chip of something that finished well.")
(defface romacs-agent-chip-failed '((t :inherit (error romacs-agent-chip)))
  "A chip of something that failed.")
(defface romacs-agent-chip-working '((t :inherit (romacs-working-running romacs-agent-chip)))
  "A chip of something still working.")
(defface romacs-agent-chip-you '((t :inherit (romacs-working-waiting romacs-agent-chip)))
  "A chip of something waiting for the user.")
(defface romacs-agent-chip-limited '((t :inherit (warning romacs-agent-chip)))
  "A chip of something stopped at its account's usage limit.")
(defconst romacs-agent-ui--marks
  '((you chip-you romacs-agent-approval romacs-agent-chip-you "needs you")
    (failed failed romacs-agent-error romacs-agent-chip-failed "failed")
    (limited limited romacs-agent-limited romacs-agent-chip-limited "at its limit")
    (working chip-working romacs-agent-running romacs-agent-chip-working "working")
    (done ok romacs-agent-done romacs-agent-chip-done "done")
    (idle task-idle romacs-agent-dim nil "idle"))
  "Each kind of state (`romacs-agent-ui--chip-kind') as (KIND MARK FACE
CHIP-FACE WORD), MARK its glyph's role (`romacs-agent-glyph-alist'),
what wants the user first: the one mark every view of agents says it
by.")

(defun romacs-agent-ui--chip-kind (key)
  "The kind of state KEY (`romacs-agent-ui--states'): `you' waits for the
user, `failed', `limited' at its usage limit, `working', `done' finished
well and unseen, `idle' says nothing more."
  (pcase key
    ((or 'approval 'question) 'you)
    ((or 'failed 'unstarted) 'failed)
    ('limited 'limited)
    ((or 'working 'watching 'waiting 'queued) 'working)
    ('completed 'done)
    (_ 'idle)))

(defun romacs-agent-ui--mark (kind)
  "KIND's mark (`romacs-agent-ui--marks') in its face, its word on hover."
  (pcase-let ((`(,_ ,mark ,face ,_ ,word) (assq kind romacs-agent-ui--marks)))
    (propertize (romacs-agent-glyph mark) 'face face 'help-echo word)))

(defun romacs-agent-ui--kind-counts (keys)
  "State KEYS as each kind's mark and count, what wants the user first
\(◆1 ●2 ✗1 ✓3), or nil when none counts; `idle' is not counted."
  (let ((kinds (mapcar #'romacs-agent-ui--chip-kind keys)))
    (and-let* ((parts (delq nil (mapcar (lambda (entry)
                                          (let ((count (cl-count (car entry) kinds)))
                                            (and (> count 0) (not (eq (car entry) 'idle))
                                                 (concat (romacs-agent-ui--mark (car entry))
                                                         (propertize (number-to-string count) 'face (nth 2 entry))))))
                                        romacs-agent-ui--marks))))
      (string-join parts " "))))

;;; State labels and counts

(defun romacs-agent-ui--glyph (role word face)
  "The mark of ROLE, or WORD where glyphs are off or it cannot be drawn,
in FACE, with WORD's hover text or WORD itself as help."
  (let ((glyph (romacs-agent-glyph role)))
    (propertize (if (and romacs-agent-glyphs (romacs-agent-ui--drawable-p glyph)) glyph word)
                'face face 'help-echo (or (get-text-property 0 'help-echo word) word))))

(defun romacs-agent-ui--drawable-p (glyph)
  "Whether the frame can draw GLYPH, a mark of one or more characters:
each character, but the joiners and variation selectors between them."
  (and (not (string-empty-p glyph))
       (seq-every-p (lambda (c) (or (memq c '(#x200D #xFE0E #xFE0F)) (char-displayable-p c))) glyph)))

(defun romacs-agent-ui--label (state)
  "STATE's glyph (`romacs-agent-ui--glyph'), or nil for a state without one."
  (pcase-let ((`(,_ ,glyph ,word ,face) state))
    (and glyph (romacs-agent-ui--glyph glyph word face))))

(defun romacs-agent-ui--count (state count)
  "COUNT of what is in STATE: its glyph and the count, else the count and
its word."
  (pcase-let* ((`(,_ ,glyph ,word ,face) state)
               (shown (romacs-agent-ui--glyph glyph word face))
               (word (downcase word)))
    (propertize (if (equal (substring-no-properties shown) (nth 2 state)) (format "%d %s" count word)
                  (format "%s%d" (romacs-agent-glyph glyph) count))
                'face face 'help-echo (format "%d %s" count word))))

(provide 'romacs-agent-ui-marks)
;;; romacs-agent-ui-marks.el ends here
