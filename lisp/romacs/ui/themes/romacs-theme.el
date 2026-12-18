;;; romacs-theme.el --- Themes from one palette: colours, slots, faces  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
;; Portions Copyright (C) 2010-2026 Free Software Foundation, Inc., from
;; GNU Emacs lisp/color.el (the sRGB, CIE XYZ and Oklab conversions), kept
;; as the GPL requires.

;;; Commentary:
;; Start with `def-romacs-theme' and the examples in doc/themes.org.
;; romacs-theme-spec.el defines the palette slots, their derivation
;; rules, the Modus settings and how a theme's face overrides merge.
;; Here `romacs-theme-resolve' reads the slots and `romacs-theme-faces'
;; colours the faces in `romacs-theme-face-table'.
;;
;; In a bare workspace those rows become the faces' own specs.  With
;; Custom, `romacs-theme-define' builds a GNU theme over Modus's table
;; (romacs-theme-modus.el), using either a Modus palette or the whole
;; set of roles derived from the theme (romacs-theme-roles.el).  Sizes
;; and families follow the user's typography options in every theme.

;;; Code:

(require 'romacs-theme-spec
         (and (null load-path)
              (expand-file-name "romacs-theme-spec" (file-name-directory load-file-name))))

;;;; Colours

(defun romacs-theme--second (list)
  "LIST's second element (the machine's own prelude has no `cadr')."
  (car (cdr list)))

(defvar romacs-color--memo (make-hash-table :test 'equal)
  "What the pure colour functions below answered, by their arguments: a
theme's floors ask the same questions many times over.")

(defun romacs-color--remember (key value)
  "Keep VALUE under KEY in `romacs-color--memo', which stays small, and
answer VALUE."
  (when (> (hash-table-count romacs-color--memo) 20000) (clrhash romacs-color--memo))
  (puthash key value romacs-color--memo))

(defun romacs-color-floor-on (fg backgrounds minimum)
  "FG, or when it shows below the contrast MINIMUM on any of BACKGROUNDS,
the colours it is drawn over, FG moved in Oklab lightness until it
reaches it on all of them: away from the one it shows worst on first,
then the other way; when neither reaches it, the end that comes closest.
Only the foreground moves."
  (let ((key (list fg backgrounds minimum)))
    (or (gethash key romacs-color--memo)
        (romacs-color--remember key (romacs-color--floor-on fg backgrounds minimum)))))

(defun romacs-color-floor (fg bg minimum)
  "FG floored at the contrast MINIMUM on BG (`romacs-color-floor-on')."
  (romacs-color-floor-on fg (list bg) minimum))

(defun romacs-color-hex (color)
  "COLOR as #rrggbb: a #rrggbb as it is, a name as the frame resolves it;
nil when it is no colour the frame knows, or in a launch with no frame
colours (no `color-values')."
  (cond ((not (stringp color)) nil)
        ((string-match-p "\\`#[[:xdigit:]]\\{6\\}\\'" color) color)
        ((and (fboundp 'color-values) (color-values color))
         (apply #'format "#%02x%02x%02x" (mapcar (lambda (v) (ash v -8)) (color-values color))))))

(defun romacs-color-band (bg fg &optional contrast)
  "BG, #rrggbb, mixed toward FG until it stands CONTRAST (1.15 by default)
apart from BG: a surface or a band that shows on a black background as
on a white one.  Nil when no band does that and keeps FG readable on it
\(3:1), a theme whose text barely stands off its background."
  (let ((contrast (or contrast 1.15)) (amount 0.05) band)
    (while (progn (setq band (romacs-color-mix bg fg (min amount 1.0)))
                  (and (< (romacs-color-contrast band bg) contrast) (< amount 1.0)))
      (setq amount (+ amount 0.02)))
    ;; The least mix that stands apart, between the last step and this:
    ;; the most room left for the text.
    (let ((low (if (= amount 0.05) 0.0 (- amount 0.02))) (high (min amount 1.0)))
      (when (>= (romacs-color-contrast band bg) contrast)
        (dotimes (_ 8)
          (let ((mid (/ (+ low high) 2)))
            (if (>= (romacs-color-contrast (romacs-color-mix bg fg mid) bg) contrast) (setq high mid) (setq low mid))))
        ;; A mix is rounded to whole channels, its contrasts not quite
        ;; even along the way: the first nearby one that meets both.
        (let ((at (max 0.0 (- high 0.01))) (found nil))
          (while (and (not found) (<= at (min 1.0 (+ high 0.02))))
            (let ((try (romacs-color-mix bg fg at)))
              (when (and (>= (romacs-color-contrast try bg) contrast) (>= (romacs-color-contrast fg try) 3.0))
                (setq found try)))
            (setq at (+ at 0.001)))
          found)))))

(defun romacs-color-legible (color &optional background contrast)
  "COLOR moved in lightness until it reads on BACKGROUND (the default
face's, by default) at CONTRAST (WCAG's 4.5:1 for text, by default), its
hue kept, as #rrggbb; nil when either is no colour the frame knows.
Either may be named in any form the frame resolves."
  (let ((fg (romacs-color-hex color))
        (bg (romacs-color-hex (or background (and (fboundp 'face-background) (face-background 'default nil t))))))
    (and fg bg (romacs-color-floor fg bg (or contrast 4.5)))))

;;;; Resolving palette slots

(defun romacs-theme--reader (palette rule-of)
  "A function reading a slot of PALETTE, (SLOT VALUE) rows, the first of a
slot winning: a row's value (a slot name in its place is that slot's;
`mode' is a symbol), else the rule RULE-OF (hash table or function) gives
for the slot.  Each slot is computed once; `unspecified' reads as itself."
  (let ((given (make-hash-table :test 'eq :size (length palette)))
        (done (make-hash-table :test 'eq :size 64))
        (table-p (hash-table-p rule-of)) (get nil))
    (dolist (row palette) (unless (gethash (car row) given) (puthash (car row) row given)))
    (setq get (lambda (slot)
                (let ((known (gethash slot done 'none)))
                  (cond ((eq slot 'unspecified) slot)
                        ((eq known 'busy) (error "Palette slot `%s' refers to itself" slot))
                        ((not (eq known 'none)) known)
                        (t (puthash slot 'busy done)
                           (let* ((row (gethash slot given))
                                  (rule (if table-p (gethash slot rule-of) (funcall rule-of slot)))
                                  (value (cond ((and row (eq slot 'mode)) (romacs-theme--second row))
                                               (row (let ((v (romacs-theme--second row)))
                                                      (if (symbolp v) (funcall get v) v)))
                                               ((null rule) (error "Palette slot `%s' is missing" slot))
                                               ((symbolp rule) (funcall get rule))
                                               (t (romacs-theme--apply rule get)))))
                             (puthash slot value done)
                             value))))))
    get))

(defun romacs-theme-resolve (palette)
  "PALETTE with every slot of `romacs-theme-slots', as an alist
\(SLOT . VALUE): a slot PALETTE names is its value, every other one is
derived by `romacs-theme-rules'."
  (let ((get (romacs-theme--reader palette romacs-theme--rule-index)) (out nil))
    (dolist (slot romacs-theme-slots (nreverse out))
      (push (cons slot (funcall get slot)) out))))

(defun romacs-theme--apply (rule get)
  "Apply RULE, (OP ARGS...) of `romacs-theme-rules', reading slots by GET."
  (let ((op (car rule)))
    (if (eq op 'call)
        (funcall (nth 1 rule) get)
      (let* ((a (nth 1 rule)) (a (if (symbolp a) (funcall get a) a))
             (b (nth 2 rule)) (b (if (symbolp b) (funcall get b) b)))
        (cond ((eq op 'mix) (romacs-color-mix a b (let ((c (nth 3 rule))) (if (symbolp c) (funcall get c) c))))
              ((eq op 'floor) (romacs-color-floor a b (let ((c (nth 3 rule))) (if (symbolp c) (funcall get c) c))))
              ((eq op 'chroma) (romacs-color-chroma a b))
              ((eq op 'rotate) (romacs-color-rotate a b (let ((c (nth 3 rule))) (if (symbolp c) (funcall get c) c))))
              ((eq op 'lift-away) (romacs-color-lift a (if (eq (funcall get 'mode) 'light) (- b) b)))
              (t (error "Unknown palette rule %S" rule)))))))

;;;; Faces

(defconst romacs-theme-face-table
  '(;; Core.
    (default :foreground (text fg) :background bg)
    (cursor :background cursor)
    (region :background bg-region :extend t)
    (secondary-selection :background bg-highlight :extend t)
    (highlight :background bg-highlight)
    (hl-line :background bg-highlight :extend t)
    ;; Windows are panes apart (romacs-chrome.el): fringes, dividers and
    ;; borders are the window background, so no strip shows beside a
    ;; window, as the reference session's invisible dividers do; an
    ;; indicator with a face of its own (flymake's, diff-hl's) shows.
    (fringe :foreground bg :background bg)
    (window-divider :foreground bg :background bg)
    (window-divider-first-pixel :foreground bg :background bg)
    (window-divider-last-pixel :foreground bg :background bg)
    (vertical-border :foreground bg :background bg)
    (internal-border :background bg)
    (child-frame-border :background border)
    (border :background border)
    (minibuffer-prompt :foreground (text prompt))
    (mode-line :foreground (text fg bg-mode-line) :background bg-mode-line)
    (mode-line-active :inherit mode-line)
    (mode-line-inactive :foreground (dim fg-mode-line-inactive bg-mode-line-inactive)
                        :background bg-mode-line-inactive)
    (mode-line-buffer-id :foreground (text fg-bright bg-mode-line) :weight bold)
    (mode-line-emphasis :foreground (text accent bg-mode-line))
    (mode-line-highlight :background hover)
    (header-line :inherit mode-line :foreground (text fg bg-alt) :background bg-alt)
    (tab-bar :inherit variable-pitch :foreground (text fg bg-dark) :background bg-dark)
    (tab-line :inherit variable-pitch :foreground (text fg bg-dark) :background bg-dark)
    (line-number :inherit default :foreground (dim fg-muted))
    ;; The current line's number in the bright cyan, bold; no band.
    (line-number-current-line :inherit (bold default) :foreground (text cyan))
    (show-paren-match :background bg-paren)
    (show-paren-mismatch :foreground bg :background error)
    (isearch :foreground (text fg-bright bg-search-current) :background bg-search-current)
    (isearch-fail :foreground (text error))
    (lazy-highlight :foreground (text fg-bright bg-search) :background bg-search)
    (match :background bg-match)
    (error :foreground (text error))
    (warning :foreground (text warning))
    (success :foreground (text success))
    (link :foreground (text link) :underline t)
    (link-visited :foreground (text magenta) :underline t)
    (button :inherit link)
    (shadow :foreground (dim fg-muted))
    (romacs-agent-log-activity-idle :foreground (text fg-muted))
    (trailing-whitespace :background red)
    (escape-glyph :foreground (text orange))
    (homoglyph :foreground (text orange))
    (nobreak-space :foreground (text orange) :underline t)
    (tooltip :inherit variable-pitch :foreground (text fg glass) :background glass)
    ;; Keys stand out by weight and colour, on no box or band of their own.
    (help-key-binding :inherit (bold fixed-pitch) :foreground (text keybind bg bg-alt glass))
    (completions-first-difference :foreground (text fg-bright))
    (completions-annotations :foreground (dim fg-muted))
    (completions-highlight :background selection)
    ;; Font-lock: no bold or italic constructs.
    (font-lock-keyword-face :foreground (text keyword))
    (font-lock-function-name-face :foreground (text function))
    (font-lock-function-call-face :foreground (text function))
    (font-lock-variable-name-face :foreground (text variable))
    (font-lock-variable-use-face :foreground (text variable))
    (font-lock-type-face :foreground (text type))
    (font-lock-constant-face :foreground (text constant))
    (font-lock-string-face :foreground (text string))
    (font-lock-builtin-face :foreground (text builtin))
    (font-lock-doc-face :foreground (text doc))
    (font-lock-preprocessor-face :foreground (text preprocessor))
    (font-lock-negation-char-face :foreground (text negation))
    (font-lock-warning-face :foreground (text fl-warning))
    (font-lock-regexp-grouping-backslash :foreground (text regexp))
    (font-lock-regexp-grouping-construct :foreground (text regexp))
    (font-lock-number-face :foreground (text constant))
    (font-lock-comment-face :foreground (dim comment))
    (font-lock-comment-delimiter-face :inherit font-lock-comment-face)
    ;; Romacs chrome.
    (romacs-pane-focus :foreground glow)
    (romacs-pane-border :foreground border)
    (romacs-layer-glow :foreground glow)
    (romacs-layer-glass :background glass)
    (romacs-layer-toast :foreground (text fg glass) :background glass)
    (romacs-layer-selection :background glass-selection)
    (romacs-landing-mark :foreground glow)
    (romacs-landing-word :foreground fg-bright)
    ;; The selected candidate's own text floored on its row, so it reads
    ;; as well as its neighbours (a match or annotation keeps its face).
    (romacs-complete-current :background glass-selection :extend t :foreground (text fg glass-selection))
    ;; Matches show on the panel and on its selected row.
    (romacs-complete-match :foreground (text accent glass glass-selection))
    (romacs-complete-prompt :foreground (text fg-dim* glass))
    (completions-common-part :foreground (text accent bg selection))
    (romacs-comment :foreground (dim comment))
    (romacs-code :foreground (text string))
    (romacs-result :foreground (text constant))
    (orderless-match-face-0 :foreground (text accent))
    (orderless-match-face-1 :foreground (text accent-alt))
    (orderless-match-face-2 :foreground (text magenta))
    (orderless-match-face-3 :foreground (text cyan))
    ;; The pane headers' faces are not here: romacs-pane-header.el derives
    ;; their grounds, hairline and text from the frame's colours and the
    ;; pane dim, so every theme's read alike, dimmed too.
    ;; Headings: Rum's weights (its Modus `headings': 1 ultrabold, 2
    ;; semibold, the rest Modus's bold), on outline and Org headings alike;
    ;; their sizes are the typography's, not a theme's.
    (outline-1 :foreground (text red) :weight ultrabold)
    (org-level-1 :foreground (text red) :weight ultrabold)
    (outline-2 :foreground (text yellow) :weight semibold)
    (org-level-2 :foreground (text yellow) :weight semibold)
    (outline-3 :foreground (text blue) :weight bold)
    (org-level-3 :foreground (text blue) :weight bold)
    (outline-4 :foreground (text magenta) :weight bold)
    (org-level-4 :foreground (text magenta) :weight bold)
    (outline-5 :foreground (text green) :weight bold)
    (org-level-5 :foreground (text green) :weight bold)
    (outline-6 :foreground (text orange) :weight bold)
    (org-level-6 :foreground (text orange) :weight bold)
    (outline-7 :foreground (text cyan) :weight bold)
    (org-level-7 :foreground (text cyan) :weight bold)
    (outline-8 :foreground (text fg-dim*) :weight bold)
    (org-level-8 :foreground (text fg-dim*) :weight bold)
    ;; The terminal.
    (ansi-color-black :foreground ansi-0 :background ansi-0)
    (ansi-color-bright-black :foreground ansi-8 :background ansi-8)
    (ansi-color-red :foreground ansi-1 :background ansi-1)
    (ansi-color-bright-red :foreground ansi-9 :background ansi-9)
    (ansi-color-green :foreground ansi-2 :background ansi-2)
    (ansi-color-bright-green :foreground ansi-10 :background ansi-10)
    (ansi-color-yellow :foreground ansi-3 :background ansi-3)
    (ansi-color-bright-yellow :foreground ansi-11 :background ansi-11)
    (ansi-color-blue :foreground ansi-4 :background ansi-4)
    (ansi-color-bright-blue :foreground ansi-12 :background ansi-12)
    (ansi-color-magenta :foreground ansi-5 :background ansi-5)
    (ansi-color-bright-magenta :foreground ansi-13 :background ansi-13)
    (ansi-color-cyan :foreground ansi-6 :background ansi-6)
    (ansi-color-bright-cyan :foreground ansi-14 :background ansi-14)
    (ansi-color-white :foreground ansi-7 :background ansi-7)
    (ansi-color-bright-white :foreground ansi-15 :background ansi-15)
    ;; Packages in Romacs's Lisp and daily use.
    (diff-added :background diff-add :extend t)
    (diff-removed :background diff-remove :extend t)
    (diff-changed :background diff-change :extend t)
    (diff-refine-added :background diff-add-refine)
    (diff-refine-removed :background diff-remove-refine)
    (diff-refine-changed :background diff-change-refine)
    (diff-header :background bg-alt :extend t)
    (diff-file-header :foreground (text fg-bright bg-alt) :background bg-alt :extend t)
    (diff-hunk-header :foreground (text accent-alt bg-alt) :background bg-alt :extend t)
    (dired-directory :foreground (text accent-alt))
    (dired-symlink :foreground (text cyan))
    (dired-marked :foreground (text yellow))
    (dired-flagged :foreground (text red))
    (dired-header :foreground (text accent))
    ;; Icons' hues (romacs-icons.el): the palette's, sized by `romacs-icon'
    ;; as their defface specs are, which a theme's spec replaces.
    (romacs-icons-red :inherit romacs-icon :foreground (text red))
    (romacs-icons-orange :inherit romacs-icon :foreground (text orange))
    (romacs-icons-yellow :inherit romacs-icon :foreground (text yellow))
    (romacs-icons-green :inherit romacs-icon :foreground (text green))
    (romacs-icons-cyan :inherit romacs-icon :foreground (text cyan))
    (romacs-icons-blue :inherit romacs-icon :foreground (text blue))
    (romacs-icons-magenta :inherit romacs-icon :foreground (text magenta))
    (romacs-icons-dim :inherit romacs-icon :foreground (dim fg-muted))
    (org-block :background bg-block :extend t)
    (org-block-begin-line :background bg-block-delimiter :extend t)
    (org-block-end-line :inherit org-block-begin-line)
    ;; A Markdown code block on Org's src block band.
    (romacs-markdown-code-block :inherit fixed-pitch :background bg-block :extend t)
    (org-todo :foreground (text bright-green))
    (org-done :foreground (dim fg-muted))
    (org-date :foreground (text cyan) :underline t)
    (org-link :inherit link)
    (org-table :foreground (text fg-light))
    (org-code :foreground (text string))
    (org-verbatim :foreground (text constant))
    (compilation-error :inherit error)
    (compilation-warning :inherit warning)
    (compilation-info :inherit success)
    (flymake-error :underline (wave error))
    (flymake-warning :underline (wave warning))
    (flymake-note :underline (wave info))
    ;; A misspelling is no error: amber, as jinx's, apart from red links.
    (flyspell-incorrect :underline (wave warning))
    (which-key-key-face :foreground (text accent))
    (which-key-command-description-face :foreground (text fg))
    (eshell-prompt :foreground (text accent))
    (comint-highlight-prompt :foreground (text accent)))
  "The faces a resolved palette gives, as rows (FACE ATTRIBUTE VALUE ...)
that `romacs-theme-faces' reads.  The VALUE of a colour attribute
\(`romacs-theme--colour-attributes') reads the palette: a slot's name is
its colour; (text SLOT ON...) is SLOT's colour floored to 4.5:1 against
each ON slot's (default `bg'), for text; (dim SLOT [ON]) floored to 3:1
against ON's (default `bg'), for de-emphasised text; (wave SLOT) a wavy
underline in SLOT's colour floored to 3:1 against `bg'; t is t.
Every other VALUE is itself.  A row
sets colours and styles, never a size; where GNU's own spec gives a face
its font by inheritance (`fixed-pitch', `variable-pitch', the mode
line's), the row keeps it, since a theme's spec replaces the face's own.")

(defun romacs-theme--slot (slot palette)
  "SLOT's value in PALETTE, an alist or hash table."
  (if (hash-table-p palette) (gethash slot palette) (cdr (assq slot palette))))

(defun romacs-theme--row-colour (value palette)
  "VALUE, a colour attribute's in `romacs-theme-face-table', on resolved PALETTE."
  (if (symbolp value)
      (if (eq value t) t (romacs-theme--slot value palette))
    (let* ((kind (car value)) (colour (romacs-theme--slot (nth 1 value) palette))
           (ons (nthcdr 2 value))
           (on (or (and ons (romacs-theme--slot (car ons) palette)) (romacs-theme--slot 'bg palette))))
      (cond ((eq kind 'text)
             (romacs-color-floor-on
              colour
              (if (cdr ons) (let ((bgs nil)) (dolist (each ons (nreverse bgs)) (push (romacs-theme--slot each palette) bgs)))
                (list on))
              4.5))
            ((eq kind 'dim) (romacs-color-floor colour on 3.0))
            ((eq kind 'wave) (list :style 'wave :color (romacs-color-floor colour on 3.0)))
            (t (error "Unknown colour %S in `romacs-theme-face-table'" value))))))

(defun romacs-theme--row-face (row palette)
  "ROW of `romacs-theme-face-table' as a face row on resolved PALETTE."
  (let ((attributes (cdr row)) (out nil))
    (while attributes
      (let ((key (car attributes)) (value (car (cdr attributes))))
        (push key out)
        (push (if (memq key romacs-theme--colour-attributes) (romacs-theme--row-colour value palette) value) out))
      (setq attributes (cdr (cdr attributes))))
    (list (car row) (list (cons t (nreverse out))))))

(defun romacs-theme--faces-from (rows palette)
  "Face rows for ROWS of `romacs-theme-face-table' on resolved PALETTE."
  (let ((index (if (hash-table-p palette) palette (romacs-theme--binding-index palette)))
        (out nil))
    (dolist (row rows (nreverse out))
      (push (romacs-theme--row-face row index) out))))

(defun romacs-theme-faces (palette)
  "The faces of resolved PALETTE (`romacs-theme-resolve'), as
`custom-theme-set-faces' takes them: ((FACE ((t ATTRIBUTES))) ...), a
row for each of `romacs-theme-face-table'."
  (romacs-theme--faces-from romacs-theme-face-table palette))

(defun romacs-theme--romacs-face-p (face)
  "Whether FACE is one Romacs's engine colours over a Modus table: Romacs's
own faces, the fringes and dividers a pane is separated without,
`font-lock-comment-delimiter-face', which keeps GNU's defface relation
(it inherits `font-lock-comment-face', as GNU's own tests and every
change to the comment face expect) where Modus gives it the comment's
colour directly, and `flyspell-incorrect', the spell marks it paints, in
the warning colour where Modus gives the error one."
  (let ((name (symbol-name face)))
    (or (and (>= (length name) 7) (equal (substring name 0 7) "romacs-"))
        (memq face '(fringe window-divider window-divider-first-pixel window-divider-last-pixel vertical-border
                     font-lock-comment-delimiter-face flyspell-incorrect)))))

(defconst romacs-theme--romacs-face-table
  (let ((out nil))
    (dolist (row romacs-theme-face-table (nreverse out))
      (when (romacs-theme--romacs-face-p (car row)) (push row out))))
  "The rows of `romacs-theme-face-table' selected by `romacs-theme--romacs-face-p'.")

;;;; Themes

;; Begin: generated by tools/import-omarchy-palettes.
(defconst romacs-theme-bundled
  '((default dark default)
    (rum dark rum)
    (acario-dark dark acario)
    (acario-light light acario)
    (ayu-dark dark ayu)
    (ayu-light light ayu)
    (ayu-mirage dark ayu)
    (badger dark badger)
    (bluloco-dark dark bluloco)
    (bluloco-light light bluloco)
    (catppuccin-latte light catppuccin)
    (catppuccin-mocha dark catppuccin)
    (challenger-deep dark challenger-deep)
    (city-lights dark city-lights)
    (dark-plus dark dark-plus)
    (dracula dark dracula)
    (earl-grey light earl-grey)
    (ephemeral dark ephemeral)
    (everforest-dark dark everforest)
    (everforest-light light everforest)
    (fairy-floss dark fairy-floss)
    (feather-dark dark feather)
    (feather-light light feather)
    (flatwhite light flatwhite)
    (gruvbox-dark dark gruvbox)
    (gruvbox-light light gruvbox)
    (henna dark henna)
    (homage-black dark homage)
    (homage-white light homage)
    (horizon dark horizon)
    (iosvkem dark iosvkem)
    (ir-black dark ir-black)
    (kanagawa-lotus light kanagawa)
    (kanagawa-wave dark kanagawa)
    (lantern dark lantern)
    (laserwave dark laserwave)
    (leet dark leet)
    (manegarm dark manegarm)
    (material dark material)
    (miramare dark miramare)
    (molokai dark molokai)
    (monokai-classic dark monokai-classic)
    (moonlight dark moonlight)
    (nord-aurora dark nord-aurora)
    (nord-light light nord)
    (nord dark nord)
    (nova dark nova)
    (oceanic-next dark oceanic-next)
    (oksolar-dark dark oksolar)
    (oksolar-light light oksolar)
    (old-hope dark old-hope)
    (one-dark dark one)
    (one-light light one)
    (opera-light light opera-light)
    (outrun-electric dark outrun-electric)
    (peacock dark peacock)
    (pine dark pine)
    (plain-dark dark plain)
    (plain light plain)
    (rose-pine-dawn light rose-pine)
    (rose-pine-main dark rose-pine)
    (rouge dark rouge)
    (shades-of-purple dark shades-of-purple)
    (snazzy dark snazzy)
    (solarized-dark-high-contrast dark solarized)
    (solarized-dark dark solarized)
    (solarized-light light solarized)
    (sourcerer dark sourcerer)
    (spacegrey dark spacegrey)
    (tokyonight-day light tokyonight)
    (tokyonight-night dark tokyonight)
    (tomorrow-day light tomorrow)
    (tomorrow-night dark tomorrow)
    (vibrant dark vibrant)
    (wilmersdorf dark wilmersdorf)
    (winter-is-coming-dark-blue dark winter-is-coming)
    (winter-is-coming-light light winter-is-coming)
    (xcode dark xcode)
    (zenburn dark zenburn)
    (omarchy-catppuccin dark omarchy-catppuccin)
    (omarchy-catppuccin-latte light omarchy-catppuccin)
    (omarchy-ethereal dark omarchy-ethereal)
    (omarchy-everforest dark omarchy-everforest)
    (omarchy-flexoki-light light omarchy-flexoki-light)
    (omarchy-gruvbox dark omarchy-gruvbox)
    (omarchy-hackerman dark omarchy-hackerman)
    (omarchy-jade-horse dark omarchy-jade-horse)
    (omarchy-kanagawa dark omarchy-kanagawa)
    (omarchy-last-horizon dark omarchy-last-horizon)
    (omarchy-lumon dark omarchy-lumon)
    (omarchy-lupine light omarchy-lupine)
    (omarchy-matte-black dark omarchy-matte-black)
    (omarchy-miasma dark omarchy-miasma)
    (omarchy-nord dark omarchy-nord)
    (omarchy-retro-82 dark omarchy-retro-82)
    (omarchy-ristretto dark omarchy-ristretto)
    (omarchy-rose-pine light omarchy-rose-pine)
    (omarchy-solitude dark omarchy-solitude)
    (omarchy-starship dark omarchy-starship)
    (omarchy-tokyo-night dark omarchy-tokyo-night)
    (omarchy-vantablack dark omarchy-vantablack)
    (omarchy-white light omarchy-white))
  "The themes Romacs ships, as (NAME MODE FAMILY).")
;; End: generated by tools/import-omarchy-palettes.

;; GNU's `theme-list-variants' reads a theme's family from its symbol, which
;; a theme not loaded yet would not have.
(defun romacs-theme--register (rows)
  "Give each theme of ROWS, (NAME MODE FAMILY), the properties GNU's
variant lookup reads."
  (dolist (entry rows)
    (put (car entry) 'theme-properties
         (list :kind 'color-scheme :background-mode (nth 1 entry) :family (nth 2 entry)))))

(romacs-theme--register romacs-theme-bundled)

;;;; Defining a theme

(defun romacs-theme--custom-define (name doc properties mode rows)
  "Declare theme NAME as GNU's theme over ROWS (`romacs-theme-rows'): the
adapter from that value to Custom."
  (custom-declare-theme name (intern (concat (symbol-name name) "-theme")) doc
                        (list :kind 'color-scheme :background-mode mode :family (plist-get properties :family)))
  (apply #'custom-theme-set-faces name (plist-get rows :faces))
  (let ((variables (plist-get rows :variables)))
    (when variables
      (apply #'custom-theme-set-variables name
             (mapcar (lambda (row) (list (car row) (list 'quote (romacs-theme--second row)))) variables))))
  (provide-theme name))

(defun romacs-theme--table-rows (properties palette)
  "`romacs-theme-rows''s value for a theme of PROPERTIES with its own
roles, on PALETTE (lisp/romacs/ui/themes/romacs-theme-roles.el)."
  (require 'romacs-theme-roles)
  (romacs-theme-roles-rows palette (plist-get properties :faces) (plist-get properties :variables)))

(defun romacs-theme--plain-rows (properties resolved)
  "`romacs-theme-rows''s value for a theme of PROPERTIES on a Modus
palette, or in a launch without Custom: with :modus, Modus's table with
Romacs's own faces over it and :floor's floors, else RESOLVED's faces;
:faces on top of either."
  (let ((modus (plist-get properties :modus))
        (mode (plist-get properties :mode))
        (own (plist-get properties :faces)))
    (if (null modus)
        (let ((delta (romacs-theme--delta nil own mode resolved)))
          (list :palette resolved :faces (romacs-theme--apply-delta (romacs-theme-faces resolved) delta) :delta delta))
      (require 'romacs-theme-modus)
      (let* ((settings (romacs-theme--modus-settings modus mode))
             (baseline (romacs-theme--merge-rows
                        (car settings) (romacs-theme--faces-from romacs-theme--romacs-face-table resolved)))
             (floors (when (plist-get properties :floor)
                       (require 'romacs-theme-roles)
                       (romacs-theme-roles-floors baseline resolved)))
             (delta (romacs-theme--delta floors own mode resolved)))
        (list :palette resolved :faces (romacs-theme--apply-delta baseline delta)
              :delta delta :floors floors :variables (cdr settings))))))

(defun romacs-theme-define (name doc &rest properties)
  "Define theme NAME, documented by DOC, from PROPERTIES :palette (base
and pinned slots, `romacs-theme-resolve'), :mode and :family.  Where
Custom is loaded it is GNU's theme, enabled and disabled as any other,
and its faces are Modus's table, so every theme maps and sizes faces
alike: with :modus (`romacs-theme--modus-palette') the table is over that
palette, Romacs's own faces over it from :palette, then :floor's floors
and :faces on top; without, the palette makes every role of the table
itself (lisp/romacs/ui/themes/romacs-theme-roles.el), floors apply,
and :faces and :variables, as `def-romacs-theme' takes them, go on top.
Elsewhere (a launch without GNU's Lisp) its faces, `romacs-theme-faces',
are declared as the faces' own specs.  :faces set no font
\(`romacs-theme-typography-attributes').
:style is kept as the theme's `romacs-style' property.  Defining it
changes no face that shows."
  (let* ((given (plist-get properties :palette))
         (mode (or (plist-get properties :mode) (romacs-theme--second (assq 'mode given))
                   (romacs-theme--infer-mode given)))
         (properties (plist-put (copy-sequence properties) :mode mode))
         (palette (if (assq 'mode given) given (cons (list 'mode mode) given)))
         (custom (fboundp 'custom-theme-set-faces))
         (rows (if (and custom (not (plist-get properties :modus)))
                   (romacs-theme--table-rows properties palette)
                 (romacs-theme--plain-rows (if custom properties (plist-put properties :modus nil))
                                           (romacs-theme-resolve palette)))))
    (put name 'romacs-palette palette)
    (put name 'romacs-palette-resolved (plist-get rows :palette))
    (put name 'romacs-theme-rows rows)
    (put name 'romacs-style (plist-get properties :style))
    (if custom
        (romacs-theme--custom-define name doc properties mode rows)
      (dolist (row (plist-get rows :faces))
        (eval (list 'defface (car row) (list 'quote (romacs-theme--with-font (car row) (romacs-theme--second row)))
                    "From the theme.")
              t)))
    name))

(defun romacs-theme-rows (theme)
  "THEME's definition as data, a property list: :palette its effective
resolved palette (SLOT . VALUE), :roles the Modus names its table read
\(NAME . VALUE), :faces its rows (FACE SPEC) with floors and overrides
applied, each face once, :delta the attributes floors and the theme's own
overrides set (FACE . ATTRIBUTES), :floors the moves, and :variables its
rows (VARIABLE VALUE).  Custom's settings are made from this value; it
owes nothing to how a theme is applied."
  (get theme 'romacs-theme-rows))

(defun romacs-theme--own-attributes (face)
  "The attributes FACE's own spec (`face-defface-spec') gives every display."
  (let* ((own (assq t (get face 'face-defface-spec))) (rest (cdr own)))
    (if (and rest (consp (car rest)) (null (cdr rest))) (car rest) rest)))

(defun romacs-theme--with-font (face spec)
  "SPEC as FACE's own spec where there is no Custom: for `default', after
the attributes its spec already has, the launch font, which SPEC's
colours join."
  (let ((attributes (and (eq face 'default) (romacs-theme--own-attributes face))))
    (if attributes (list (cons t (append attributes (cdr (car spec))))) spec)))

(defconst romacs-theme--font-attributes '(:family :foundry :height :weight :slant :width)
  "The attributes of the `default' face that name its font.")

(defun romacs-theme--font ()
  "The `default' face's font attributes on the selected frame now, as a
property list."
  (let ((font nil))
    (dolist (attribute romacs-theme--font-attributes font)
      (setq font (append font (list attribute (face-attribute 'default attribute)))))))

(defun romacs-theme-color (slot &optional theme)
  "SLOT's colour: of the theme being defined, else of THEME (default the
first enabled theme that has a palette)."
  (cdr (assq slot (or romacs-theme--reading (romacs-theme-palette theme)))))

(defun romacs-theme--check-style (style)
  "STYLE, or signal: `flat', `modern', a property list, or nil."
  (unless (or (memq style '(nil flat modern)) (and (consp style) (keywordp (car style))))
    (error "Theme style %S is not `flat', `modern' or a property list" style))
  style)

(defmacro def-romacs-theme (name doc &rest args)
  "Define theme NAME, documented by DOC, from a short named palette.
ARGS are [:mode dark|light] [:family F] [:style S] PALETTE [FACES]
\[VARIABLES].

PALETTE rows are (SLOT VALUE): `bg', `fg' and the six hues at least, and
any slot of `romacs-theme-slots' or role of Modus's table.  VALUE is a
colour, a slot's name, or a form over the slots before it, such as
\(romacs-theme-blend bg red 0.2).  The rest is derived.

FACES rows are (FACE :ATTRIBUTE VALUE ...), or (FACE &dark (...) &light
\(...)) for one list shared by a theme's variants.  Their attributes
merge over what the palette gives FACE.  A colour attribute's VALUE may
name a slot or be a `romacs-theme-' form.  A font attribute
\(`romacs-theme-typography-attributes', or inheriting a pitch face) is
ignored: text size and family are the user's.  VARIABLES rows are (VARIABLE
FORM), the slots bound.

The result is an ordinary theme, a plain `deftheme': `load-theme',
`enable-theme' and `disable-theme' treat it as any other."
  (declare (indent 1) (doc-string 2))
  (let ((keys nil))
    (while (keywordp (car args))
      (setq keys (append keys (list (car args) (list 'quote (romacs-theme--second args))))
            args (cdr (cdr args))))
    `(romacs-theme-define ',name ,doc :mode ,(plist-get keys :mode)
                          :family ,(or (plist-get keys :family) (list 'quote name))
                          :style (romacs-theme--check-style ,(plist-get keys :style))
                          :palette (romacs-theme--eval-palette ',(nth 0 args))
                          :faces ',(nth 1 args)
                          :variables ',(nth 2 args))))

(defun romacs-theme-palette (&optional theme)
  "THEME's resolved palette (default the first enabled theme that has one)."
  (let ((theme (or theme (let ((found nil))
                           (dolist (each (and (boundp 'custom-enabled-themes) custom-enabled-themes) found)
                             (when (and (null found) (get each 'romacs-palette-resolved)) (setq found each)))))))
    (and theme (get theme 'romacs-palette-resolved))))

;; A user option where Custom is loaded (`defcustom''s expansion); the
;; launch without GNU's Lisp has no Custom and no `system' theme.
(if (fboundp 'custom-declare-variable)
    (custom-declare-variable
     'romacs-theme-system-file nil
     "A palette file behind the theme `system', or nil.
The file holds KEY = \"#rrggbb\" lines in the Omarchy colors.toml
vocabulary (see etc/themes/README.md), for example
~/.local/state/omarchy/current/theme/colors.toml."
     :type '(choice (const nil) file) :group 'faces)
  (defvar romacs-theme-system-file nil))

;;;; The stock theme

(defvar romacs-theme-fallback 'default
  "The theme a session starts in, which the first colour scheme enabled
over it replaces; nil for GNU's stacking.")

(defvar romacs-theme--stock nil
  "Non-nil while `romacs-theme-fallback' is enabled as the session's
stock theme rather than by choice.")

(defun romacs-theme--colour-scheme-p (theme)
  "Whether THEME is a colour scheme: one that says so (`:kind'
`color-scheme', as GNU's and Modus's themes do), or one that says nothing
and sets the `default' face, as most third-party themes do.  A theme
packages use for their own settings, such as `use-package''s for
`:custom-face', is neither."
  (let ((kind (plist-get (get theme 'theme-properties) :kind)))
    (or (eq kind 'color-scheme)
        (and (null kind)
             (let ((found nil))
               (dolist (setting (get theme 'theme-settings) found)
                 (when (and (eq (car setting) 'theme-face) (eq (nth 1 setting) 'default))
                   (setq found t))))))))

(defun romacs-theme--replace-stock (theme)
  "Run from `enable-theme-functions': THEME, a colour scheme enabled over
the stock theme, replaces it, once.  Romacs's own colour schemes (those
`romacs-theme-define' made) are one look each: enabling one disables the
others, so `rum' and `default' toggle.  Other themes keep stacking as
GNU's do."
  (cond ((eq theme 'user))
        ((get theme 'romacs-palette)
         (setq romacs-theme--stock nil)
         (dolist (other (copy-sequence custom-enabled-themes))
           (when (and (not (eq other theme)) (get other 'romacs-palette))
             (disable-theme other))))
        ((and romacs-theme--stock romacs-theme-fallback
              (memq romacs-theme-fallback custom-enabled-themes)
              (romacs-theme--colour-scheme-p theme))
         (setq romacs-theme--stock nil)
         (disable-theme romacs-theme-fallback))))

(defun romacs-theme-start ()
  "Enable `romacs-theme-fallback', a bundled theme, as the session's stock
theme.  Its file is loaded from `data-directory' itself rather than by
`load-theme', whose search reads the user's theme directory: this runs
in the chain a world holds, which must not keep a per-process value."
  (when romacs-theme-fallback
    (load (expand-file-name (format "themes/%s-theme.el" romacs-theme-fallback) data-directory) nil t t)
    ;; A theme sets colours.  On the frame without a window system this
    ;; chain runs on, faces.el's reset before a theme spec clears the
    ;; default face's font, which a window-system frame keeps through it
    ;; (faces.el `face-spec-reset-face'): it is put back as it was.
    (let ((font (romacs-theme--font)) (frame (selected-frame)))
      (enable-theme romacs-theme-fallback)
      (while font
        (unless (equal (face-attribute 'default (car font) frame) (romacs-theme--second font))
          (set-face-attribute 'default frame (car font) (romacs-theme--second font)))
        (setq font (cdr (cdr font)))))
    (setq romacs-theme--stock t)))

(when (boundp 'enable-theme-functions)
  (add-hook 'enable-theme-functions #'romacs-theme--replace-stock))

(provide 'romacs-theme)
;;; romacs-theme.el ends here
