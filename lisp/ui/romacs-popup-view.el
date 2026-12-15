;;; romacs-popup-view.el --- Popup appearance, placement and key bindings  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; romacs-popup.el owns the windows, frames, timers and hooks.
;; This library supplies their faces, geometry and effective keymaps.

;;; Code:

(require 'seq)
(require 'subr-x)
(require 'romacs-layer)
(require 'romacs-theme)

(defgroup romacs-popup nil
  "Romacs's floating menus."
  :group 'romacs-layer)

(defface romacs-popup '((t :inherit romacs-layer-glass))
  "A menu's text and background.")

(defface romacs-popup-key '((t :inherit romacs-layer-glow :weight bold))
  "A key in a menu, bold: the theme's accent, made legible on the menu's glass
\(`romacs-popup--key-spec').")

(defface romacs-popup-title '((t :inherit bold))
  "A menu's title.")

(defface romacs-popup-group-title '((t :inherit bold))
  "A group's title in a menu: the text's own colour, bold, above its
keys' labels in plain weight; dim is for what cannot be used.")

(defface romacs-popup-description '((t))
  "What a key in a menu does.")

(defface romacs-popup-dim '((t :inherit shadow))
  "A menu's secondary text.")

(defface romacs-popup-also '((t :inherit romacs-popup-dim))
  "The other keys a command in a key-hint card has, after its label: the
theme's dim text, made legible on the menu's glass (`romacs-popup-legible').")

(defface romacs-popup-drawer-header '((t :inherit romacs-popup :box nil))
  "A drawer's fixed top header band, seamless with its glass surface.")

(defface romacs-popup-drawer-footer '((t :inherit romacs-popup :box nil))
  "A drawer's pinned bottom footer band, separated by a hairline overline.")

(defconst romacs-popup-key-contrast 4.5
  "The contrast a menu's text keeps on its glass, WCAG AA for text.")

(defun romacs-popup-legible (color &optional contrast)
  "COLOR moved in lightness until it reads on the menus' glass (the
`romacs-popup' face's background) at CONTRAST, by default
`romacs-popup-key-contrast', as #RRGGBB; COLOR itself when either colour
is unknown.  For a caller's own colours on a menu: the glass, not the
editor's background, is what they are drawn over."
  (or (romacs-popup--floor color contrast) color))

(defun romacs-popup--floor (color &optional contrast)
  "COLOR legible on the menus' glass (`romacs-popup-legible'), or nil when
it or the glass is no colour the frame knows."
  (romacs-color-legible color (or (face-background 'romacs-popup nil t) (face-background 'default nil t))
                        (or contrast romacs-popup-key-contrast)))

(defun romacs-popup--key-spec (&rest _)
  "Derive legible keys and aliases once the chrome sets the glass.
A grey accent falls back to the link colour, then the default text."
  (let* ((accent (or (romacs-chrome--chromatic (face-foreground 'romacs-layer-glow nil t))
                     (romacs-chrome--chromatic (face-foreground 'link nil t))
                     (face-foreground 'default nil t)))
         (key (romacs-popup--floor accent))
         (also (romacs-popup--floor (face-foreground 'romacs-popup-dim nil t))))
    (romacs-faces-derive 'romacs-popup-key (list :inherit 'romacs-layer-glow :weight 'bold :foreground key))
    (romacs-faces-derive 'romacs-popup-also (list :inherit 'romacs-popup-dim :foreground also))
    ;; `romacs-faces-derive' drops `:box nil', which the footer needs.
    (let* ((rule (or (face-foreground 'romacs-popup-dim nil t) (face-foreground 'shadow nil t)))
           (spec `((t :inherit romacs-popup :box nil ,@(and rule (list :overline rule))))))
      (unless (equal spec (get 'romacs-popup-drawer-footer 'face-defface-spec))
        (face-spec-set 'romacs-popup-drawer-footer spec 'face-defface-spec)))))

(defconst romacs-popup--drawer-band-remaps
  '((header-line romacs-popup-drawer-header)
    (header-line-active romacs-popup-drawer-header)
    (header-line-inactive romacs-popup-drawer-header)
    (mode-line romacs-popup-drawer-footer)
    (mode-line-active romacs-popup-drawer-footer)
    (mode-line-inactive romacs-popup-drawer-footer))
  "Face remappings so a drawer's header and footer bands match its glass.")

(defun romacs-popup--style-drawer-bands (buffer)
  "Remap BUFFER's header-line and mode-line faces to match drawer glass."
  (when (and (display-graphic-p)
             (not (plist-get (cdar (get 'romacs-popup-drawer-footer 'face-defface-spec)) :overline)))
    (romacs-popup--key-spec))
  (with-current-buffer buffer
    (unless (assq 'header-line face-remapping-alist)
      (setq-local face-remapping-alist
                  (append romacs-popup--drawer-band-remaps face-remapping-alist)))))

(defun romacs-popup--unstyle-drawer-bands (buffer)
  "Remove drawer glass band remappings added to BUFFER."
  (when (buffer-live-p buffer)
    (with-current-buffer buffer
      (setq-local face-remapping-alist
                  (seq-remove (lambda (entry) (member entry romacs-popup--drawer-band-remaps))
                              face-remapping-alist)))))

;;;; Placement

(defun romacs-popup--position (kind anchor)
  "Translate KIND and ANCHOR into a layer position."
  (pcase kind
    ('panel 'float)
    ('viewer 'center)
    ('cursor (list 'at (car anchor) (cdr anchor)))
    ('hints (list 'window-bottom (or anchor (selected-window))))
    ('drawer (list 'drawer (or anchor 'left)))
    ((or 'card 'palette)
     (if (or anchor (eq kind 'card)) (list 'pixel (car anchor) (cdr anchor)) 'center))
    (_ (error "Unknown menu kind %S" kind))))

(defun romacs-popup--line-limit (kind lines)
  "Return KIND's default line limit given LINES, or nil for the layer's.
Cards and viewers fit their content.  A panel without a size leaves
four frame lines free, while a drawer can take the whole frame."
  (cond ((memq kind '(card viewer)) lines)
        ((and lines (eq kind 'panel)) lines)
        ((memq kind '(panel drawer))
         (max romacs-layer-max-lines
              (- (frame-text-lines (romacs-chrome-root-frame)) (if (eq kind 'panel) 4 0))))))

(defun romacs-popup--hints-place ()
  "Where hints show now: the selected window (of the root frame, not the
minibuffer) and its edges."
  (let ((window (romacs-layer--toast-window)))
    (list window (window-edges window t nil t))))

(defun romacs-popup--rect-meets (a b)
  "Whether rectangles A and B, (LEFT TOP RIGHT BOTTOM), overlap."
  (and a b (< (nth 0 a) (nth 2 b)) (< (nth 0 b) (nth 2 a)) (< (nth 1 a) (nth 3 b)) (< (nth 1 b) (nth 3 a))))

(defun romacs-popup--card-bounds (window)
  "Where WINDOW's card may go: its text area less 12 px each side, in the
root frame's pixels, (LEFT TOP RIGHT BOTTOM)."
  (pcase-let ((`(,left ,top ,right ,bottom) (window-edges window t nil t)))
    (list (+ left 12) (+ top 12) (- right 12) (- bottom 12))))

(defun romacs-popup--card-place (window bounds width height)
  "The outer top left of a WIDTH by HEIGHT card in BOUNDS: bottom right,
bottom left, top right or top left, the first over neither point's glyph
in WINDOW nor a shown minibuffer layer; bottom right when all are."
  (pcase-let* ((`(,left ,top ,right ,bottom) bounds)
               (body (window-edges window t nil t))
               (posn (posn-at-point (window-point window) window))
               (xy (and posn (posn-x-y posn)))
               (root (romacs-chrome-root-frame))
               (cw (frame-char-width root)) (ch (frame-char-height root))
               ;; Point's glyph where the window draws it: after an hscroll, or
               ;; at a truncated row's last column for a point past it (GNU's
               ;; posn too), a column the card's inset bounds never reach.
               (point (and xy (let ((x (+ (nth 0 body) (car xy))) (y (+ (nth 1 body) (cdr xy))))
                                (list x y (+ x cw) (+ y ch)))))
               (host (and (fboundp 'romacs--minibuffer-host) (romacs--minibuffer-host)))
               (panel (and host (frame-visible-p host)
                           (let ((p (frame-position host)))
                             (list (car p) (cdr p) (+ (car p) (frame-pixel-width host))
                                   (+ (cdr p) (frame-pixel-height host))))))
               (x (- right width)) (y (- bottom height))
               (candidates (list (cons x y) (cons left y) (cons x top) (cons left top))))
    (or (seq-find (pcase-lambda (`(,x . ,y))
                    (let ((rect (list x y (+ x width) (+ y height))))
                      (not (or (romacs-popup--rect-meets rect point) (romacs-popup--rect-meets rect panel)))))
                  candidates)
        (car candidates))))

;;;; Key hints

(defcustom romacs-popup-hints-delay 0.4
  "Idle seconds before an active transient map's keys show as hints."
  :type 'number)

(defcustom romacs-popup-hints-ignore '(universal-argument-map minibuffer-local-map)
  "Variables whose keymaps never show as hints."
  :type '(repeat symbol))

(defcustom romacs-popup-hints-strip '("windmove-" "text-scale-" "romacs-attach-edit-")
  "Prefixes dropped from a command's name in a hint."
  :type '(repeat string))

(defcustom romacs-popup-hints-keys-per-command 2
  "Most keys a hint shows for one command: its shortest."
  :type 'natnum)

(defcustom romacs-popup-hints-max-lines 2
  "Most lines a transient map's hints take, `romacs-layer-max-lines' at
most; the last one's overflow is elided."
  :type 'natnum)

;;;; Effective keymaps

(defun romacs-popup--hint-fragments (items)
  "ITEMS, character intervals (INDEX LO HI BINDING) in traversal order, as
the parts of each that no earlier one covers, (INDEX LO HI BINDING) in
ascending LO.  Each interval paints the units between the sorted bounds
that no earlier one painted, a union-find skipping painted units: N
intervals in O(N log N), whatever ranges and singletons mix."
  (let* ((sorted (sort (mapcan (lambda (item) (list (nth 1 item) (1+ (nth 2 item)))) items) #'<))
         (bounds (vconcat (delete-consecutive-dups sorted)))
         (m (length bounds))
         (position (make-hash-table :test 'eql :size m))
         ;; NEXT[K]: the first unpainted unit from K; unit K is
         ;; [BOUNDS[K], BOUNDS[K+1]), the last bound only an end.
         (next (make-vector m 0))
         (painted (make-vector m nil))
         (find (lambda (k)
                 (while (/= (aref next k) k)
                   (aset next k (aref next (aref next k)))
                   (setq k (aref next k)))
                 k))
         fragments)
    (dotimes (k m) (puthash (aref bounds k) k position) (aset next k k))
    (dolist (item items)
      (let ((k (funcall find (gethash (nth 1 item) position)))
            (end (gethash (1+ (nth 2 item)) position)))
        (while (< k end)
          (aset painted k item)
          (aset next k (1+ k))
          (setq k (funcall find (1+ k))))))
    (let ((k 0))
      (while (< k (1- m))
        (let ((item (aref painted k)) (start k))
          (while (and (< (1+ k) (1- m)) (eq (aref painted (1+ k)) item)) (setq k (1+ k)))
          (when item (push (list (car item) (aref bounds start) (1- (aref bounds (1+ k))) (nth 3 item)) fragments))
          (setq k (1+ k)))))
    (nreverse fragments)))

(defun romacs-popup--keymap-value (map)
  "MAP, a keymap or a symbol whose function is one (autoloaded first, as
`map-keymap' does), as the list; else nil or MAP itself when it is no
symbol."
  (if (and map (symbolp map))
      (and (keymapp map)
           (let ((value (indirect-function map)))
             (when (autoloadp value) (setq value (autoload-do-load value map)))
             (and (keymapp value) (indirect-function value))))
    map))

(defun romacs-popup--walk-keymap (map function)
  "Call FUNCTION with (EVENT BINDING LEVEL CHAR-TABLE) for MAP's bindings,
its parents' and embedded maps' too, in `map-keymap''s order.  LEVEL
counts the runs of one map's own bindings; CHAR-TABLE is non-nil when
that run's map is a full one, its characters in a char-table or vector."
  (let ((level 0))
    (named-let walk ((map (romacs-popup--keymap-value map)))
      (while (consp map)
        (if (keymapp (car map))
            (progn (walk (romacs-popup--keymap-value (car map)))
                   (setq map (cdr map)))
          ;; A run of bindings after an embedded map has no head of its
          ;; own: `map-keymap-internal' takes it with one.
          (let* ((run (if (eq (car map) 'keymap) map (cons 'keymap map)))
                 (full (let ((tail (cdr run)) found)
                         (while (and (consp tail) (not found) (not (eq (car tail) 'keymap)) (not (keymapp (car tail))))
                           (setq found (or (char-table-p (car tail)) (vectorp (car tail))) tail (cdr tail)))
                         found))
                 (this (setq level (1+ level))))
            (setq map (map-keymap-internal (lambda (event binding) (funcall function event binding this full)) run))))
        (setq map (romacs-popup--keymap-value map))))))

(defun romacs-popup--ignored-event-p (event)
  "Non-nil if the symbol EVENT does not name a keyboard binding."
  (or (memq event '(remap t menu-bar tool-bar)) (string-match-p "mouse" (symbol-name event))))

(defun romacs-popup--map-items (map)
  "Return MAP's effective bindings as (CHARACTERS . OTHERS), nil bindings included.
Characters are (INDEX LO HI BINDING ORDER), other keys (INDEX EVENT
BINDING ORDER).  INDEX follows lookup precedence.  ORDER follows
definition order, by character code in full maps and newest last in sparse maps."
  (let ((seen (make-hash-table :test 'eq)) (n 0) characters others)
    (romacs-popup--walk-keymap
     map
     (lambda (event binding level full)
       (setq n (1+ n))
       (cond
        ((or (integerp event) (consp event))
         (let ((lo (if (consp event) (car event) event))
               (hi (if (consp event) (cdr event) event)))
           (push (list n lo hi (list binding level full)) characters)))
        ((or (romacs-popup--ignored-event-p event) (gethash event seen)))
        (t (puthash event t seen)
           (push (list n event binding (list level 1 (- n))) others)))))
    (cons (mapcar (pcase-lambda (`(,index ,lo ,hi (,binding ,level ,full)))
                    (list index lo hi binding (if full (list level 0 lo) (list level 1 (- index)))))
                  (romacs-popup--hint-fragments (nreverse characters)))
          (nreverse others))))

;;;; Transient map hints

(defun romacs-popup--hint-label (binding)
  "What a hint says BINDING does, or nil to leave it out."
  (cond ((null binding) nil)
        ((keymapp binding) "+...")
        ((and (consp binding) (eq (car binding) 'menu-item)) (and (stringp (nth 1 binding)) (nth 1 binding)))
        ((symbolp binding)
         (let ((name (symbol-name binding)))
           (dolist (prefix romacs-popup-hints-strip name)
             (when (string-prefix-p prefix name) (setq name (substring name (length prefix)))))))
        ((functionp binding)
         (let ((doc (ignore-errors (documentation binding t))))
           (if (and doc (not (string-empty-p doc))) (car (split-string doc "\n")) "function")))))

(defun romacs-popup--hint-entries (map)
  "Return one (KEY . LABEL) per binding in MAP's definition order."
  (delq nil (mapcar (lambda (group)
                      (let ((label (romacs-popup--hint-label (cdr group))))
                        (and label (cons (car group) label))))
                    (romacs-popup--hint-groups (romacs-popup--hint-keys map)))))

(defun romacs-popup--range-name (lo hi)
  "Describe the range from LO to HI for a hint or prefix card."
  (format "%s..%s" (key-description (vector lo)) (key-description (vector hi))))

(defun romacs-popup--hint-keys (map)
  "Return (KEY BINDING) in MAP's definition order, expanding ESC at its place.
The stable sort keeps pieces of a sparse range in ascending order."
  (let ((items (romacs-popup--map-items map)) keys)
    (dolist (item (car items))
      (let* ((lo (nth 1 item)) (hi (nth 2 item))
             (key (if (= lo hi) (vector lo) (romacs-popup--range-name lo hi))))
        (push (list (nth 4 item) key (nth 3 item)) keys)))
    (dolist (item (cdr items))
      (push (list (nth 3 item) (vector (nth 1 item)) (nth 2 item)) keys))
    (mapcan (lambda (item)
              (let ((key (nth 1 item)) (binding (nth 2 item)))
                (if (and (equal key [?\e]) (keymapp binding))
                    (romacs-popup--hint-meta-keys map binding)
                  (list (list (if (vectorp key) (key-description key) key) binding)))))
            (sort (nreverse keys) :key #'car :in-place t))))

(defconst romacs-popup--hint-meta-range 256
  "A meta range is read key by key up to this many keys; a longer one,
rare in an ESC map, is left out.")

(defun romacs-popup--hint-meta-keys (map esc)
  "MAP's meta keys as (KEY BINDING), at ESC's place: every event any of
its ESC maps names (a range's keys one by one), in the order written,
bound to what `lookup-key' finds for it in MAP, the unbound left out; so
the card agrees with a key's lookup, however its maps compose.  When
they cannot be read (a prefix library that fails to load), ESC itself,
its binding ESC."
  (condition-case nil
      (let ((seen (make-hash-table :test 'eql)) (n 0) (events nil))
        (romacs-popup--walk-keymap
         (lookup-key map [?\e])
         (lambda (event _binding level full)
           (setq n (1+ n))
           (dolist (key (cond ((not (consp event)) (list event))
                              ((< (- (cdr event) (car event)) romacs-popup--hint-meta-range)
                               (number-sequence (car event) (cdr event)))))
             (unless (or (gethash key seen) (and (symbolp key) (romacs-popup--ignored-event-p key)))
               (puthash key t seen)
               (push (list (if (and full (integerp key)) (list level 0 key) (list level 1 (- n))) key) events)))))
        (delq nil (mapcar (lambda (item)
                            (let* ((key (cadr item)) (binding (lookup-key map (vector ?\e key))))
                              (and binding (not (numberp binding))
                                   (list (key-description (vector ?\e key)) binding))))
                          (sort (nreverse events) :key #'car :in-place t))))
    (error (list (list (key-description [?\e]) esc)))))

(defun romacs-popup--hint-groups (keys)
  "Group KEYS by binding in first-key order and join the shortest aliases."
  (let ((groups nil) (by-binding (make-hash-table :test 'eq)))
    (dolist (item keys)
      (let* ((binding (cadr item)) (group (and binding (gethash binding by-binding))))
        (if group (push (car item) (cdr group))
          (push (list binding (car item)) groups)
          (when binding (puthash binding (car groups) by-binding)))))
    (mapcar (lambda (group)
              (let ((aliases (sort (nreverse (cdr group)) :key #'string-width :in-place t)))
                (cons (string-join (seq-take aliases (max 1 romacs-popup-hints-keys-per-command)) "/")
                      (car group))))
            (nreverse groups))))

(defun romacs-popup--hint-lines (entries columns max width)
  "ENTRIES, strings, packed in order into lines of at most COLUMNS as
measured by WIDTH, three spaces apart: at most MAX lines, the last cut
with an ellipsis when entries are left over."
  (let ((lines nil) (line nil) (sep "   "))
    (dolist (entry entries)
      (let ((joined (if line (concat line sep entry) entry)))
        (if (or (null line) (<= (funcall width joined) columns))
            (setq line joined)
          (push line lines)
          (setq line entry))))
    (when line (push line lines))
    (setq lines (or (nreverse lines) '("")))
    (let* ((last (nthcdr (max 0 (1- max)) lines))
           (dots (if (<= (funcall width (truncate-string-ellipsis)) columns) (truncate-string-ellipsis) ""))
           (fit (lambda (s)
                  (if (<= (funcall width s) columns) s
                    ;; The longest start that fits as painted, the dots too.
                    (let ((cut (truncate-string-to-width s (max 0 (- columns (funcall width dots))))))
                      (while (and (> (length cut) 0) (> (funcall width (concat cut dots)) columns))
                        (setq cut (substring cut 0 -1)))
                      (concat cut dots))))))
      ;; Include the start of the next line so the last visible one elides.
      (when (cdr last)
        (setcar last (concat (car last) sep (cadr last)))
        (setcdr last nil))
      (mapcar fit lines))))

;;;; Prefix bindings

(defun romacs-popup--card-winners (prefix)
  "Return PREFIX's next keys as (KEY BINDING SOURCE ORDER) in precedence order.
A nil binding masks its parent within a map.  Across active maps the
first non-nil binding wins.  KEY is a vector, SOURCE `global' or `mode'."
  (let ((global (current-global-map)) (seen (make-hash-table :test 'eq)) (i 0) characters others)
    (dolist (map (current-active-maps t))
      (let ((prefix-map (lookup-key map prefix t)))
        (when (keymapp prefix-map)
          (let ((items (romacs-popup--map-items prefix-map))
                (source (if (eq map global) 'global 'mode)))
            (dolist (item (car items))
              (when (nth 3 item)
                (push (list (setq i (1+ i)) (nth 1 item) (nth 2 item) (cons (nth 3 item) source)) characters)))
            (dolist (item (cdr items))
              (let ((event (nth 1 item)) (binding (nth 2 item)))
                (when (and binding (not (gethash event seen)))
                  (puthash event t seen)
                  (push (list (vector event) binding source (setq i (1+ i))) others))))))))
    (sort (nconc (mapcar (pcase-lambda (`(,order ,lo ,hi (,binding . ,source)))
                           (list (if (= lo hi) (vector lo) (vector lo hi)) binding source order))
                         (romacs-popup--hint-fragments (nreverse characters)))
                 others)
          :key #'cadddr :in-place t)))

(defun romacs-popup--humanise (name)
  "NAME, a command's or a map's, without GNU's naming noise."
  (let ((name (replace-regexp-in-string "\\`ctl-x-" "" name)))
    ;; Stacked suffixes too: `vc-prefix-map' is `vc'.
    (replace-regexp-in-string "\\(?:-\\(?:prefix\\|command\\|map\\)\\)+\\'" "" name)))

(defvar romacs-popup--map-names nil
  "(TICK . INDEX): INDEX maps a keymap to a variable holding it, built from
the obarray when `load-history' was TICK long; built again only when a
load has added to it.")

(defun romacs-popup--map-names-refresh ()
  "Build `romacs-popup--map-names' again when a load has added to
`load-history': once per card, not per prefix."
  (let ((tick (length load-history)))
    (unless (eql (car romacs-popup--map-names) tick)
      (let ((index (make-hash-table :test 'eq :weakness 'key)))
        (mapatoms (lambda (symbol)
                    (when (and (boundp symbol) (not (keywordp symbol)))
                      (let ((value (symbol-value symbol)))
                        (when (and (consp value) (eq (car value) 'keymap) (not (gethash value index)))
                          (puthash value symbol index))))))
        (setq romacs-popup--map-names (cons tick index))))))

(defun romacs-popup--map-variable (map)
  "A variable whose value is MAP, from `romacs-popup--map-names'."
  (and romacs-popup--map-names (gethash map (cdr romacs-popup--map-names))))

(defun romacs-popup--event-rank (event)
  "EVENT's place among a card's keys, a list for `romacs-popup--rank<':
unmodified keys, then C-, M-, C-M- and other modifiers; within each,
letters (lower case before upper), digits, punctuation, then named keys
\(SPC, TAB, RET, ESC, DEL, <left>, <f1>...).  SPC, TAB, RET, ESC and
DEL are named keys whatever their modifiers (M-RET is M-, not C-M-); C-@
ranks just after C-SPC, the key that types it."
  (let* ((char (and (integerp event) (logand event #x3fffff)))
         (named-char (memq char '(?\t ?\r ?\e ?\d ?\s)))
         ;; A character's modifiers are its bits, Control too for C-a
         ;; (whose bit is its code); a symbol's are its name's.
         (mods (if char
                   (append (event-modifiers (logior (- event char) ?a))
                           (and (< char ?\s) (not named-char) '(control)))
                 (event-modifiers event)))
         ;; C-@ is NUL, the key C-SPC types: SPC, just after C-SPC.
         (nul (eql char 0))
         (base (cond (named-char (single-key-description char))
                     (nul "SPC")
                     (char (if (< char ?\s) (event-basic-type char) char))
                     (t (symbol-name (event-basic-type event)))))
         ;; One order whatever the event's representation.
         (mods (seq-filter (lambda (m) (memq m mods)) '(control meta super hyper alt shift))))
    (list (or (cdr (assoc mods '((nil . 0) ((control) . 1) ((meta) . 2) ((control meta) . 3)))) 4)
          (mapconcat #'symbol-name mods "-")
          (cond ((stringp base) 3)
                ((<= ?0 base ?9) 1)
                ((string-match-p "[[:alpha:]]" (string base)) 0)
                (t 2))
          (if (stringp base) base (downcase base))
          (if (or nul (and (integerp base) (/= base (downcase base)))) 1 0))))

(defun romacs-popup--rank< (a b)
  "Compare ranks A and B element by element, sorting <f2> before <f10>."
  (while (and a (equal (car a) (car b)))
    (setq a (cdr a) b (cdr b)))
  (and a (if (numberp (car a)) (< (car a) (car b)) (string-version-lessp (car a) (car b)))))

(defun romacs-popup--key-event (key)
  "The event KEY, a key sequence's description as which-key sorts it
\(`C-x a', a range `C-x a .. z'), ends with (a range's first): its
`romacs-popup-event' property, else read; nil when it names none."
  (or (and (> (length key) 0) (get-text-property 0 'romacs-popup-event key))
      (let ((keys (ignore-errors (key-parse (replace-regexp-in-string "\\(?: \\.\\. \\|\\.\\.\\)\\S-+\\'" "" key)))))
        (and (> (length keys) 0) (aref keys (1- (length keys)))))))

(defun romacs-popup-key-order (a b)
  "Whether which-key binding A, (KEY . DESCRIPTION), sorts before B: by
key, unmodified keys first, then C-, M-, C-M- and the rest; within each,
letters (lower case before upper), digits, punctuation, then named keys
\(`romacs-popup--event-rank').  A value for `which-key-sort-order', and
Romacs's: the option orders a key-hint card's rows."
  (let ((ea (romacs-popup--key-event (car a))) (eb (romacs-popup--key-event (car b))))
    (cond ((and ea eb) (romacs-popup--rank< (romacs-popup--event-rank ea) (romacs-popup--event-rank eb)))
          ((or ea eb) (and ea t))
          (t (string< (car a) (car b))))))

(defconst romacs-popup--merged-key-width 18
  "The widest a command's keys in one row grow, its first key and the
others after its label with their separators: four two-cell modified
keys.  A key past it starts the command's next row.")

(defun romacs-popup--card-merge (entries)
  "ENTRIES with the keys of one command in one row, at its first key's
place, the others its seventh element (ALSO), drawn after its label
\(`romacs-popup--card-text'), while the row's keys stay within
`romacs-popup--merged-key-width': one command is one binding (`eq') with
one label, prefix-ness and source, so two keys a replacement labels
apart, or two anonymous functions, stay apart.  Linear in ENTRIES."
  (let ((rows (make-hash-table :test 'eq)) out)
    (dolist (e entries (nreverse out))
      ;; By binding, then by what the row shows: the command's newest row.
      (let* ((labels (or (gethash (nth 5 e) rows) (puthash (nth 5 e) (make-hash-table :test 'equal) rows)))
             (id (list (nth 1 e) (nth 2 e) (nth 3 e)))
             (row (gethash id labels)))
        (if (and row (<= (+ (string-width (car row)) (string-width (car e))
                            (seq-reduce (lambda (w k) (+ w 2 (string-width k))) (nth 6 row) 2))
                         romacs-popup--merged-key-width))
            (setcar (nthcdr 6 row) (append (nth 6 row) (list (car e))))
          (push (puthash id (copy-sequence e) labels) out))))))

(provide 'romacs-popup-view)
;;; romacs-popup-view.el ends here
