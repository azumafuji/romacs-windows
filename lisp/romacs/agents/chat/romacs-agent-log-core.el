;;; romacs-agent-log-core.el --- Core state, faces and writing for agent chats  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Chat faces, options, records and buffer-local state. The chat installs
;; bindings into the maps defined here. Transcript writes leave drafts
;; editable and shift composer undo positions together.

;;; Code:

(require 'cl-lib)
(require 'seq)
(require 'romacs-agent-glyphs)
(require 'romacs-agent-source)
(require 'romacs-key-hint)
(require 'romacs-working)

(declare-function romacs-agent-state "romacs-agent-core" (session))
(declare-function romacs-agent-summary "romacs-agent-summary" (id &optional source window))

(defcustom romacs-agent-log-output-lines 5
  "How many lines of a tool's output, or of its input, a chat shows
under its call; RET on it shows all of it."
  :type 'natnum :group 'romacs-agent)

(defcustom romacs-agent-log-output-width 96
  "How many columns of each line of a tool's output a chat shows under
its call, a longer one cut with an ellipsis: a line a screen row in a
window of ordinary width.  RET on it shows all of it."
  :type 'natnum :group 'romacs-agent)

(defcustom romacs-agent-log-row-width 96
  "Maximum columns for a chat's tool, worker and queued message rows.
A narrower window may wrap or truncate a row."
  :type 'natnum :group 'romacs-agent)

(defcustom romacs-agent-log-thinking-display 'summary
  "How agent reasoning is shown in a chat transcript.
`summary' shows a short preview of each reasoning block (up to
`romacs-agent-log-thinking-lines' lines and
`romacs-agent-log-thinking-width' columns) with an ellipsis; `full' shows
all reasoning; `hide' hides reasoning blocks completely."
  :type '(choice (const :tag "Short summary" summary)
                 (const :tag "Full reasoning" full)
                 (const :tag "Hidden" hide))
  :group 'romacs-agent)

(defcustom romacs-agent-log-thinking-lines 1
  "How many lines of a reasoning block show in `summary' display."
  :type 'natnum :group 'romacs-agent)

(defcustom romacs-agent-log-thinking-width 96
  "Maximum columns of the last visible line of a reasoning summary."
  :type 'natnum :group 'romacs-agent)

;;; Faces

(defface romacs-agent-log-prompt '((t :inherit bold))
  "A message the user sent.")
(defface romacs-agent-compose-sending '((t :inherit shadow))
  "The composer's prompt while its draft is sent, until its session answers.")
(defface romacs-agent-log-prompt-mark '((t :inherit (romacs-working-running bold)))
  "The mark before a message the user sent: the theme's colour for work.")
(defface romacs-agent-log-thinking '((t :inherit (shadow italic)))
  "What the agent thinks.")
(defface romacs-agent-log-tool '((t :inherit shadow))
  "A tool call's row within a turn.")
(defface romacs-agent-log-tool-failed '((t :inherit error))
  "A tool call whose harness reported failure.")
(defface romacs-agent-log-output '((t :inherit shadow))
  "A tool's output, and its input's lines.")

(defface romacs-agent-log-other '((t :inherit romacs-agent-log-note))
  "Earlier narration and messages from peers, between tools and replies.")

(defface romacs-agent-log-header-key '((t :inherit help-key-binding :weight bold))
  "A key the header names: the theme's key colour, bold, readable on the
header line.")

(defun romacs-agent-log--derive (&rest _)
  "Make a tool's output, a chat's dim words, its thinking and its rules
the theme's dim colour raised to 4.5:1 on its background, read, never
hidden; and a key the header names the theme's key colour raised to
4.5:1 on the header line.  Earlier prose uses 6.5:1.  A theme's or the
user's own spec still wins."
  (let ((colour (romacs-color-legible (face-foreground 'shadow nil t))))
    ;; A tool's output, every dim word of a chat's rows, its thinking and
    ;; a turn's end: read, 4.5:1.
    (pcase-dolist (`(,face . ,more) '((romacs-agent-log-output) (romacs-agent-dim) (romacs-agent-log-note)
                                      (romacs-agent-log-rule) (romacs-agent-log-tool)
                                      (romacs-agent-log-thinking :slant italic)))
      (when (facep face)
        (face-spec-set face (if colour `((t :foreground ,colour ,@more)) `((t :inherit shadow ,@more))) 'face-defface-spec))))
  (let ((prose (romacs-color-legible (face-foreground 'shadow nil t) nil 6.5)))
    (face-spec-set 'romacs-agent-log-other
                   (if prose `((t :foreground ,prose)) '((t :inherit romacs-agent-log-note)))
                   'face-defface-spec))
  (let* ((key (face-foreground 'help-key-binding nil t))
         (colour (and key (romacs-color-legible key (face-background 'header-line nil t)))))
    (face-spec-set 'romacs-agent-log-header-key
                   (if colour `((t :foreground ,colour :weight bold)) '((t :inherit help-key-binding :weight bold)))
                   'face-defface-spec)))

(add-hook 'enable-theme-functions #'romacs-agent-log--derive)
(add-hook 'disable-theme-functions #'romacs-agent-log--derive)
(defface romacs-agent-log-note '((t :inherit shadow))
  "A status line: what the harness or Romacs says of the session.")
(defface romacs-agent-log-queued '((t :inherit romacs-agent-log-note))
  "A message waiting for the turn under way to end.")
(defface romacs-agent-log-rule '((t :inherit shadow))
  "A turn's end, and the separator above the composer.")
(defface romacs-agent-log-rule-line '((t :inherit romacs-agent-log-rule :strike-through t :extend t))
  "The separator's rule: a line through its line's newline, extended to
each window's right edge.  What a window extends is drawn in the faces
that extend alone: the rule's colour is inherited, not merged.")
;; Its faces derived once its dim faces are defined.
(romacs-agent-log--derive)
(defface romacs-agent-log-ask '((t :inherit romacs-working-waiting :extend t :weight bold))
  "An approval or a question that waits on the user.")
(defface romacs-agent-log-allowed '((t :inherit success))
  "An answer that allowed.")
(defface romacs-agent-log-denied '((t :inherit error))
  "An answer that denied, and an error.")

;;; Keymaps (populated in place by `romacs-agent-log')

(defvar romacs-agent-log-transcript-map (make-sparse-keymap)
  "Keys of a chat's transcript: a `keymap' text property, as a view's.
A character typed on it goes to the composer.")

(defvar romacs-agent-log-plan-map
  (let ((map (make-sparse-keymap)))
    (set-keymap-parent map romacs-agent-log-transcript-map)
    map)
  "Keys of a plan to proceed with by leaving plan mode.")

(defvar romacs-agent-log-ask-map
  (let ((map (make-sparse-keymap)))
    (set-keymap-parent map romacs-agent-log-transcript-map)
    map)
  "Keys of an approval waiting on the user.")

(defvar romacs-agent-log-mode-map (make-sparse-keymap)
  "Keys of an agent chat; the composer edits as any buffer does.
The session's commands are the menu's (romacs-agent-menu.el), here
under C-c as well.")

;;; State

(defvar-local romacs-agent-ui--session nil)

(defvar-keymap romacs-agent-ui-chip-map
  :doc "Actions on the chat's model chip.")

(defvar-local romacs-agent-ui--chip nil
  "The chat's chip, (INPUTS . TEXT), with the values used to build it.")

(defun romacs-agent-ui-chip-of (chat)
  "The chip CHAT's header last showed, or nil."
  (cdr (buffer-local-value 'romacs-agent-ui--chip chat)))

(defun romacs-agent-ui-chip-copy (chip shortcut)
  "Copy CHIP, adding this buffer's SHORTCUT for switching models on hover.
SHORTCUT names the command in a `romacs-key-hint' template."
  (if (and (featurep 'romacs-agent-menu)
           (eq (get-text-property 0 'keymap chip) romacs-agent-ui-chip-map))
      (propertize chip 'help-echo
                  (concat (get-text-property 0 'help-echo chip)
                          " (" (romacs-key-hint shortcut) ")"))
    (copy-sequence chip)))

(defvar-local romacs-agent-log--session nil "The session this chat shows.")
(defvar-local romacs-agent-log--session-id nil
  "The id of the session this chat shows: what its views read of it is
its summary (`romacs-agent-log--summary').")
(defvar-local romacs-agent-log--end nil
  "Marker: the transcript's end, where the next event goes.")
(defvar-local romacs-agent-log--divider nil
  "Marker where the divider begins, after any live activity.")
(defvar-local romacs-agent-log--text-map nil
  "The keys of this buffer's transcript text, when not a chat's
\(`romacs-agent-log-transcript-map'): a view with no composer has its own.")
(defvar-local romacs-agent-log--rows nil "The rows the separator was last drawn with.")
(defvar-local romacs-agent-log--input nil
  "Marker: the composer's start, after the separator.")
(defvar-local romacs-agent-log--undo-shifts nil
  "Deferred composer motions, newest first.
Each entry holds an undo list cell, the old composer start and the delta.")
(cl-defstruct (romacs-agent-log-call (:constructor romacs-agent-log-call--make) (:copier nil))
  "A tool call drawn open: what comes under it goes in its place."
  (id nil :documentation "The call's id.")
  (name nil :documentation "Its tool, as `romacs-agent-rows-name' says it.")
  (input nil :documentation "Its input, a table, or nil.")
  (depth 0 :documentation "How deep under subagents' calls it is.")
  (parent nil :documentation "The id of the call it is under, or nil.")
  (start nil :documentation "A marker where its row begins.")
  (under nil :documentation "A marker where what comes under it goes.")
  (kind nil :documentation "The kind of a subagent's text it holds.")
  (held "" :documentation "That text's line under way.")
  (live nil :documentation "A marker where its output streaming as it runs begins.")
  (streamed nil :documentation "Rolling-tail state [RING WRITE FILL PARTIAL ENDS-NL OFFS] for live output (capped at 64K).")
  (count 0 :documentation "The line breaks of that output.")
  (task nil :documentation "The id of the work its harness runs under it.")
  (activity nil :documentation "What that work said it does, last.")
  (ended nil :documentation "Its output drawn while that work goes on.")
  (mark nil :documentation "A leading mark on older rows, before their tool text.")
  (indent 0 :documentation "The characters occupied by a subagent's bars.")
  (task-ended nil :documentation "That work over before the call ended.")
  (thinking-start nil :documentation "Marker where a subagent's open reasoning run began.")
  (thinking-folded nil :documentation "Non-nil once that subagent reasoning run crossed its summary cutoff."))

(defvar-local romacs-agent-log--blocks nil
  "The calls drawn open, a table of `romacs-agent-log-call' by id.")

(defvar-local romacs-agent-log--subagents nil
  "Open subagent call blocks, a table of call id to normalized subagent metadata.")

(defun romacs-agent-log--block (id)
  "The open call ID, or nil."
  (and id romacs-agent-log--blocks (gethash id romacs-agent-log--blocks)))

(defun romacs-agent-log--block-subagent (block)
  "Normalized subagent metadata retained for open call BLOCK, or nil."
  (and block romacs-agent-log--subagents
       (gethash (romacs-agent-log-call-id block) romacs-agent-log--subagents)))

(defvar-local romacs-agent-log--subagent-msgs nil
  "Map from open subagent call to its message's
\(CHUNKS TOTAL EMITTED SPANS DIRTY HAS-LINK OWED TAG): OWED, the blank
lines held after its text, nil before its first; TAG, its run's
`romacs-agent-log-prose'.")

(defvar romacs-agent-log--subagent-sync-function nil
  "Function called with (BEG END) to sync dirty subagent links in BEG..END.")

(defun romacs-agent-log--close-subagent-msg (block)
  "Release BLOCK's open subagent message markers and registry entry."
  (when-let* ((tbl romacs-agent-log--subagent-msgs)
              (state (gethash block tbl)))
    (pcase-dolist (`(,_ ,_ ,mb ,me) (nth 3 state))
      (set-marker mb nil)
      (set-marker me nil))
    (remhash block tbl)))

(defun romacs-agent-log--close-subagent-thinking (block)
  "End BLOCK's open subagent reasoning run and release its start marker."
  (when-let* ((start (romacs-agent-log-call-thinking-start block)))
    (set-marker start nil))
  (setf (romacs-agent-log-call-thinking-start block) nil
        (romacs-agent-log-call-thinking-folded block) nil))

(defun romacs-agent-log--close-block (block)
  "Close open call BLOCK, releasing its markers and registry entries."
  (romacs-agent-log--close-subagent-msg block)
  (romacs-agent-log--close-subagent-thinking block)
  (set-marker (romacs-agent-log-call-under block) nil)
  (set-marker (romacs-agent-log-call-start block) nil)
  (when romacs-agent-log--subagents
    (remhash (romacs-agent-log-call-id block) romacs-agent-log--subagents))
  (remhash (romacs-agent-log-call-id block) romacs-agent-log--blocks))
(defvar-local romacs-agent-log--current nil
  "Table of top-level call ids running in this turn, or nil.")
(defvar-local romacs-agent-log--early nil
  "Output that came before its call, an alist of ID to TEXT.")
(cl-defstruct (romacs-agent-log-stream (:constructor romacs-agent-log-stream--make) (:copier nil))
  "What streams at the transcript's end."
  (kind nil :documentation "`text' or `thinking'.")
  (start nil :documentation "A marker where its text began, nil until its first text.")
  (at nil :documentation "A marker where its next text goes, before its line's newline.")
  (held 0 :documentation "The line breaks it ended in so far, held until text follows:
a message ends with no trail of blank lines.")
  (thinking-folded nil :documentation "Non-nil once a thinking stream has crossed its summary cutoff.")
  (fence 'out :documentation "Where a text stream's text ends, as last read as Markdown: `out' of
fenced code, in an open fence that many lists or quotes deep, or nil:
not known, not read since what may open or close one."))

(defvar-local romacs-agent-log--thinking-display nil
  "This chat buffer's reasoning display mode: `summary', `full' or `hide'.")
(defvar-local romacs-agent-log--thinking-overrides nil
  "Non-nil when any reasoning block in this chat was toggled inline.")
(defvar-local romacs-agent-log--thinking-applied nil
  "Non-nil once reasoning invisibility rules were added to this buffer.")

(defvar-local romacs-agent-log--stream nil
  "The `romacs-agent-log-stream' at the transcript's end, or nil.")

(defun romacs-agent-log--reply-stream ()
  "The stream of the agent's words at the end, once it shows text, or nil."
  (let ((stream romacs-agent-log--stream))
    (and stream (eq (romacs-agent-log-stream-kind stream) 'text) (romacs-agent-log-stream-start stream)
         stream)))

(defvar-local romacs-agent-log--root-kind nil
  "The kind of the last entry drawn at the transcript's top level, not
under a call: what the agent's next words stand apart from.")
(cl-defstruct (romacs-agent-log-ask (:constructor romacs-agent-log-ask--make) (:copier nil))
  "An approval block drawn open."
  (id nil :documentation "Its request's id.")
  (start nil :documentation "A marker where its block begins.")
  (end nil :documentation "A marker where it ends."))

(defvar-local romacs-agent-log--asks nil
  "The approval blocks drawn open, `romacs-agent-log-ask's, the newest first.")

(defun romacs-agent-log--ask-of (id)
  "The approval block drawn open for request ID, or nil."
  (cl-find id romacs-agent-log--asks :key #'romacs-agent-log-ask-id :test #'equal))
(defvar-local romacs-agent-log--attributed nil
  "Request ids whose answer was drawn with who gave it.")
(defvar romacs-agent-log--closes-deferred nil
  "Non-nil while a source's history is drawn whole, what it waits on now
said only after: an ask open at a turn's end is said to have ended once
the history is drawn, unless an answer in it settles it.")

(cl-defstruct (romacs-agent-log-owed (:constructor romacs-agent-log-owed--make) (:copier nil))
  "What is owed for an ask's end: its note, put where it ended once its
source lets the ask go."
  (id nil :documentation "The ask's request id.")
  (entry nil :documentation "The note, saying why it ended.")
  (at nil :documentation "A marker where it ended."))

(defvar-local romacs-agent-log--ended-asks nil
  "Asks open when their turn ended or harness exited, still listed as
waited on by their source, `romacs-agent-log-owed's: each note is put
where its ask ended once the source lets the ask go
\(`romacs-agent-log--sync-asks'), as another machine's does after.")

(defun romacs-agent-log--owed (id)
  "What is owed for ask ID's end, or nil."
  (cl-find id romacs-agent-log--ended-asks :key #'romacs-agent-log-owed-id :test #'equal))

(defun romacs-agent-log--drop-ended (id)
  "Forget what is owed for ask ID's end, and return it: (ENTRY . AT)."
  (when-let* ((owed (romacs-agent-log--owed id)))
    (setq romacs-agent-log--ended-asks (delq owed romacs-agent-log--ended-asks))
    (prog1 (cons (romacs-agent-log-owed-entry owed) (marker-position (romacs-agent-log-owed-at owed)))
      (set-marker (romacs-agent-log-owed-at owed) nil))))
(defvar romacs-agent-log--replaying nil
  "While a replay draws, the copy of the session its records are read
into: what the session waited on then, not now.")
(defvar-local romacs-agent-log--state nil "What the separator last said.")
(defvar-local romacs-agent-log--prompts nil
  "The user's prompts this chat has drawn, the newest first: what M-p recalls.")
(defvar-local romacs-agent-log--draft-id nil
  "The id the composer's draft is submitted under (`romacs-agent-submit'):
made on its first send, kept until it is accepted, so a retry is the same draft.")
(defvar-local romacs-agent-log--sending nil
  "The draft id of the draft being sent, until its answer comes; nil when none is.")
(defvar-local romacs-agent-log--drawn-ahead nil
  "The prompts drawn as they were accepted, their records not come yet,
\(DRAFT-ID START . END), START and END markers around each: drawn then,
not again, its record's seq and turn put on it (`romacs-agent-log--prompt').")
(defvar romacs-agent-log--chats (make-hash-table :test #'equal)
  "Each session id's chat buffer.")

(defvar-local romacs-agent-log--offered nil
  "The seq of the plan whose row this chat drew taking y, or nil.")

(defvar-local romacs-agent-log--title nil "The title the chat's name was made from.")
(defvar-local romacs-agent-log--header-made nil
  "What the header was last made from: made again only when it differs.")

(defvar-local romacs-agent-log--floating nil
  "Non-nil when this chat uses a floating glass composer instead of inline.")

(defvar-local romacs-agent-log--composer nil
  "Companion floating composer buffer owned by this agent chat buffer.")
(put 'romacs-agent-log--composer 'permanent-local t)

(defvar-local romacs-agent-composer--chat nil
  "The agent chat buffer that owns this companion composer buffer.")

(defvar-local romacs-agent-log-queue--editing nil
  "The queued message the composer holds for editing, or nil.")

(defvar romacs-agent-log--recalling nil
  "Non-nil while prompt history replaces the draft.")

(defvar romacs-agent-log-draft-replaced-hook nil
  "Hook run when a send, queue edit or history recall replaces the draft.
Local hooks in a separate composer run before the chat's hooks.")

;;; The source

(defvar-local romacs-agent-log--source romacs-agent-log-local
  "Where this chat reads its session and acts on it (romacs-agent-source.el).")

(defun romacs-agent-log--summary ()
  "The summary of the session this chat shows (`romacs-agent-summary'), as
its source says it, or nil."
  (and romacs-agent-log--session-id
       (romacs-agent-summary romacs-agent-log--session-id romacs-agent-log--source)))

(defun romacs-agent-log--running-p (&optional session)
  "Whether SESSION, the chat's by default, runs a turn."
  (memq (romacs-agent-state (or session romacs-agent-log--session)) '(starting running waiting-approval)))

(defun romacs-agent-log--commands-p ()
  "Whether this editor's session commands act on the chat's session."
  (romacs-agent-log-source-commands-p romacs-agent-log--source))

(defun romacs-agent-log--act (function &rest args)
  "Call FUNCTION, a source's generic, with the chat's source, its session and ARGS."
  (apply function romacs-agent-log--source romacs-agent-log--session args))

(defun romacs-agent-log--pending ()
  "The approvals this chat shows that the live session still waits on,
the oldest first, `romacs-agent-log-ask's."
  (let ((approvals (romacs-agent-log--act #'romacs-agent-log-source-approvals)))
    (reverse (cl-remove-if-not (lambda (ask) (gethash (romacs-agent-log-ask-id ask) approvals)) romacs-agent-log--asks))))

(defconst romacs-agent-log--thread-cols 8
  "Characters of the working thread that starts the separator.")

(defun romacs-agent-log--work (doing)
  "The working thread's work for DOING (`romacs-working')."
  (pcase (car doing) ('waiting 'waiting) ('working 'running) ('failed 'failed) (_ 'idle)))

(defun romacs-agent-log--divider-marker ()
  "The divider's marker, also in a chat predating the activity view."
  (or romacs-agent-log--divider
      (setq romacs-agent-log--divider (copy-marker romacs-agent-log--end t))))

;;; Drawing

(defun romacs-agent-log--sealed (text)
  "TEXT as the transcript holds it: read-only, with the transcript's keys,
passing nothing to what is typed after it."
  (let ((text (copy-sequence text)))
    (add-text-properties 0 (length text) '(read-only t front-sticky (read-only) rear-nonsticky t) text)
    (let ((position 0))
      (while (setq position (text-property-any position (length text) 'keymap nil text))
        (let ((end (next-single-property-change position 'keymap text (length text))))
          (put-text-property position end 'keymap (or romacs-agent-log--text-map romacs-agent-log-transcript-map) text)
          (setq position end))))
    text))

(defun romacs-agent-log--shift-undo-entry (entry start delta)
  "Shift composer positions in ENTRY at or after START by DELTA."
  (pcase entry
    ((and (pred integerp) (guard (>= entry start)))
     (+ entry delta))
    ((and `(,(and beg (pred integerp)) . ,end) (guard (>= beg start)))
     (cons (+ beg delta) (+ end delta)))
    ((and `(,(and text (pred stringp)) . ,pos) (guard (>= (abs pos) start)))
     (cons text (if (< pos 0) (- pos delta) (+ pos delta))))
    ((and `(nil ,prop ,val ,beg . ,end) (guard (>= beg start)))
     `(nil ,prop ,val ,(+ beg delta) . ,(+ end delta)))
    ((and `(apply ,(and change (pred integerp)) (,beg . ,end) ,fun . ,args)
          (guard (>= beg start)))
     `(apply ,change (,(+ beg delta) . ,(+ end delta)) ,fun . ,args))
    ((and `(apply ,(and change (pred integerp)) ,(and beg (pred integerp))
                  ,end ,fun . ,args)
          (guard (>= beg start)))
     `(apply ,change ,(+ beg delta) ,(+ end delta) ,fun . ,args))
    (_ entry)))

(defun romacs-agent-log--shift-undo (undo start delta)
  "Shift composer positions in UNDO at or after START by DELTA.
This is temporary until slice 8b moves the composer into its own buffer."
  (if (or (not (consp undo)) (zerop delta))
      undo
    (mapcar (lambda (entry) (romacs-agent-log--shift-undo-entry entry start delta)) undo)))

(defun romacs-agent-log--record-undo-shift (start delta)
  "Defer shifting undo from START by DELTA, after ending its edit group."
  (let ((cell (if (car buffer-undo-list) buffer-undo-list (cdr buffer-undo-list))))
    (when cell
      ;; A timer can write here while another buffer owns the saved undo point.
      (when (car buffer-undo-list) (push nil buffer-undo-list))
      (setq undo-auto--last-boundary-cause 'explicit)
      (if (eq cell (caar romacs-agent-log--undo-shifts))
          (cl-incf (cddar romacs-agent-log--undo-shifts) delta)
        (push (cons cell (cons start delta)) romacs-agent-log--undo-shifts)))))

(defun romacs-agent-log--undo-updates (undo shifts)
  "Return replacements for cells of UNDO affected by deferred SHIFTS.
At each cell, the oldest applicable motion supplies the composer start
in the entry's own coordinates.  Subsequent motions move its positions
and the composer start together, so test membership once."
  (let (start (delta 0) updates)
    (while (consp undo)
      (when (eq undo (caar shifts))
        (setq start (cadar shifts)
              delta (+ delta (cddar shifts)))
        (pop shifts))
      (unless (zerop delta)
        (let* ((entry (car undo))
               (shifted (romacs-agent-log--shift-undo-entry entry start delta)))
          (unless (eq entry shifted) (push (cons undo shifted) updates))))
      (setq undo (cdr undo)))
    updates))

(defun romacs-agent-log--shift-selective-undo (undo shifts)
  "Apply all SHIFTS to the selective UNDO list prepared before them."
  (let (start (delta 0))
    (dolist (shift shifts)
      (setq start (cadr shift))
      (cl-incf delta (cddr shift)))
    (romacs-agent-log--shift-undo undo start delta)))

(defun romacs-agent-log--apply-undo-shifts (undo &rest args)
  "Call UNDO, `undo' or `undo-redo', with ARGS, this chat's undo positions
brought up to date first; while its draft is sent, which it then leaves
as it is (`romacs-agent-log--sending'), it only says so.  Remove the shift with
slice 8b, when the composer gets its own buffer."
  (if (and (derived-mode-p 'romacs-agent-log-mode) romacs-agent-log--sending)
      (message "The draft is being sent: undo waits for its answer")
    (romacs-agent-log--shift-pending-undo)
    (apply undo args)))

(defun romacs-agent-log--shift-pending-undo ()
  "Bring this chat's undo positions up to date before undo or redo."
  (when romacs-agent-log--undo-shifts
    (let* ((shifts romacs-agent-log--undo-shifts)
           (updates (romacs-agent-log--undo-updates buffer-undo-list shifts))
           (selective (and undo-in-region (local-variable-p 'pending-undo-list)
                           (consp pending-undo-list) pending-undo-list))
           (pending (and selective (romacs-agent-log--shift-selective-undo selective shifts)))
           (inhibit-quit t))
      (dolist (update updates) (setcar (car update) (cdr update)))
      (when selective (cl-mapl (lambda (old new) (setcar old (car new))) selective pending))
      (setq romacs-agent-log--undo-shifts nil))))

(advice-add 'undo :around #'romacs-agent-log--apply-undo-shifts)
(advice-add 'undo-redo :around #'romacs-agent-log--apply-undo-shifts)

(defmacro romacs-agent-log--writing (&rest body)
  "Run BODY silently with read-only lifted, recording composer motion.
The undo command applies the recorded position changes to draft undo."
  (declare (indent 0) (debug t))
  (let ((start (make-symbol "start"))
        (end (make-symbol "end")))
    `(let ((,start (and (consp buffer-undo-list) romacs-agent-log--input
                        (marker-position romacs-agent-log--input))))
       (unwind-protect
           (with-silent-modifications ,@body)
         (when-let* ((,start)
                     (,end (and romacs-agent-log--input
                                (marker-position romacs-agent-log--input)))
                     ((/= ,start ,end)))
           (romacs-agent-log--record-undo-shift ,start (- ,end ,start)))))))

(defun romacs-agent-log--put (text &optional block)
  "Insert TEXT, sealed, at the transcript's end, or at the end of BLOCK, an
open call (`romacs-agent-log--blocks'): it ends after TEXT then, and so do
the calls it is under that ended where it did, while the calls under it
end before TEXT."
  (romacs-agent-log--writing
    (save-excursion
      (let ((at (if block (marker-position (romacs-agent-log-call-under block)) romacs-agent-log--end)))
        (goto-char at)
        ;; What the agent's next words stand apart from: an entry drawn
        ;; at the top level.
        (unless block
          (when-let* ((kind (and (> (length text) 0) (get-text-property 0 'romacs-agent-log-entry text))))
            (setq romacs-agent-log--root-kind kind)))
        (insert (romacs-agent-log--sealed text))
        (while block
          (let ((under (romacs-agent-log-call-under block)))
            (when (= under at) (set-marker under (point))))
          (setq block (romacs-agent-log--block (romacs-agent-log-call-parent block))))))))

(defun romacs-agent-log--indent-width (depth)
  "How many columns a subagent's line DEPTH deep is indented by."
  (if (zerop depth) 0 (+ (* 2 (1- depth)) (string-width (romacs-agent-glyph 'subagent)) 1)))

(defun romacs-agent-log--indent (text depth &optional decor)
  "TEXT with every line indented for a subagent DEPTH deep, its bars
`romacs-agent-decor' when DECOR: left out of what is copied or read."
  (if (zerop depth) text
    (let ((bar (apply #'propertize (concat (make-string (* 2 (1- depth)) ?\s) (romacs-agent-glyph 'subagent) " ")
                      'face 'romacs-agent-log-rule (and decor '(romacs-agent-decor t)))))
      ;; The bar opens what its line does.
      (replace-regexp-in-string "^\\(.\\)"
                                (lambda (match)
                                  (let ((prefix (propertize bar 'romacs-agent-log-full (get-text-property 0 'romacs-agent-log-full match))))
                                    (when-let* ((quote (get-text-property 0 'romacs-agent-log-rounds-quote match)))
                                      (put-text-property 0 (length prefix) 'romacs-agent-log-rounds-quote quote prefix))
                                    (concat prefix match)))
                                text t t))))

(defun romacs-agent-log--where (event)
  "Where EVENT is drawn: (BLOCK . DEPTH), under its parent's open call,
else (nil . 0), at the end."
  (let ((parent (romacs-agent-log--block (plist-get event :parent))))
    (if parent (cons parent (1+ (romacs-agent-log-call-depth parent))) (cons nil 0))))

(defun romacs-agent-log--blank-p ()
  "Whether the transcript ends in a blank line, or is empty: a blank line
before what comes next is there already."
  (or (<= romacs-agent-log--end (1+ (point-min)))
      (equal (buffer-substring-no-properties (- romacs-agent-log--end 2) romacs-agent-log--end) "\n\n")))

(defun romacs-agent-log--entry (text kind event)
  "TEXT as one entry of KIND for EVENT: a line or more, ending in a newline,
known to n and p."
  (let ((text (if (string-suffix-p "\n" text) text (concat text "\n"))))
    (add-text-properties 0 1 (list 'romacs-agent-log-entry kind) text)
    (when-let* ((seq (plist-get event :seq))) (put-text-property 0 (length text) 'romacs-agent-log-seq seq text))
    (when-let* ((at (and (not (eq (plist-get event :type) 'seam)) (plist-get event :at))))
      (put-text-property 0 (length text) 'romacs-agent-log-at at text))
    text))

(defun romacs-agent-log-queue--item-at (&optional pos)
  "The queued message on the row at POS (point by default), or nil."
  (get-text-property (or pos (point)) 'romacs-agent-log-queued))

(defun romacs-agent-log-queue--goto (item)
  "Move to ITEM's row inside the narrowing, returning nil if it is hidden."
  (let* ((start (max (point-min) romacs-agent-log--end))
         (end (min (point-max) romacs-agent-log--input))
         (at (and (< start end) (text-property-any start end 'romacs-agent-log-queued item))))
    (when at (goto-char at))))

(defun romacs-agent-log--entry-at (pos)
  "The transcript entry holding POS, as (START . END)."
  (let* ((start (if (get-text-property pos 'romacs-agent-log-entry) pos
                  ;; The change is after the entry's marked first character.
                  (let ((after (previous-single-property-change pos 'romacs-agent-log-entry)))
                    (cond ((null after) (point-min))
                          ((and (> after (point-min)) (get-text-property (1- after) 'romacs-agent-log-entry)) (1- after))
                          (t after)))))
         (end (or (next-single-property-change (1+ start) 'romacs-agent-log-entry) romacs-agent-log--end)))
    (cons start (min end romacs-agent-log--end))))

(defun romacs-agent-log--buffer-p (_symbol buffer)
  "Return non-nil when BUFFER is an agent chat buffer."
  (with-current-buffer buffer
    (not (null romacs-agent-log--end))))

(defun romacs-agent-log--key (command &optional map)
  "COMMAND's key in MAP (the transcript's), as `substitute-command-keys' says it."
  (substitute-command-keys (format "\\<%s>\\[%s]" (or map 'romacs-agent-log-transcript-map) command)))

(defvar romacs-agent-log--open-command nil
  "Command installed by the transcript to open the item at point.")

(defun romacs-agent-log--open-key ()
  "Return the current open key, or nil in views without the command."
  (when romacs-agent-log--open-command
    (romacs-agent-log--key romacs-agent-log--open-command)))

(defun romacs-agent-log--omission (lines &optional size)
  "Describe LINES omitted from a preview, or its total SIZE if known.
Offer to open the full text only when this view has that command."
  (let ((key (romacs-agent-log--open-key))
        (amount (cond ((and lines (> lines 0))
                       (format " %d more line%s" lines (if (= lines 1) "" "s")))
                      (size (format " %s in all" size)))))
    (propertize (concat "..." amount
                        (when key (concat (if amount " · " " ") key " shows all")))
                'face 'romacs-agent-log-note)))

(defvar-local romacs-agent-log-navigation-predicate nil
  "Function returning non-nil when navigation owns printable chat keys.")

(defun romacs-agent-log--navigating-p ()
  (and romacs-agent-log-navigation-predicate
       (funcall romacs-agent-log-navigation-predicate)))

(defun romacs-agent-log--keys (&rest pairs)
  "PAIRS of COMMAND and WORD as the keys an approval offers, each the
key its block binds the command to."
  (let ((map (if (romacs-agent-log--navigating-p)
                 'romacs-agent-log-mode-map 'romacs-agent-log-ask-map)))
    (mapconcat (lambda (pair) (concat (romacs-agent-log--key (car pair) map) " " (cadr pair)))
               (seq-partition pairs 2) "  ")))

(defun romacs-agent-log--json (value)
  "VALUE, a tool's input, as indented JSON text."
  (condition-case nil
      (with-temp-buffer
        (insert (json-serialize value :null-object nil :false-object :false))
        (json-pretty-print-buffer)
        (buffer-string))
    (error (format "%S" value))))

(defvar romacs-agent-log--face-lists (make-hash-table :test #'equal)
  "One object for each distinct face list the chat's decoration uses: the
display realizes a face list by its identity, so equal lists made anew
for each message cost a realization each redraw (romacs#377).")

(defun romacs-agent-log--shared-faces (text)
  "TEXT, its face lists each replaced by the one object of its kind in
`romacs-agent-log--face-lists'; TEXT itself, changed in place."
  (let ((at 0) (end (length text)))
    (while (< at end)
      (let ((next (next-single-property-change at 'face text end))
            (face (get-text-property at 'face text)))
        (when (consp face)
          (put-text-property at next 'face
                             (or (gethash face romacs-agent-log--face-lists)
                                 (let ((kept (copy-sequence face))) (puthash kept kept romacs-agent-log--face-lists)))
                             text))
        (setq at next))))
  text)

(provide 'romacs-agent-log-core)
;;; romacs-agent-log-core.el ends here
