;;; romacs-mail-look.el --- Mail faces and shared view formatting -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; What mail views draw with, apart from the daemon: the glyphs a user may
;; change, dates, tag chips and faces derived from the theme when it
;; changes: one colour per author from the theme's hues, and quiet
;; neutrals for snippets, rails and dates blended from its foreground and
;; background, each kept readable.  Derived colours go in as the faces'
;; default specs, so a theme's or the user's own spec still wins.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'romacs-icons-roles)
(require 'romacs-theme)
(require 'romacs-ui)
;; The selected row's face inherits `hl-line': its background must exist
;; when faces are derived, or they are only legible off the selection.
(require 'hl-line)


(defcustom romacs-mail-glyphs
  '((selected . "▌") (unread . "●") (replied . "↩")
    (open . "▾") (closed . "▸") (deep . "┄") (hit . "◆"))
  "Glyphs mail views draw, by role.
`selected' marks the row or message being read; `unread' and `replied'
mark messages; `open' and `closed' lead a fold (a quote, a subtree);
`deep' stands for reply levels cut from a deep thread's graph; `hit'
marks a message a search or filter matched."
  :type '(alist :key-type symbol :value-type string)
  :group 'romacs-mail)

(defun romacs-mail-glyph (role &optional face)
  "Return the glyph for ROLE from `romacs-mail-glyphs', in FACE."
  (let ((glyph (or (alist-get role romacs-mail-glyphs) "")))
    (if face (propertize glyph 'face face) glyph)))

(defun romacs-mail-icon (role &optional face)
  "Return the icon string for ROLE in FACE, or empty string."
  (or (romacs-icon role face) ""))

(defun romacs-mail-truncate-width (text max-cols)
  "Truncate TEXT to at most MAX-COLS display columns using `…'.
Trims trailing comma, hyphen, or whitespace before `…'."
  (let ((s (or text "")))
    (cond
     ((<= (string-width s) max-cols) s)
     ((< max-cols 1) "")
     (t (let* ((prefix (truncate-string-to-width s (1- max-cols)))
               (cut (string-trim-right prefix "[,;: \t-]+")))
          (concat (if (string-empty-p cut) prefix cut) "…"))))))

(defun romacs-mail-rename-for-subject (placeholder label subject)
  "Rename the current buffer from PLACEHOLDER or `*LABEL: ...*' to
`*LABEL: SUBJECT*' (or `(no subject)' when SUBJECT is blank),
truncated to 40 columns."
  (let ((name (buffer-name))
        (prefix (format "*%s: " label)))
    (when (or (string-prefix-p placeholder name) (string-prefix-p prefix name))
      (let* ((trimmed (if (stringp subject) (string-trim subject) ""))
             (title (if (string-empty-p trimmed) "(no subject)"
                      (truncate-string-to-width trimmed 40 nil nil "…")))
             (target (format "%s%s*" prefix title)))
        (unless (equal name target)
          (rename-buffer target t))))))

;;; Dates

(defun romacs-mail--elapsed (seconds)
  "Format elapsed SECONDS in whole minutes, hours or days."
  (cond ((< seconds 60) "now")
        ((< seconds 3600) (format "%dm" (/ seconds 60)))
        ((< seconds 86400) (format "%dh" (/ seconds 3600)))
        (t (format "%dd" (/ seconds 86400)))))

(defun romacs-mail-relative-ago (unix-seconds &optional now)
  "Format elapsed time since UNIX-SECONDS relative to NOW as e.g. `2m' or `1h'."
  (if (numberp unix-seconds)
      (romacs-mail--elapsed (truncate (- (or now (float-time)) unix-seconds)))
    "idle"))

(defvar romacs-mail--date-cache nil
  "Cached date boundaries `(MINUTE . CTX)' for fast per-row formatting.")

(defun romacs-mail-date-context (&optional now)
  "Compute Unix-second day and year boundaries around NOW.
Returns a plist (:today :tomorrow :yesterday :year-start :year-end)."
  (let* ((now-sec (or now (float-time)))
         (d (decode-time (seconds-to-time now-sec)))
         (day (decoded-time-day d))
         (mon (decoded-time-month d))
         (yr (decoded-time-year d))
         (today (float-time (encode-time 0 0 0 day mon yr)))
         (tomorrow (float-time (encode-time 0 0 0 (1+ day) mon yr)))
         (yesterday (float-time (encode-time 0 0 0 (1- day) mon yr)))
         (year-start (float-time (encode-time 0 0 0 1 1 yr)))
         (year-end (float-time (encode-time 0 0 0 1 1 (1+ yr)))))
    (list :today today :tomorrow tomorrow :yesterday yesterday
          :year-start year-start :year-end year-end)))

(defun romacs-mail--current-date-context ()
  "Return a minute-cached `romacs-mail-date-context' for the current time."
  (let* ((now (float-time))
         (minute (truncate (/ now 60))))
    (if (and romacs-mail--date-cache (eql (car romacs-mail--date-cache) minute))
        (cdr romacs-mail--date-cache)
      (let ((ctx (romacs-mail-date-context now)))
        (setq romacs-mail--date-cache (cons minute ctx))
        ctx))))

(defun romacs-mail-relative-date (unix-seconds &optional ctx-or-now)
  "Format UNIX-SECONDS relative to CTX-OR-NOW.
CTX-OR-NOW may be a plist from `romacs-mail-date-context', Unix seconds,
or nil for a minute-cached current context."
  (if (not (numberp unix-seconds))
      ""
    (let* ((ctx (cond ((consp ctx-or-now) ctx-or-now)
                      ((numberp ctx-or-now) (romacs-mail-date-context ctx-or-now))
                      (t (romacs-mail--current-date-context))))
           (today (plist-get ctx :today))
           (tomorrow (plist-get ctx :tomorrow))
           (yesterday (plist-get ctx :yesterday)))
      (cond
       ((and (>= unix-seconds today) (< unix-seconds tomorrow))
        (format-time-string "%H:%M" (seconds-to-time unix-seconds)))
       ((and (>= unix-seconds yesterday) (< unix-seconds today))
        "Yesterday")
       ((and (>= unix-seconds (plist-get ctx :year-start))
             (< unix-seconds (plist-get ctx :year-end)))
        (format-time-string "%b %d" (seconds-to-time unix-seconds)))
       (t (format-time-string "%Y-%m-%d" (seconds-to-time unix-seconds)))))))

(defun romacs-mail-full-date (unix-seconds &optional now)
  "Format UNIX-SECONDS with time of day for open message headers, e.g.
`Nov 27, 14:32' in the same year as NOW or `Nov 27, 2025 14:32' earlier."
  (if (not (numberp unix-seconds))
      ""
    (let* ((now-y (nth 5 (decode-time (or now (float-time)))))
           (msg-t (seconds-to-time unix-seconds))
           (msg-y (nth 5 (decode-time msg-t)))
           (day (string-trim (format-time-string "%e" msg-t))))
      (if (eql now-y msg-y)
          (format "%s %s, %s" (format-time-string "%b" msg-t) day (format-time-string "%H:%M" msg-t))
        (format "%s %s, %d %s" (format-time-string "%b" msg-t) day msg-y (format-time-string "%H:%M" msg-t))))))

(defun romacs-mail-compact-date (unix-seconds &optional now)
  "Format UNIX-SECONDS in at most six columns, relative to NOW.
Minutes, hours or days ago under a week (`12m', `3h', `2d'), else the
month and day this year (`Nov 24'), else the year."
  (if (not (numberp unix-seconds))
      ""
    (let* ((now (or now (float-time)))
           (ago (truncate (- now unix-seconds))))
      (cond
       ((< ago 0) (format-time-string "%b %-d" unix-seconds))
       ((< ago (* 7 86400)) (romacs-mail--elapsed ago))
       ((equal (format-time-string "%Y" unix-seconds) (format-time-string "%Y" now))
        (format-time-string "%b %-d" unix-seconds))
       (t (format-time-string "%Y" unix-seconds))))))

;;; Faces

(defface romacs-mail-quoted '((t :inherit romacs-mail-snippet))
  "Level-1 quoted reply lines in message bodies."
  :group 'romacs-mail)

(defface romacs-mail-quoted-deep '((t :inherit shadow))
  "Level-2 quoted reply lines in message bodies: distinct from level-1 quotes."
  :group 'romacs-mail)

(defface romacs-mail-quoted-3 '((t :inherit shadow :slant italic))
  "Deep quoted reply lines (depth 3+): quieter than level-1 and level-2 quotes."
  :group 'romacs-mail)

(defface romacs-mail-quote-rail-1 '((t :inherit romacs-icons-blue))
  "Vertical bar rail for level-1 quoted lines."
  :group 'romacs-mail)

(defface romacs-mail-quote-rail-2 '((t :inherit romacs-icons-green))
  "Vertical bar rail for level-2 quoted lines."
  :group 'romacs-mail)

(defface romacs-mail-quote-rail-3 '((t :inherit romacs-icons-magenta))
  "Vertical bar rail for level-3+ quoted lines."
  :group 'romacs-mail)

(defface romacs-mail-unread-mark '((t :inherit romacs-icons-blue))
  "Face for the unread indicator icon."
  :group 'romacs-mail)

(defface romacs-mail-snippet '((t :inherit shadow))
  "A message's snippet: quieter than its text, still easy to read."
  :group 'romacs-mail)

(defface romacs-mail-rail '((t :inherit shadow))
  "Reply graph rails: a quiet neutral."
  :group 'romacs-mail)

(defface romacs-mail-context '((t :inherit shadow))
  "A row shown only for its place in the thread, as a filter's ancestors."
  :group 'romacs-mail)

(defface romacs-mail-match '((t :inherit isearch))
  "Words a search or filter matched, in lists, trees and messages alike:
the theme's search highlight, its text kept readable on it."
  :group 'romacs-mail)

(defface romacs-mail-hit-mark '((t :inherit isearch))
  "The `hit' glyph before a message a search or filter matched."
  :group 'romacs-mail)

(defface romacs-mail-selected '((t :inherit romacs-list-row))
  "The row being read, while its list has the focus: as any list's."
  :group 'romacs-mail)

(defface romacs-mail-selected-away '((t :inherit romacs-list-row))
  "The row being read, while the focus is elsewhere (its message): half
as strong as `romacs-mail-selected'."
  :group 'romacs-mail)

(defface romacs-mail-selected-mark '((t :inherit minibuffer-prompt :weight normal))
  "The `selected' glyph at the row or message being read: the theme's
accent, as its prompt has it."
  :group 'romacs-mail)

(defface romacs-mail-tree-active '((t :inherit warning :weight normal))
  "The selected message's ancestor chain in the reply tree: a warm accent
distinct from the cobalt blue unread nodes on every theme."
  :group 'romacs-mail)

(defconst romacs-mail--author-hues '(70 110 150 185 220 255 290 325)
  "Oklch hues, in degrees, authors are coloured in: evenly apart, none of
them the red an error is shown in (about 30).")

(defconst romacs-mail--chip-hues '(90 165 200 240 275 310)
  "Oklch hues, in degrees, of tag chips without a face of their own.")

(defconst romacs-mail--unread-hue 255
  "Oklch hue, in degrees, of the unread chip: a blue.")

(defconst romacs-mail--amber-hue 75
  "Oklch hue, in degrees, of a flag: amber, never an error's red.")

(defconst romacs-mail-author-faces
  (vconcat (cl-loop for i below (length romacs-mail--author-hues)
                    collect (intern (format "romacs-mail-author-%d" i))))
  "One face per author colour; an author keeps theirs.")

(defconst romacs-mail--author-fallbacks
  [romacs-icons-blue romacs-icons-magenta romacs-icons-green romacs-icons-yellow
   romacs-icons-cyan romacs-icons-orange romacs-icons-blue romacs-icons-magenta]
  "What each author face inherits until a theme gives it a colour.")

(dotimes (i (length romacs-mail-author-faces))
  (custom-declare-face (aref romacs-mail-author-faces i)
                       `((t :inherit ,(aref romacs-mail--author-fallbacks i)))
                       (format "Author colour %d of `romacs-mail-author-faces'." i)
                       :group 'romacs-mail))

(defface romacs-mail-muted '((t :inherit font-lock-doc-face))
  "Face for legible secondary metadata in mail views."
  :group 'romacs-mail)

(defface romacs-mail-subject '((t :inherit default))
  "Face for a read thread's subject."
  :group 'romacs-mail)

(defface romacs-mail-subject-unread '((t :inherit bold))
  "Face for an unread thread's subject."
  :group 'romacs-mail)

(defface romacs-mail-author '((t :inherit font-lock-variable-name-face))
  "Face for an unread thread's authors."
  :group 'romacs-mail)

(defface romacs-mail-author-read '((t :inherit romacs-mail-muted))
  "Face for a read thread's authors."
  :group 'romacs-mail)

(defface romacs-mail-date '((t :inherit romacs-mail-snippet))
  "Face for dates in mail views."
  :group 'romacs-mail)

(defface romacs-mail-count '((t :inherit romacs-mail-muted))
  "Face for message counts in mail views."
  :group 'romacs-mail)

(defface romacs-mail-section '((t :inherit bold))
  "Face for section headings in mail views."
  :group 'romacs-mail)

(defface romacs-mail-header-label '((t :inherit romacs-mail-muted))
  "Face for message header field names."
  :group 'romacs-mail)

(defface romacs-mail-header-value '((t :inherit default))
  "Face for message header values."
  :group 'romacs-mail)

(defface romacs-mail-header-subject '((t :inherit (bold romacs-mail-subject) :height 1.1))
  "Face for the thread subject banner: the text's foreground, never the
grey of an unselected window's header line."
  :group 'romacs-mail)

(defface romacs-mail-header-strip '((t :inherit mode-line-inactive :box nil :extend t))
  "Full-width surface strip for collapsed message headers in thread view."
  :group 'romacs-mail)

(defface romacs-mail-header-strip-open '((t :inherit hl-line :box nil :extend t))
  "Full-width surface strip for expanded message headers in thread view."
  :group 'romacs-mail)

(defface romacs-mail-attachment '((t :inherit romacs-icons-blue :underline t))
  "Face for clickable attachment lines."
  :group 'romacs-mail)

(defface romacs-mail-flag-mark '((t :inherit warning))
  "Face for the flagged indicator icon."
  :group 'romacs-mail)

(defface romacs-mail-replied-mark '((t :inherit romacs-mail-muted))
  "Face for the replied indicator icon."
  :group 'romacs-mail)

(defface romacs-mail-spam-mark '((t :inherit error))
  "Face for the spam indicator icon."
  :group 'romacs-mail)

(defface romacs-mail-attach-mark '((t :inherit romacs-mail-muted))
  "Face for the attachment indicator icon."
  :group 'romacs-mail)

(defface romacs-mail-tag
  '((t :inherit romacs-layer-glass :box (:line-width (-1 . -1) :style flat-button)))
  "Base face for mail tag chips."
  :group 'romacs-mail)

(defface romacs-mail-tag-inbox '((t :inherit (romacs-icons-blue romacs-mail-tag)))
  "Tag chip face for `inbox'."
  :group 'romacs-mail)

(defface romacs-mail-tag-unread '((t :inherit (romacs-icons-blue romacs-mail-tag) :weight bold))
  "Tag chip face for `unread'."
  :group 'romacs-mail)

(defface romacs-mail-tag-flagged '((t :inherit (warning romacs-mail-tag)))
  "Tag chip face for `flagged'."
  :group 'romacs-mail)

(defface romacs-mail-tag-spam '((t :inherit (error romacs-mail-tag)))
  "Tag chip face for `spam'."
  :group 'romacs-mail)

(defface romacs-mail-tag-deleted '((t :inherit (error romacs-mail-tag) :strike-through t))
  "Tag chip face for `deleted'."
  :group 'romacs-mail)

(defface romacs-mail-tag-sent '((t :inherit (success romacs-mail-tag)))
  "Tag chip face for `sent'."
  :group 'romacs-mail)

(defface romacs-mail-tag-draft '((t :inherit (romacs-working-waiting romacs-mail-tag)))
  "Tag chip face for `draft'."
  :group 'romacs-mail)

(defface romacs-mail-tag-replied '((t :inherit (romacs-mail-muted romacs-mail-tag)))
  "Tag chip face for `replied'."
  :group 'romacs-mail)

(defface romacs-mail-tag-attachment '((t :inherit (font-lock-constant-face romacs-mail-tag)))
  "Tag chip face for `attachment'."
  :group 'romacs-mail)

(defface romacs-mail-tag-0 '((t :inherit (romacs-icons-blue romacs-mail-tag)))
  "Theme-derived palette chip face 0."
  :group 'romacs-mail)

(defface romacs-mail-tag-1 '((t :inherit (romacs-icons-cyan romacs-mail-tag)))
  "Theme-derived palette chip face 1."
  :group 'romacs-mail)

(defface romacs-mail-tag-2 '((t :inherit (romacs-icons-green romacs-mail-tag)))
  "Theme-derived palette chip face 2."
  :group 'romacs-mail)

(defface romacs-mail-tag-3 '((t :inherit (font-lock-constant-face romacs-mail-tag)))
  "Theme-derived palette chip face 3."
  :group 'romacs-mail)

(defface romacs-mail-tag-4 '((t :inherit (font-lock-type-face romacs-mail-tag)))
  "Theme-derived palette chip face 4."
  :group 'romacs-mail)

(defface romacs-mail-tag-5 '((t :inherit (romacs-working-waiting romacs-mail-tag)))
  "Theme-derived palette chip face 5."
  :group 'romacs-mail)

(defface romacs-mail-avatar
  '((t :inherit romacs-layer-glass :weight bold :box (:line-width (-1 . -1) :style flat-button)))
  "Base face for softened sender initial pills."
  :group 'romacs-mail)

(defconst romacs-mail--tag-faces
  '(("inbox" . romacs-mail-tag-inbox)
    ("unread" . romacs-mail-tag-unread)
    ("flagged" . romacs-mail-tag-flagged)
    ("spam" . romacs-mail-tag-spam)
    ("deleted" . romacs-mail-tag-deleted)
    ("sent" . romacs-mail-tag-sent)
    ("draft" . romacs-mail-tag-draft)
    ("replied" . romacs-mail-tag-replied)
    ("attachment" . romacs-mail-tag-attachment))
  "Built-in tag names mapped to semantic faces.")

(defconst romacs-mail--palette-faces
  [romacs-mail-tag-0 romacs-mail-tag-1 romacs-mail-tag-2
   romacs-mail-tag-3 romacs-mail-tag-4 romacs-mail-tag-5]
  "Theme-derived faces cycled for custom tags.")

;;; Authors

(defvar romacs-mail-author-palette nil
  "The author faces one view draws, by address, else nil.
A view with several authors sets it from `romacs-mail-author-palette',
so that no two of its authors share a colour while there are colours to
spare.")

(defun romacs-mail--author-key (from)
  "The address in sender FROM, else FROM itself, in lower case."
  (let ((from (or from "")))
    (downcase (save-match-data
                (if (string-match "<\\([^>]+\\)>" from) (match-string 1 from) (string-trim from))))))

(defun romacs-mail--author-slot (key)
  "The author face KEY prefers: the same one in every view."
  (mod (sxhash-equal key) (length romacs-mail-author-faces)))

(defun romacs-mail-author-palette (messages)
  "Return a palette for the senders of MESSAGES, a sequence of the
daemon's message tables.  From the earliest, each sender takes the face
they prefer, else the next one no earlier sender took, so that authors of
one view differ; a later message never moves an earlier sender's colour.
It maps each address, and each From as given, to its face."
  (let ((count (length romacs-mail-author-faces))
        (first (make-hash-table :test #'equal))
        (froms (make-hash-table :test #'equal))
        (palette (make-hash-table :test #'equal)))
    ;; Each sender's first date, and the Froms they write as.
    (seq-doseq (message messages)
      (let* ((from (or (gethash "from" message) ""))
             (key (or (gethash from froms) (puthash from (romacs-mail--author-key from) froms)))
             (date (or (gethash "date" message) 0)))
        (when (< date (gethash key first most-positive-fixnum))
          (puthash key date first))))
    (let ((taken (make-vector count nil))
          (keys (sort (hash-table-keys first)
                      (lambda (a b) (< (gethash a first) (gethash b first))))))
      (dolist (key keys)
        (let* ((slot (romacs-mail--author-slot key))
               (free (cl-loop for i below count
                              for s = (mod (+ slot i) count)
                              unless (aref taken s) return s)))
          (when free (aset taken free t))
          (puthash key (aref romacs-mail-author-faces (or free slot)) palette))))
    (maphash (lambda (from key) (puthash from (gethash key palette) palette)) froms)
    palette))

(defun romacs-mail-author-face (from)
  "Return the face of sender FROM: theirs in `romacs-mail-author-palette',
else the one they prefer."
  (or (and romacs-mail-author-palette
           (or (gethash from romacs-mail-author-palette)
               (gethash (romacs-mail--author-key from) romacs-mail-author-palette)))
      (aref romacs-mail-author-faces (romacs-mail--author-slot (romacs-mail--author-key from)))))

(defun romacs-mail-sender-chip (from &optional face)
  "Return a single-initial badge for sender FROM, in their colour or FACE."
  (let* ((clean (string-trim (replace-regexp-in-string "[\"'<>]" "" (or from ""))))
         (letter (if (string-empty-p clean) "?" (upcase (substring clean 0 1)))))
    (propertize (concat " " letter " ")
                'face (list (or face (romacs-mail-author-face from)) 'romacs-mail-avatar))))

;;; Theme changes

(defun romacs-mail--selection-background ()
  "The background of a selected list row, or nil when it has none."
  (romacs-color-hex (face-background 'romacs-list-row nil t)))

(defun romacs-mail--blend (amount &optional contrast)
  "The default foreground AMOUNT of the way to the background, readable at
CONTRAST (4.5:1 by default) on the background and on a selected row's,
or nil when either is no colour."
  (let ((fg (romacs-color-hex (face-foreground 'default nil t)))
        (bg (romacs-color-hex (face-background 'default nil t)))
        (selected (romacs-mail--selection-background))
        (contrast (or contrast 4.5)))
    (when (and fg bg)
      (let ((colour (romacs-color-legible (romacs-color-mix fg bg amount) bg contrast)))
        (if selected (romacs-color-legible colour selected contrast) colour)))))

(defun romacs-mail--half-selection ()
  "Half of the way from the background to a selected row's, or nil."
  (let ((bg (romacs-color-hex (face-background 'default nil t)))
        (selected (romacs-mail--selection-background)))
    (and bg selected (romacs-color-mix bg selected 0.5))))

(defun romacs-mail--set-spec (face attrs fallback)
  "Make ATTRS FACE's default spec, else FALLBACK's when ATTRS has a nil value.
A face not defined yet is left to its `defface'."
  (when (facep face)
    (face-spec-set face `((t ,@(if (cl-loop for (_ v) on attrs by #'cddr always v) attrs fallback)))
                   'face-defface-spec)))

(defun romacs-mail--match-colours ()
  "The match face's (BACKGROUND FOREGROUND), from the theme's `isearch'
background with whichever of its foreground and the text's reads best
on it, pushed toward 7:1 (a margin over 4.5 that antialiased glyphs
need); where black or white cannot reach 5.5:1, the fill moves the rest,
its hue kept, away from the text.  Nil without colours."
  (let ((fill (romacs-color-hex (face-background 'isearch nil t)))
        (candidates (delq nil (list (romacs-color-hex (face-foreground 'isearch nil t))
                                    (romacs-color-hex (face-foreground 'default nil t))
                                    (romacs-color-hex (face-background 'default nil t))))))
    (when (and fill candidates)
      (let ((best (car (sort candidates (lambda (a b) (> (romacs-color-contrast a fill)
                                                         (romacs-color-contrast b fill)))))))
        (let ((text (romacs-color-legible best fill 7.0)))
          (list (or (romacs-color-legible fill text 5.5) fill) text))))))

(defconst romacs-mail--quote-hues '(225 160 295)
  "Oklch hues, in degrees, for quote depths 1, 2, and 3+: blue, teal, plum.")

(defconst romacs-mail--quote-faces
  [romacs-mail-quoted romacs-mail-quoted-deep romacs-mail-quoted-3]
  "Quote text faces by 0-based nesting tier (levels 1, 2, 3+).")

(defconst romacs-mail--quote-rail-faces
  [romacs-mail-quote-rail-1 romacs-mail-quote-rail-2 romacs-mail-quote-rail-3]
  "Quote rail faces by 0-based nesting tier (levels 1, 2, 3+).")

(defconst romacs-mail--quote-rail-fallbacks
  [romacs-icons-blue romacs-icons-green romacs-icons-magenta]
  "Fallback faces for quote rails when no frame colours exist.")

(defun romacs-mail--quote-text-colour (hue soften tint contrast)
  "Return default fg softened by SOFTEN toward bg, tinted by TINT toward HUE,
kept readable at CONTRAST."
  (let* ((fg (romacs-color-hex (face-foreground 'default nil t)))
         (bg (romacs-color-hex (face-background 'default nil t)))
         (accent (romacs-ui-hue-colour hue bg fg contrast)))
    (when (and fg bg accent)
      (romacs-color-legible
       (romacs-color-mix (romacs-color-mix fg bg soften) accent tint)
       bg contrast))))

(defun romacs-mail--derive-quote-faces ()
  "Derive theme-matched multi-depth quote text and rail faces."
  (let ((bg (romacs-color-hex (face-background 'default nil t)))
        (fg (romacs-color-hex (face-foreground 'default nil t)))
        (specs '((0.16 0.24 5.5 nil) (0.26 0.30 4.8 nil) (0.36 0.32 4.2 italic))))
    (cl-loop for hue in romacs-mail--quote-hues
             for (soften tint contrast slant) in specs
             for i from 0
             for text-col = (romacs-mail--quote-text-colour hue soften tint contrast)
             for rail-raw = (and bg fg (romacs-ui-hue-colour hue bg fg 3.5))
             for rail-col = (and rail-raw bg
                                 (romacs-color-legible (romacs-color-mix rail-raw bg 0.2) bg 3.2))
             do (romacs-mail--set-spec
                 (aref romacs-mail--quote-faces i)
                 (if slant (list :foreground text-col :slant slant) (list :foreground text-col))
                 (if slant '(:inherit shadow :slant italic) '(:inherit romacs-mail-snippet)))
             do (romacs-mail--set-spec
                 (aref romacs-mail--quote-rail-faces i)
                 (list :foreground rail-col)
                 `(:inherit ,(aref romacs-mail--quote-rail-fallbacks i))))))

(defun romacs-mail--derive-neutral-faces ()
  "Derive theme-matched quote, snippet, rail, match, and selection faces."
  (romacs-mail--derive-quote-faces)
  (romacs-mail--set-spec 'romacs-mail-snippet (list :foreground (romacs-mail--blend 0.3)) '(:inherit shadow))
  (romacs-mail--set-spec 'romacs-mail-rail (list :foreground (romacs-mail--blend 0.6 3.0)) '(:inherit shadow))
  (romacs-mail--set-spec 'romacs-mail-context (list :foreground (romacs-mail--blend 0.65 3.0)) '(:inherit shadow))
  (pcase-let ((`(,fill ,text) (romacs-mail--match-colours))
              (bg (romacs-color-hex (face-background 'default nil t))))
    (romacs-mail--set-spec 'romacs-mail-match (list :background fill :foreground text :weight 'bold)
                           '(:inherit isearch))
    (romacs-mail--set-spec 'romacs-mail-hit-mark (list :foreground (and fill bg (romacs-color-legible fill bg 3.0)))
                           '(:inherit isearch)))
  (romacs-mail--set-spec 'romacs-mail-selected-away
                         (list :background (romacs-mail--half-selection) :extend t)
                         '(:inherit romacs-list-row)))

(defun romacs-mail--derive-faces (&rest _)
  "Give the author, snippet, rail, quote and selection faces the theme's colours."
  (when (display-graphic-p)
    (cl-loop for hue in romacs-mail--author-hues
             for i from 0
             do (romacs-mail--set-spec (aref romacs-mail-author-faces i)
                                       (list :foreground (romacs-ui-hue-colour hue))
                                       `(:inherit ,(aref romacs-mail--author-fallbacks i))))
    (cl-loop for hue in romacs-mail--chip-hues
             for face across romacs-mail--palette-faces
             do (romacs-mail--set-spec face
                                       (list :foreground (romacs-ui-hue-colour hue) :inherit 'romacs-mail-tag)
                                       '(:inherit romacs-mail-tag)))
    (let ((unread (romacs-ui-hue-colour romacs-mail--unread-hue)))
      (romacs-mail--set-spec 'romacs-mail-unread-mark (list :foreground unread) '(:inherit romacs-icons-blue))
      (romacs-mail--set-spec 'romacs-mail-tag-unread
                             (list :foreground unread :weight 'bold :inherit 'romacs-mail-tag)
                             '(:inherit (romacs-icons-blue romacs-mail-tag) :weight bold)))
    (let ((amber (romacs-ui-hue-colour romacs-mail--amber-hue))
          (chain (romacs-ui-hue-colour 38)))
      (romacs-mail--set-spec 'romacs-mail-flag-mark (list :foreground amber) '(:inherit warning))
      (romacs-mail--set-spec 'romacs-mail-tag-flagged (list :foreground amber :inherit 'romacs-mail-tag)
                             '(:inherit (warning romacs-mail-tag)))
      (romacs-mail--set-spec 'romacs-mail-tree-active (list :foreground chain) '(:inherit warning)))
    (romacs-mail--set-spec 'romacs-mail-muted (list :foreground (romacs-mail--blend 0.3)) '(:inherit font-lock-doc-face))
    (let ((fg (romacs-color-hex (face-foreground 'default nil t)))
          (bg (romacs-color-hex (face-background 'default nil t))))
      (romacs-mail--set-spec 'romacs-mail-subject (list :foreground (and fg bg (romacs-color-legible fg bg 7.0)))
                             '(:inherit default)))
    (romacs-mail--derive-neutral-faces)))

;; After the kit's faces, `romacs-list-row' among them, which it reads.
(add-hook 'romacs-chrome-faces-functions #'romacs-mail--derive-faces 90)
(romacs-mail--derive-faces)

;;; Tag chips

(defun romacs-mail-tag-face (tag)
  "Return the theme-derived face symbol for TAG."
  (or (cdr (assoc tag romacs-mail--tag-faces))
      (aref romacs-mail--palette-faces
            (mod (sxhash-equal tag) (length romacs-mail--palette-faces)))))

(defconst romacs-mail-tag-chip-cols 18
  "Widest a tag chip is: a longer tag's name ends in `…'.")

(defun romacs-mail-format-tag (tag &optional cols)
  "Format TAG as a coloured chip string, at most COLS wide (by default
`romacs-mail-tag-chip-cols'; t for its whole name)."
  (let* ((cols (or cols romacs-mail-tag-chip-cols))
         (name (if (eq cols t) tag (romacs-mail-truncate-width tag (- cols 2)))))
    (propertize (concat " " name " ") 'face (romacs-mail-tag-face tag)
                'help-echo (and (not (equal name tag)) tag))))

(defun romacs-mail-format-tags (tags)
  "Format TAGS (a list or vector of strings) as space-separated chips."
  (mapconcat #'romacs-mail-format-tag tags " "))

(defun romacs-mail-visible-tags (tags hidden)
  "Return deduplicated sorted TAGS excluding any string in HIDDEN."
  (let ((kept nil))
    (seq-doseq (tag tags)
      (when (and (stringp tag) (not (string-empty-p tag))
                 (not (member tag hidden)) (not (member tag kept)))
        (push tag kept)))
    (sort kept #'string<)))

(defconst romacs-mail--chip-least 5
  "Fewest columns a cut chip takes: a space, two letters, `…', a space.")

(defun romacs-mail-format-tags-bounded (tags hidden max-cols)
  "Format visible TAGS (excluding HIDDEN), sorted, within MAX-COLS columns.
Chips keep their order at every width: whole ones while they fit, then
the next takes the room left, cut with `…', and a `+N' chip counts any
more.  A whole chip gives way when what follows it could not show."
  (let* ((tags (romacs-mail-visible-tags tags hidden))
         (chips (mapcar #'romacs-mail-format-tag tags))
         (whole 0) (used 0) (line nil))
    (cl-loop for chip in chips
             for width = (+ used (if (zerop whole) 0 1) (string-width chip))
             while (<= width max-cols)
             do (setq used width whole (1+ whole)))
    (while (not (setq line (romacs-mail--chips-ending chips tags whole max-cols)))
      (setq whole (1- whole)))
    line))

(defun romacs-mail--chips-ending (chips tags whole max-cols)
  "The first WHOLE of CHIPS, then the next of TAGS cut to the room left and
a `+N' for the rest, in MAX-COLS; nil when what follows the whole chips
cannot show, unless there are none."
  (let* ((more (lambda (n) (propertize (format " +%d " n) 'face 'romacs-mail-tag)))
         (line (mapconcat #'identity (take whole chips) " "))
         (rest (nthcdr whole tags))
         (sep (if (> whole 0) 1 0))
         (reserve (if (cdr rest) (1+ (string-width (funcall more (length (cdr rest))))) 0))
         (room (- max-cols (string-width line) sep reserve)))
    (when (and rest (>= room romacs-mail--chip-least))
      (setq line (concat line (make-string sep ?\s)
                         (romacs-mail-format-tag (car rest) (min room romacs-mail-tag-chip-cols)))
            rest (cdr rest)))
    (if (null rest)
        line
      (let ((tail (funcall more (length rest))))
        (cond ((<= (+ (string-width line) (if (string-empty-p line) 0 1) (string-width tail)) max-cols)
               (concat line (if (string-empty-p line) "" " ") tail))
              ((= whole 0) (if (string-empty-p line) "" line)))))))

;;; Quoted text

(defun romacs-mail-attribution-p (line)
  "Return non-nil when LINE looks like a reply attribution (`... writes:')."
  (string-match-p "\\(?:writes\\|wrote\\):[ \t]*\\'" line))

(defun romacs-mail-quote-depth (line)
  "Return the quote nesting depth of LINE (count of leading `>' markers)."
  (let ((trimmed (string-trim-left line)))
    (if (string-match "\\`\\(?:>[ \t]*\\)+" trimmed)
        (cl-count ?> (substring trimmed 0 (match-end 0)))
      0)))

(defun romacs-mail-body-blocks (text fold-depth)
  "Split TEXT into blocks: (text . LINE), (quote . LINES), or (deep-quote . LINES).
Quotes at depth FOLD-DEPTH or deeper (when FOLD-DEPTH is non-nil) become
`deep-quote' blocks; shallower quotes stay `quote' blocks.  CRLF counts as LF."
  (let ((blocks nil) (kind nil) (run nil))
    (dolist (line (split-string (string-replace "\r\n" "\n" text) "\n"))
      (let* ((depth (romacs-mail-quote-depth line))
             (line-kind (cond ((= depth 0) 'text)
                              ((and fold-depth (>= depth fold-depth)) 'deep-quote)
                              (t 'quote))))
        (if (eq line-kind 'text)
            (progn
              (when run (push (cons kind (nreverse run)) blocks) (setq kind nil run nil))
              (push (cons 'text line) blocks))
          (unless (eq line-kind kind)
            (when run (push (cons kind (nreverse run)) blocks))
            (setq kind line-kind run nil))
          (push line run))))
    (when run (push (cons kind (nreverse run)) blocks))
    (nreverse blocks)))

(defun romacs-mail--propertize-quote-prefix (prefix)
  "Return copy of quote PREFIX with each `>' styled as a depth-coded `│' rail."
  (let ((out (copy-sequence prefix))
        (len (length prefix))
        (level 0))
    (dotimes (i len)
      (when (eq (aref prefix i) ?>)
        (let* ((rail-face (aref romacs-mail--quote-rail-faces (min level 2)))
               (next (and (< (1+ i) len) (aref prefix (1+ i))))
               (bar (if (memq next '(?\s ?\t)) "│" "│ ")))
          (add-text-properties i (1+ i)
                               (list 'face rail-face
                                     'display (propertize bar 'face rail-face))
                               out)
          (setq level (1+ level)))))
    out))

(defun romacs-mail-propertize-quote (line &optional key)
  "Propertize quoted LINE with depth-coded vertical rails and quote face.
When KEY is non-nil, attach `romacs-mail-fold' KEY."
  (let* ((trimmed (string-trim-left line))
         (markers (if (string-match "\\`\\(?:>[ \t]*\\)+" trimmed) (match-end 0) 1))
         (prefix-end (+ (- (length line) (length trimmed)) markers))
         (prefix (substring line 0 prefix-end))
         (depth (max 1 (cl-count ?> prefix)))
         (body-face (aref romacs-mail--quote-faces (min (1- depth) 2)))
         (res (concat (romacs-mail--propertize-quote-prefix prefix)
                      (propertize (substring line prefix-end) 'face body-face)
                      "\n")))
    (when key (put-text-property 0 (length res) 'romacs-mail-fold key res))
    res))

(provide 'romacs-mail-look)
;;; romacs-mail-look.el ends here
