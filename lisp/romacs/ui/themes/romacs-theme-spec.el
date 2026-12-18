;;; romacs-theme-spec.el --- Palette rules and face specifications  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; A palette names base colours and may pin any derived slot.
;; `romacs-theme-rules' gives the defaults, shared with the extra
;; roles in romacs-theme-roles.el.  `romacs-theme--delta' combines
;; contrast adjustments with the author's overrides, in that order.
;; Both the bare workspace and Custom use these rules.  Only Custom
;; asks for the settings from romacs-theme-modus.el.

;;; Code:

;;;; Palette expressions

(defun romacs-color--lch (hex)
  "HEX as (L CHROMA HUE), Oklab's polar form."
  (let ((lab (romacs-color-oklab hex)))
    (list (nth 0 lab) (sqrt (+ (* (nth 1 lab) (nth 1 lab)) (* (nth 2 lab) (nth 2 lab))))
          (atan (nth 2 lab) (nth 1 lab)))))

(defun romacs-theme-lighten (color amount)
  "COLOR with its Oklab lightness raised by AMOUNT (0 to 1)."
  (romacs-color-lift color amount))

(defun romacs-theme-darken (color amount)
  "COLOR with its Oklab lightness lowered by AMOUNT (0 to 1)."
  (romacs-color-lift color (- amount)))

(defun romacs-theme-blend (a b amount)
  "The colour AMOUNT (0 to 1) of the way from A to B, in Oklab."
  (romacs-color-mix a b amount))

(defvar romacs-theme--reading nil
  "The slots a theme being defined has so far, as (SLOT . VALUE).")

(defun romacs-theme--eval-palette (rows)
  "ROWS, `def-romacs-theme''s PALETTE, as a palette: a row's form is
evaluated with the slots before it bound."
  (let ((env nil) (palette nil))
    (dolist (row rows (reverse palette))
      (let* ((given (nth 1 row))
             (value (if (consp given)
                        (let ((romacs-theme--reading env)) (eval given env))
                      given)))
        (setq palette (cons (list (car row) value) palette)
              env (cons (cons (car row) (if (symbolp value) (cdr (assq value env)) value)) env))))))

(defun romacs-theme--infer-mode (palette)
  "`light' if PALETTE's `bg' is, else `dark'."
  (if (> (nth 0 (romacs-color-oklab (nth 1 (assq 'bg palette)))) 0.6) 'light 'dark))

;;;; Palette files

(defconst romacs-theme-file-keys
  '((accent . accent) (selection . selection) (muted . muted) (background . bg)
    (dark_background . bg-dark) (darker_background . bg-darker) (lighter_background . bg-alt)
    (foreground . fg) (dark_foreground . fg-dim) (light_foreground . fg-light)
    (bright_foreground . fg-bright) (red . red) (yellow . yellow) (orange . orange)
    (green . green) (cyan . cyan) (blue . blue) (magenta . magenta) (brown . brown)
    (bright_red . bright-red) (bright_yellow . bright-yellow) (bright_green . bright-green)
    (bright_cyan . bright-cyan) (bright_blue . bright-blue) (bright_magenta . bright-magenta))
  "A palette file's keys, Omarchy colors.toml's, and the slots they name.")

(defun romacs-theme-read-palette (file)
  "The palette of FILE, KEY = \"#rrggbb\" lines in Omarchy colors.toml's
vocabulary (`romacs-theme-file-keys') and a `mode' of dark or light,
read from the background when left out.  Other keys are ignored; a known
key that is not #rrggbb, or another mode, signals."
  (let ((palette nil) (mode nil))
    (with-temp-buffer
      (insert-file-contents file)
      (goto-char (point-min))
      (while (re-search-forward "^[ \t]*\\([a-z_]+\\)[ \t]*=[ \t]*\"\\([^\"]*\\)\"[ \t]*$" nil t)
        (let ((key (intern (match-string 1))) (value (match-string 2)))
          (cond ((eq key 'mode)
                 (unless (member value '("dark" "light")) (error "%s: mode %S is not dark or light" file value))
                 (setq mode (intern value)))
                ((assq key romacs-theme-file-keys)
                 (unless (string-match-p "\\`#[0-9a-fA-F]\\{6\\}\\'" value)
                   (error "%s: %s %S is not #rrggbb" file key value))
                 (push (list (cdr (assq key romacs-theme-file-keys)) (downcase value)) palette))))))
    (cons (list 'mode (or mode (romacs-theme--infer-mode palette))) (nreverse palette))))

;;;; Base slots and derived colours

(defconst romacs-theme-base-slots
  '(mode bg bg-dark bg-darker bg-alt fg fg-dim fg-light fg-bright accent selection muted
    red yellow orange green cyan blue magenta brown
    bright-red bright-yellow bright-green bright-cyan bright-blue bright-magenta)
  "The base slots of a palette, Omarchy colors.toml's keys: `mode' (`dark'
or `light') and colours.  Only `bg', `fg' and the six hues `red' `green'
`yellow' `blue' `magenta' `cyan' are required; `romacs-theme-rules'
derives the others.")

(defun romacs-theme--accent-alt (get)
  "The secondary accent: `blue', or `magenta' when `accent' is a blue
(their Oklab hues within 40 degrees).  GET reads a slot."
  (let ((da (- (nth 2 (romacs-color--lch (funcall get 'accent)))
               (nth 2 (romacs-color--lch (funcall get 'blue))))))
    (if (< (abs (atan (sin da) (cos da))) (* 40 (/ 3.141592653589793 180))) (funcall get 'magenta) (funcall get 'blue))))

(defun romacs-theme--shared-aa-p (a b)
  "Whether one colour reads at WCAG AA's 4.5:1 on both A and B: black
or white does, if any colour does."
  (or (>= (min (romacs-color-contrast "#000000" a) (romacs-color-contrast "#000000" b)) 4.5)
      (>= (min (romacs-color-contrast "#ffffff" a) (romacs-color-contrast "#ffffff" b)) 4.5)))

(defun romacs-theme--glass-selection (get)
  "A selected row on glass: the glass tinted toward the accent, by at
most 22%, as far as one colour still reads on both the glass and the
row, so a match keeps its colour on either; the glass itself where no
tint leaves one.  GET reads a slot."
  (let* ((glass (funcall get 'glass)) (accent (funcall get 'accent))
         (amounts '(0.22 0.18 0.14 0.1 0.06 0.03)) (found nil))
    (while (and amounts (not found))
      (let ((tint (romacs-color-mix glass accent (car amounts))))
        (when (romacs-theme--shared-aa-p glass tint)
          (setq found tint)))
      (setq amounts (cdr amounts)))
    (or found glass)))

(defconst romacs-theme-rules
  '(;; The base slots a short palette leaves out.
    (bg-dark lift-away bg -0.025)
    (bg-darker lift-away bg -0.045)
    (bg-alt lift-away bg 0.05)
    (fg-dim mix fg bg 0.45)
    (fg-light mix fg bg 0.12)
    (fg-bright lift-away fg 0.06)
    (accent . blue)
    (selection mix bg accent 0.3)
    (muted mix bg fg 0.35)
    (bright-red lift-away red 0.06)
    (bright-yellow lift-away yellow 0.06)
    (bright-green lift-away green 0.06)
    (bright-cyan lift-away cyan 0.06)
    (bright-blue lift-away blue 0.06)
    (bright-magenta lift-away magenta 0.06)
    (cursor . fg-bright)
    (accent-alt call romacs-theme--accent-alt)
    (orange mix yellow red 0.5)
    (brown mix fg-dim red 0.5)
    ;; Chrome.
    (border mix bg fg 0.15)
    ;; Glass: the background lifted the same Oklab lightness on every
    ;; theme, so a layer stands off a mid-grey one (zenburn) as well.
    (glass lift-away bg 0.055)
    ;; A selected row on glass, tinted toward the accent from the glass
    ;; itself: a theme's own `selection' is for the editor's background
    ;; and may be darker than the glass.
    (glass-selection call romacs-theme--glass-selection)
    (hover lift-away bg-alt 0.06)
    (glow . accent)
    (glow-soft chroma accent 0.6)
    ;; Text that must stay readable.
    (fg-muted floor muted bg 3.0)
    (fg-dim* floor fg-dim bg 4.5)
    (prompt . accent)
    ;; A key in help, popups and the completion layer: a cool blue, as
    ;; Modus keys are, floored on each of their backgrounds
    ;; (`help-key-binding').
    (keybind . blue)
    ;; Bands, highlights, search, diff.
    (bg-mode-line . bg-alt)
    (bg-mode-line-inactive . bg-dark)
    (fg-mode-line-inactive . fg-muted)
    (bg-region . selection)
    (bg-highlight mix bg selection 0.5)
    (bg-search mix bg yellow 0.35)
    (bg-search-current mix bg accent 0.5)
    (bg-match mix bg accent 0.3)
    (bg-paren mix bg magenta 0.5)
    (bg-block . bg-dark)
    (bg-block-delimiter . bg-alt)
    (diff-add mix bg green 0.2)
    (diff-remove mix bg red 0.2)
    (diff-change mix bg yellow 0.2)
    (diff-add-refine mix bg green 0.35)
    (diff-remove-refine mix bg red 0.35)
    (diff-change-refine mix bg yellow 0.35)
    ;; Meanings.
    (error . red)
    (warning . yellow)
    (success . green)
    (info . blue)
    (link . accent-alt)
    ;; Font-lock roles.
    (keyword . magenta)
    (function . bright-magenta)
    (variable . cyan)
    (type . bright-cyan)
    (constant . bright-blue)
    (string . green)
    (comment . fg-muted)
    (builtin . bright-magenta)
    (doc . fg-light)
    (preprocessor . orange)
    (negation . red)
    (fl-warning . yellow)
    (regexp . accent)
    ;; The terminal's sixteen, Omarchy's own mapping.
    (ansi-0 . bg) (ansi-1 . red) (ansi-2 . green) (ansi-3 . yellow)
    (ansi-4 . blue) (ansi-5 . magenta) (ansi-6 . cyan) (ansi-7 . fg)
    (ansi-8 . muted) (ansi-9 . bright-red) (ansi-10 . bright-green) (ansi-11 . bright-yellow)
    (ansi-12 . bright-blue) (ansi-13 . bright-magenta) (ansi-14 . bright-cyan) (ansi-15 . fg-bright))
  "How each slot a palette leaves out is derived: (SLOT . OTHER) takes
OTHER's colour; (SLOT OP ARGS...) applies OP to ARGS, slot names or
numbers: `mix' A B AMOUNT (`romacs-color-mix'), `floor' FG BG MINIMUM
\(`romacs-color-floor'), `chroma' C FACTOR, `rotate' C TARGET STEP
\(`romacs-color-rotate'), `lift-away' C DELTA (lighter on a dark palette,
darker on a light one), and `call' FUNCTION, called with a slot reader.")

(defconst romacs-theme-slots
  (let ((slots (reverse romacs-theme-base-slots)))
    (dolist (rule romacs-theme-rules (reverse slots))
      (unless (memq (car rule) slots) (setq slots (cons (car rule) slots)))))
  "Every slot a resolved palette holds.")

(defconst romacs-theme--rule-index
  (let ((table (make-hash-table :test 'eq)))
    (dolist (rule romacs-theme-rules table)
      (unless (gethash (car rule) table) (puthash (car rule) (cdr rule) table))))
  "Hash table of `romacs-theme-rules' for O(1) slot lookup.")

(defun romacs-theme--binding-index (bindings)
  "Index resolved BINDINGS, an alist of (NAME . VALUE) pairs, by name."
  (let ((index (make-hash-table :test 'eq :size (length bindings))))
    (dolist (entry bindings index)
      (puthash (car entry) (cdr entry) index))))

;;;; Modus settings

(defun romacs-theme--modus-palette (modus)
  "The palette MODUS describes, Modus's every entry (overrides first, as
Modus merges them): MODUS is a plist of :base, :preference, :core (a
`romacs-theme-modus-' core palette's symbol), :overrides and :user."
  (append (plist-get modus :overrides) romacs-theme-common-palette-overrides
          (plist-get modus :user)
          (romacs-theme-modus-generate-palette (plist-get modus :base) (plist-get modus :preference)
                                               (symbol-value (plist-get modus :core)))))

(defconst romacs-theme--modus-constants
  '((fg-table-dim "gray50") (term-dim "#595959") (term-light "#a6a6a6"))
  "The literal colours of Modus's table, under the names
romacs-theme-modus.el gives them, as Modus has them: a theme with its own
roles sets these names, one on Modus's palette gets Modus's values.")

(defun romacs-theme--modus-bindings (palette)
  "PALETTE's names, each with its colour, as (NAME . VALUE): the first row
of a name wins, a name in its place is followed, and a value that is
neither gives `unspecified', as `romacs-theme-modus-retrieve-palette-value'
does."
  (let ((index (make-hash-table :test 'eq)) (names nil))
    (dolist (row palette)
      (when (eq (gethash (car row) index 'absent) 'absent)
        (puthash (car row) (nth 1 row) index)
        (setq names (cons (car row) names))))
    (mapcar (lambda (name)
              (let ((value (gethash name index)) (steps 0))
                (while (and value (symbolp value) (not (eq value 'unspecified)))
                  (when (> (setq steps (1+ steps)) 64) (error "Palette name `%s' refers to itself" name))
                  (setq value (gethash value index)))
                (cons name (if (stringp value) value 'unspecified))))
            (reverse names))))

(defvar romacs-theme--table nil
  "Modus's table as a function of a vector of its names' values and a mode,
built once: a world holds it, so a session's first theme does not pay for
it.  (`romacs-theme--table-names' lists the names.)")

(defvar romacs-theme--table-names nil
  "The names `romacs-theme--table''s vector holds, in order.")

(defun romacs-theme--table ()
  "`romacs-theme--table', built on first use."
  (or romacs-theme--table
      (let ((names (mapcar #'car (append romacs-theme-modus-vivendi-palette romacs-theme--modus-constants)))
            (slot -1))
        (setq romacs-theme--table-names names
              romacs-theme--table
              (eval `(lambda (values mode)
                       (let* ((c t)
                              ,@(mapcar (lambda (name) (list name `(aref values ,(setq slot (1+ slot))))) names))
                         (cons (list ,@romacs-theme-modus-faces)
                               (list ,@romacs-theme-modus-custom-variables
                                     (list 'frame-background-mode (list 'quote mode))))))
                    t)))))

(defun romacs-theme--table-settings (bindings mode &optional index)
  "The faces and variables Modus's table gives BINDINGS, (NAME . VALUE),
for a theme of MODE, as (FACES . VARIABLES): `modus-themes-theme''s
evaluation.  VARIABLES are (VARIABLE VALUE), evaluated.  Optional INDEX
is an `eq' hash table of BINDINGS."
  (let* ((table (romacs-theme--table))
         (index (or index (romacs-theme--binding-index bindings)))
         (vec (make-vector (length romacs-theme--table-names) 'unspecified))
         (i 0))
    (dolist (name romacs-theme--table-names)
      (aset vec i (gethash name index 'unspecified))
      (setq i (1+ i)))
    (let ((settings (funcall table vec mode)) vars)
      (dolist (row (cdr settings))
        (push (list (car row) (eval (nth 1 row) t)) vars))
      (cons (car settings) (nreverse vars)))))

(defun romacs-theme--modus-settings (modus mode)
  "The faces and variables Modus's table gives the palette MODUS
describes, for a theme of MODE, as (FACES . VARIABLES)."
  (romacs-theme--table-settings
   (romacs-theme--modus-bindings (append (romacs-theme--modus-palette modus) romacs-theme--modus-constants))
   mode))

;;;; Face overrides

(defconst romacs-theme--colour-attributes
  '(:foreground :background :distant-foreground :underline :overline :strike-through :box)
  "The face attributes whose values may name a palette slot.")

(defun romacs-theme--face-value (value env)
  "VALUE of a colour attribute under ENV, (NAME . VALUE): a slot's name
reads the colour, a `romacs-theme-' form evaluates, a list maps."
  (cond ((and (symbolp value) (stringp (cdr (assq value env)))) (cdr (assq value env)))
        ((and (consp value) (symbolp (car value)) (string-prefix-p "romacs-theme-" (symbol-name (car value))))
         (eval value env))
        ((consp value) (mapcar (lambda (each) (romacs-theme--face-value each env)) value))
        (t value)))

(defconst romacs-theme-typography-attributes '(:family :foundry :height :width :font :fontset)
  "The face attributes a theme's own rows may not set: text size and
family are the user's, and every theme shows the typography Modus's table
gives (`romacs-theme-headings' and its other options).")

(defconst romacs-theme--pitch-faces '(fixed-pitch fixed-pitch-serif variable-pitch)
  "The faces whose inheritance changes a face's family.")

(defun romacs-theme--without-pitch (inherit)
  "INHERIT, an `:inherit' value, without `romacs-theme--pitch-faces'."
  (if (listp inherit)
      (let ((kept nil))
        (dolist (face inherit) (unless (memq face romacs-theme--pitch-faces) (push face kept)))
        (if (cdr kept) (nreverse kept) (car kept)))
    (and (not (memq inherit romacs-theme--pitch-faces)) inherit)))

(defun romacs-theme--override (row mode env)
  "ROW of `def-romacs-theme''s FACES as (FACE . ATTRIBUTES) for a theme of
MODE, or nil where it has no branch for MODE.  A font attribute
\(`romacs-theme-typography-attributes', or inheriting a pitch face) is
dropped: a theme sets colours and styles."
  (let ((attributes (if (memq (nth 1 row) '(&dark &light))
                        (plist-get (cdr row) (if (eq mode 'light) '&light '&dark))
                      (cdr row)))
        (out nil))
    (while attributes
      (let* ((key (car attributes))
             (given (nth 1 attributes))
             (value (cond ((memq key romacs-theme--colour-attributes)
                           (romacs-theme--face-value given env))
                          ((eq key :inherit) (romacs-theme--without-pitch given))
                          (t given))))
        (unless (or (memq key romacs-theme-typography-attributes)
                    (and (eq key :inherit) given (null value)))
          (push key out)
          (push value out))
        (setq attributes (cdr (cdr attributes)))))
    (and out (cons (car row) (nreverse out)))))

(defun romacs-theme--delta (floors faces mode env)
  "The attributes FLOORS' moves and FACES, `def-romacs-theme''s rows, set for
a theme of MODE, as (FACE . ATTRIBUTES), the rows last so they win."
  (let ((out nil))
    (dolist (move floors) (push (list (car move) :foreground (nth 2 move)) out))
    (dolist (row faces (nreverse out))
      (let ((ov (romacs-theme--override row mode env)))
        (when ov (push ov out))))))

;;;; Merging face specifications

(defun romacs-theme--clause-attributes (clause)
  "The attributes of face spec CLAUSE, a property list."
  (if (consp (car (cdr clause))) (car (cdr clause)) (cdr clause)))

(defun romacs-theme--plist-set (plist key val)
  "Copy of PLIST with KEY set to VAL, sharing its tail after KEY."
  (let (prefix)
    (while (and plist (not (eq (car plist) key)))
      (push (car plist) prefix)
      (push (car (cdr plist)) prefix)
      (setq plist (cdr (cdr plist))))
    (nconc (nreverse prefix) (cons key (cons val (cdr (cdr plist)))))))

(defun romacs-theme--merge-plist (own attributes)
  "Copy of plist OWN with ATTRIBUTES merged over it."
  (if (and attributes (null (cdr (cdr attributes))))
      (romacs-theme--plist-set own (car attributes) (car (cdr attributes)))
    (let ((merged (copy-sequence own)) (rest attributes))
      (while rest
        (setq merged (plist-put merged (car rest) (car (cdr rest)))
              rest (cdr (cdr rest))))
      merged)))

(defun romacs-theme--with-attributes (spec attributes)
  "Face SPEC with ATTRIBUTES, a property list, set in every clause a
display can select: a `default' clause only underlies those.  A spec with
no such clause for all displays gains one."
  (if (and (null (cdr spec)) (eq (car (car spec)) t))
      (list (cons t (romacs-theme--merge-plist (romacs-theme--clause-attributes (car spec)) attributes)))
    (let ((out nil) (has-t nil))
      (dolist (clause spec)
        (let ((disp (car clause)))
          (if (eq disp 'default)
              (push clause out)
            (when (eq disp t) (setq has-t t))
            (push (cons disp (romacs-theme--merge-plist (romacs-theme--clause-attributes clause) attributes)) out))))
      (unless has-t (push (cons t (romacs-theme--merge-plist nil attributes)) out))
      (nreverse out))))

(defun romacs-theme--merge-rows (rows over)
  "ROWS, (FACE SPEC), with OVER's rows in their place, each face once."
  (let ((replaced (make-hash-table :test 'eq :size (length over))) (out nil))
    (dolist (row over) (puthash (car row) t replaced))
    (dolist (row rows) (unless (gethash (car row) replaced) (push row out)))
    (nconc (nreverse out) (copy-sequence over))))

(defun romacs-theme--apply-delta (rows delta)
  "ROWS with DELTA's attributes, (FACE . ATTRIBUTES), merged over them, a
face with no row gaining one."
  (if (null delta)
      rows
    (let ((index (make-hash-table :test 'eq :size (length delta)))
          (seen (make-hash-table :test 'eq :size (length delta))) (faces nil) (out nil) (extra nil))
      (dolist (entry delta)
        (let* ((face (car entry)) (known (gethash face index)))
          (if known (puthash face (append known (cdr entry)) index)
            (puthash face (cdr entry) index)
            (push face faces))))
      (dolist (row rows)
        (let* ((face (car row)) (attributes (gethash face index)))
          (if attributes
              (progn (puthash face t seen)
                     (push (list face (romacs-theme--with-attributes (car (cdr row)) attributes)) out))
            (push row out))))
      (dolist (face (nreverse faces))
        (unless (gethash face seen) (push (list face (list (cons t (gethash face index)))) extra)))
      (if extra (nconc (nreverse out) (nreverse extra)) (nreverse out)))))

(provide 'romacs-theme-spec)
;;; romacs-theme-spec.el ends here
