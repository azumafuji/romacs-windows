;;; romacs-popup.el --- Romacs's floating menus: one look and keyboard model  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; A popup is a layer that leaves focus in the workspace.  Its kind
;; selects placement and the look in `romacs-popup-look'.  Buffers with
;; their own keys take them through `romacs-popup-take-keys'.
;;
;; romacs-popup-view.el supplies the look, placement and bindings.
;; This file runs transient map hints and prefix cards, including
;; which-key replacements, paging and dismissal.

;;; Code:

(eval-when-compile (require 'cl-lib))
(require 'seq)
(require 'subr-x)
(require 'romacs-layer)
(require 'romacs-floater)
(require 'romacs-grid)
(require 'romacs-popup-view)

(add-hook 'romacs-chrome-faces-functions #'romacs-popup--key-spec)

;;;; Menu geometry

(defvaralias 'romacs-popup-look 'romacs-floater-kinds
  "Each menu kind's look: corner radius and padding in pixels.")

(defun romacs-popup-room (kind)
  "The room a KIND menu floating over the root frame has for its text,
\(COLUMNS . ROWS): the frame's text area below its top chrome and above
`romacs-chrome-bottom', less the kind's padding each side and
`romacs-layer-margin' (above it `romacs-layer-float-gap'), in the
frame's columns and lines."
  (let* ((root (romacs-chrome-root-frame))
         (padding (if romacs-layer-glass
                      (plist-get (alist-get kind romacs-popup-look) :padding)
                    (alist-get 'child-frame-border-width romacs-layer-frame-parameters)))
         (inset (* 2 (+ padding romacs-layer-margin))))
    (cons (max 1 (/ (- (frame-text-width root) inset) (frame-char-width root)))
          (max 1 (/ (- (romacs-chrome-bottom root) (romacs-chrome-top root)
                       (* 2 padding) romacs-layer-margin (romacs-layer-float-gap root))
                    (frame-char-height root))))))

(defun romacs-popup-panel-columns ()
  "The columns a `panel' menu's text can fill (`romacs-popup-room'),
less the one a fringe-less window keeps for its continuation glyph."
  (max 1 (1- (car (romacs-popup-room 'panel)))))

;;;; Showing and dismissing menus

(defvar romacs-popup--panels (make-hash-table :test 'eq)
  "BUFFER -> t for buffers shown as `panel' menus: while one shows, no
hints do.  A panel's hiding or its buffer's death removes it.")

(defvar romacs-popup-panel-functions nil
  "Functions called with no argument after a `panel' menu shows or hides,
so what depends on one being shown (transient-map hints) can follow.")

(defun romacs-popup--parameters (kind face &optional buffer)
  "The frame parameters of a KIND menu in FACE: its glass, or GNU's square
child frame while `romacs-layer-glass' is nil, and its interaction
\(`romacs-floater-interaction-parameters', BUFFER's while it takes keys)."
  (let ((look (alist-get kind romacs-popup-look)))
    `(,@(romacs-layer-glass-parameters romacs-layer-glass face
                                       (plist-get look :padding) (plist-get look :radius))
      ,@(romacs-floater-interaction-parameters kind buffer)
      (romacs-popup-kind . ,kind))))

(cl-defun romacs-popup-show (kind buffer &key anchor columns lines max-lines (face 'romacs-popup))
  "Show BUFFER as a KIND menu (see `romacs-popup-look') and return its
frame, or nil when it cannot show.  ANCHOR is a `cursor' menu's
\(WINDOW . POSITION), a `hints' menu's window (the selected one), a
`card''s top-left (LEFT . TOP) in pixels, a `palette''s when not centred.
COLUMNS and LINES size it, by default to BUFFER's text, at most
MAX-LINES lines (by default the kind's); FACE paints its background.
Run `romacs-floater-show-functions' once shown."
  (let* ((buffer (window-normalize-buffer buffer))
         (frame (romacs-layer--frame buffer)))
    (modify-frame-parameters frame (romacs-popup--parameters kind face buffer))
    (set-window-hscroll (frame-root-window frame) 0)
    (when-let* ((shown (romacs-layer-show buffer :position (romacs-popup--position kind anchor)
                                          :columns columns :lines lines
                                          :max-lines (or max-lines (romacs-popup--line-limit kind lines)))))
      (when (eq kind 'panel)
        (unless (gethash buffer romacs-popup--panels)
          (puthash buffer t romacs-popup--panels)
          (with-current-buffer buffer (add-hook 'kill-buffer-hook #'romacs-popup--panel-killed nil t)))
        (run-hooks 'romacs-popup-panel-functions))
      (run-hook-with-args 'romacs-floater-show-functions shown kind)
      shown)))

(defun romacs-popup--panel-killed ()
  "Forget the current buffer's panel, as the buffer is killed, and tell
`romacs-popup-panel-functions' once its layer is gone."
  (remhash (current-buffer) romacs-popup--panels)
  (run-at-time 0 nil #'run-hooks 'romacs-popup-panel-functions))

(put 'romacs-popup--panel-killed 'permanent-local-hook t)

(defun romacs-popup-hide (buffer)
  "Hide the menu showing BUFFER through `romacs-floater-hide'; its frame is kept."
  (let* ((buf (get-buffer buffer))
         (panel (and buf (romacs-popup-panel-p buf)))
         (drawer (and buf (romacs-popup-drawer-p buf))))
    (romacs-floater-hide buffer)
    (when drawer (romacs-popup--unstyle-drawer-bands buf))
    (when panel
      (remhash buf romacs-popup--panels)
      (run-hooks 'romacs-popup-panel-functions))))

(defun romacs-popup--panel-shown-p ()
  "Non-nil while some `panel' menu shows: the first visible one ends the
walk over the registered ones."
  (catch 'shown
    (maphash (lambda (buffer _) (when (romacs-popup-panel-p buffer) (throw 'shown t))) romacs-popup--panels)))

(defun romacs-popup-kind-p (kind buffer)
  "Non-nil while BUFFER shows as a visible popup of KIND."
  (when-let* ((buf (get-buffer buffer))
              (frame (romacs-layer--frame-of buf)))
    (and (frame-visible-p frame) (eq (frame-parameter frame 'romacs-popup-kind) kind))))

(defun romacs-popup-panel-p (buffer)
  "Non-nil while BUFFER shows as a visible `panel' menu."
  (romacs-popup-kind-p 'panel buffer))

(defun romacs-popup-drawer-p (buffer)
  "Non-nil while BUFFER shows as a visible `drawer' menu."
  (romacs-popup-kind-p 'drawer buffer))

(defun romacs-popup-dismiss (&optional buffer)
  "Dismiss BUFFER's popup, ending key-taking when it owns the keys.
When BUFFER is nil, dismiss the popup currently taking keys."
  (romacs-floater-dismiss buffer #'romacs-popup-hide))

;;;; Hints: the keys of an active transient map

(defvar romacs-popup--hint-maps (make-hash-table :test 'eq :weakness 'key)
  "MAP -> its `set-transient-map' MESSAGE text, for every map activated.")

(defvar romacs-popup--hints-shown nil "The map whose hints show.")
(defvar romacs-popup--hints-place nil "Where they show: `romacs-popup--hints-place'.")
(defvar romacs-popup--hints-pending nil "The map a timer will show, and the timer.")
(defvar romacs-popup--hints-scheduled nil "A reconcile is scheduled.")

(defun romacs-popup--hints-buffer ()
  (or (get-buffer " *romacs-hints*")
      (with-current-buffer (get-buffer-create " *romacs-hints*")
        (setq-local mode-line-format nil header-line-format nil cursor-type nil truncate-lines t)
        (current-buffer))))

(defun romacs-popup--hint-target ()
  "The innermost registered map of `overriding-terminal-local-map' that
may show hints, or nil: none while a `panel' shows, an ignored map, or a
map activated with hints inhibited.  `internal-push-keymap' composes
\(keymap INNERMOST ... add-keymap-witness . OUTER); another map there
\(isearch's, set directly) has none."
  (when (and (bound-and-true-p romacs-popup-hints-mode)
             (> (hash-table-count romacs-popup--hint-maps) 0)
             (not (romacs-popup--panel-shown-p)))
    (let ((tail (cdr-safe overriding-terminal-local-map)) found)
      (while (and (consp tail) (not found) (keymapp (car tail)))
        (let ((map (car tail)))
          (when (and (gethash map romacs-popup--hint-maps)
                     (not (seq-some (lambda (v) (and (boundp v) (eq (symbol-value v) map))) romacs-popup-hints-ignore)))
            (setq found map)))
        (setq tail (cdr tail)))
      found)))

(defun romacs-popup--hints-show (map)
  "Show MAP's keys as hints in the selected window, retiring the toast of
its MESSAGE (shown once, here, while the hints show)."
  (let* ((place (romacs-popup--hints-place))
         (window (car place))
         (lines (romacs-popup--hint-lines
                 (mapcar (lambda (e) (concat (propertize (car e) 'face 'romacs-popup-key) " "
                                             (propertize (cdr e) 'face 'romacs-popup-description)))
                         (romacs-popup--hint-entries map))
                 (max 10 (- (window-body-width window) 4)) (min romacs-popup-hints-max-lines romacs-layer-max-lines) #'romacs-layer--toast-width))
         (buffer (romacs-popup--hints-buffer))
         (message (gethash map romacs-popup--hint-maps)))
    (with-current-buffer buffer
      (let ((inhibit-read-only t)) (erase-buffer) (insert (string-join lines "\n")) (goto-char (point-min))))
    (romacs-popup-show 'hints buffer :anchor window :lines (length lines)
                       :columns (1+ (apply #'max (mapcar #'romacs-layer--toast-width lines))))
    ;; Shown once it shows: a failure before leaves the next reconcile to
    ;; try again.
    (setq romacs-popup--hints-shown map romacs-popup--hints-place place)
    (romacs-popup--hints-follow-hooks t)
    (when (stringp message)
      (dolist (toast (seq-filter (lambda (toast) (equal (nth 3 toast) message)) romacs-layer--toasts))
        (cancel-timer (nth 2 toast))
        (romacs-layer--toast-expire (car toast))))))

(defun romacs-popup--hints-hide ()
  (setq romacs-popup--hints-shown nil romacs-popup--hints-place nil)
  (romacs-popup--hints-follow-hooks nil)
  (romacs-popup-hide (romacs-popup--hints-buffer)))

(defun romacs-popup--hints-follow (frame)
  "After a change to FRAME's windows (the selection, a size), reconcile
the shown hints when FRAME is the root frame."
  (when (and romacs-popup--hints-shown (eq frame (romacs-chrome-root-frame)))
    (romacs-popup--hints-schedule)))

(defun romacs-popup--hints-follow-hooks (on)
  "Follow window changes while hints show (ON), else not."
  (dolist (hook '(window-selection-change-functions window-size-change-functions))
    (if on (add-hook hook #'romacs-popup--hints-follow) (remove-hook hook #'romacs-popup--hints-follow))))

(defun romacs-popup--hints-cancel ()
  "Cancel the timer that would show hints."
  (when (cdr romacs-popup--hints-pending) (cancel-timer (cdr romacs-popup--hints-pending)))
  (setq romacs-popup--hints-pending nil))

(defun romacs-popup--hints-due (map)
  "The pause before MAP's hints is over: show them if MAP is still the
target, else follow what is."
  (setq romacs-popup--hints-pending nil)
  (if (eq (romacs-popup--hint-target) map)
      (romacs-popup--hints-show map)
    (romacs-popup--hints-reconcile)))

(defun romacs-popup--hints-reconcile ()
  "Show, move, hide or schedule hints for what `romacs-popup--hint-target'
is now and where the selected window is."
  (setq romacs-popup--hints-scheduled nil)
  (let ((target (romacs-popup--hint-target)))
    (cond ((and target (eq target romacs-popup--hints-shown))
           (unless (equal romacs-popup--hints-place (romacs-popup--hints-place))
             (romacs-popup--hints-show target)))
          (romacs-popup--hints-shown (romacs-popup--hints-hide)))
    (unless (eq target (car romacs-popup--hints-pending))
      (romacs-popup--hints-cancel))
    (when (and target (not (eq target romacs-popup--hints-shown)) (not romacs-popup--hints-pending))
      ;; A fresh delay from now, also when Emacs is already idle (an idle
      ;; timer whose time has passed fires at once).
      (let ((delay (if-let* ((idle (current-idle-time))) (time-add idle romacs-popup-hints-delay) romacs-popup-hints-delay)))
        (setq romacs-popup--hints-pending
              (cons target (run-with-idle-timer delay nil #'romacs-popup--hints-due target)))))))

(defun romacs-popup--hints-schedule (&rest _)
  "Reconcile the hints once, when the current command or timer is done:
a map popped and pushed again within a command (repeat-mode) shows no
change."
  (unless romacs-popup--hints-scheduled
    (setq romacs-popup--hints-scheduled t)
    (run-at-time 0 nil #'romacs-popup--hints-reconcile)))

(defun romacs-popup--keymap-stack (keymap symbol &rest _)
  "After KEYMAP is pushed on or popped off SYMBOL, follow it with hints."
  (ignore keymap)
  (when (eq symbol 'overriding-terminal-local-map) (romacs-popup--hints-schedule)))

(defun romacs-popup--holds-hint-map (keymap)
  "Non-nil when KEYMAP, composed by `internal-push-keymap', holds a map
registered for hints: a walk over its pushed maps only."
  (and (> (hash-table-count romacs-popup--hint-maps) 0)
       (let ((tail (cdr-safe keymap)) found)
         (while (and (consp tail) (not found) (keymapp (car tail)))
           (setq found (gethash (car tail) romacs-popup--hint-maps) tail (cdr tail)))
         found)))

(defun romacs-popup--keymap-set (_symbol value &rest _)
  "`overriding-terminal-local-map' is about to be VALUE (isearch replaces
and restores it): follow it with hints when that can change them, hints
shown or due, or VALUE holding a registered map.  `read-key' binding it
around each read, with no hints, schedules nothing."
  (when (or romacs-popup--hints-shown romacs-popup--hints-pending (romacs-popup--holds-hint-map value))
    (romacs-popup--hints-schedule)))

(defun romacs-popup--set-transient-map (orig map &rest args)
  "Register MAP for hints and call ORIG, `set-transient-map', with MAP
and ARGS unchanged; its MESSAGE text is what it then shows."
  (unless romacs-popup-hints-inhibit (puthash map t romacs-popup--hint-maps))
  (prog1 (apply orig map args)
    (when (and (nth 2 args) (not romacs-popup-hints-inhibit) (current-message))
      (puthash map (substring-no-properties (current-message)) romacs-popup--hint-maps))))

(defun romacs-popup--hints-claim (text)
  "Claim TEXT, the echo area's new message, when it is the MESSAGE of the
map whose hints show."
  (and romacs-popup--hints-shown
       (equal (gethash romacs-popup--hints-shown romacs-popup--hint-maps) (substring-no-properties text))))

(defvar romacs-pane-header-repeat)
(declare-function romacs-pane-header-repeat-text "romacs-pane-header" (map))

(defun romacs-popup-repeat-echo (map)
  "`repeat-echo-function': the repeat map MAP's keys show once, as hints
while `romacs-popup-hints-mode' is on, else in the pane header's repeat
segment; MAP nil, the repeat over, clears that."
  (let ((text (and map (not (bound-and-true-p romacs-popup-hints-mode)) (fboundp 'romacs-pane-header-repeat-text)
                   (romacs-pane-header-repeat-text map))))
    (unless (equal text (bound-and-true-p romacs-pane-header-repeat))
      (setq romacs-pane-header-repeat text)
      (force-mode-line-update t))))

(defvar repeat-mode)
(defvar repeat-echo-function)
(declare-function repeat-echo-message "repeat" (map))

(defun romacs-popup--repeat-echo-install ()
  "As `repeat-mode' turns on, show its pending repeats through
`romacs-popup-repeat-echo' where `repeat-echo-function' is still GNU's
`repeat-echo-message' (a message, a toast after every repeat); a user's
own choice stays."
  (when (and repeat-mode (eq repeat-echo-function #'repeat-echo-message))
    (setq repeat-echo-function #'romacs-popup-repeat-echo)))

(add-hook 'repeat-mode-hook #'romacs-popup--repeat-echo-install)

(define-minor-mode romacs-popup-hints-mode
  "Show the keys of an active transient map (repeat-mode's and the like)
as hints at the bottom of the selected window, after a pause."
  :global t :group 'romacs-popup
  (if romacs-popup-hints-mode
      (progn (advice-add 'set-transient-map :around #'romacs-popup--set-transient-map)
             (advice-add 'internal-push-keymap :after #'romacs-popup--keymap-stack)
             (advice-add 'internal-pop-keymap :after #'romacs-popup--keymap-stack)
             (add-variable-watcher 'overriding-terminal-local-map #'romacs-popup--keymap-set)
             (add-hook 'romacs-popup-panel-functions #'romacs-popup--hints-reconcile)
             (add-hook 'romacs-layer-echo-claim-functions #'romacs-popup--hints-claim)
             (romacs-popup--hints-reconcile))
    (advice-remove 'set-transient-map #'romacs-popup--set-transient-map)
    (advice-remove 'internal-push-keymap #'romacs-popup--keymap-stack)
    (advice-remove 'internal-pop-keymap #'romacs-popup--keymap-stack)
    (remove-variable-watcher 'overriding-terminal-local-map #'romacs-popup--keymap-set)
    (remove-hook 'romacs-popup-panel-functions #'romacs-popup--hints-reconcile)
    (remove-hook 'romacs-layer-echo-claim-functions #'romacs-popup--hints-claim)
    (romacs-popup--hints-cancel)
    (romacs-popup--hints-hide)))

;;;; Prefix cards

(defface romacs-popup-group '((t :inherit romacs-popup-group-title))
  "A prefix's name in a key-hint card: `+name'."
  :group 'romacs-popup)

(defcustom romacs-popup-prefix-names
  '((ctl-x-4-map . "other-window") (ctl-x-5-map . "frame") (ctl-x-r-map . "register")
    (narrow-map . "narrow") (tab-prefix-map . "tab") (vc-prefix-map . "vc")
    (project-prefix-map . "project") (ctl-x-x-map . "buffer") (window-prefix-map . "window")
    (romacs-browser-prefix-map . "web")
    (kmacro-keymap . "kmacro") (mule-keymap . "coding") (iso-transl-ctl-x-8-map . "char")
    (abbrev-map . "abbrev"))
  "Names of GNU's own prefix maps in a key-hint card, (VARIABLE . NAME).
A prefix key bound to VARIABLE's value is `+NAME' where no which-key
replacement names it; a key bound to anything else never is."
  :type '(alist :key-type symbol :value-type string)
  :group 'romacs-popup)

(defcustom romacs-popup-prefix-keys '(("C-x 8" . "char"))
  "Names of GNU's own anonymous prefix maps in a key-hint card, (KEY .
NAME), KEY the whole sequence: used only while KEY holds a keymap no
variable names (a key rebound to a command or a named map is not)."
  :type '(alist :key-type string :value-type string)
  :group 'romacs-popup)

(defvar which-key--pages-obj)
(defvar which-key--buffer)
(defvar which-key--automatic-display)
(defvar which-key-mode)
(declare-function make-which-key--pages "which-key")
(declare-function which-key--maybe-replace "which-key" (key-binding))
(declare-function which-key--compute-binding "which-key" (binding))
(declare-function which-key--popup-showing-p "which-key" ())

(defvar romacs-popup--card nil
  "Last card's (PREFIX PAGE PAGES), with PREFIX a vector and PAGE zero-based.")

(defvar romacs-popup--card-place nil
  "Where the shown card was placed for: the selected window and its edges.")

(defvar romacs-popup--card-pages nil
  "The `which-key--pages' object the card gave which-key, to tell it from
one of which-key's explicit panels.")

(defun romacs-popup--prefix-name (binding map key full)
  "A prefix's name when no which-key replacement gives one: BINDING (a
keymap, or a symbol whose function is MAP) as KEY, the whole sequence
FULL.  GNU's own maps by `romacs-popup-prefix-names'; an ESC map `meta';
MAP's own prompt; the variable holding it, humanised; the prefix
command's name; `romacs-popup-prefix-keys' for an anonymous one; else
`prefix'."
  (let ((variable (and (consp map) (romacs-popup--map-variable map))))
    (or (seq-some (lambda (pair) (and (or (eq (car pair) binding) (eq (car pair) variable)) (cdr pair)))
                  romacs-popup-prefix-names)
        (and (equal key [27]) "meta")
        (keymap-prompt map)
        (and variable (romacs-popup--humanise (symbol-name variable)))
        (and binding (symbolp binding) (romacs-popup--humanise (symbol-name binding)))
        (cdr (assoc full romacs-popup-prefix-keys))
        "prefix")))

(defun romacs-popup--card-description (prefix key description name binding map)
  "Apply which-key replacements to KEY's DESCRIPTION and NAME after PREFIX.
Return (KEY . LABEL) for BINDING, with MAP its prefix map, or nil to hide it."
  (let* ((full (string-trim (concat (key-description prefix) " " description)))
         (pair (cons full name))
         (replaced (if (fboundp 'which-key--maybe-replace) (which-key--maybe-replace pair) pair)))
    (when replaced
      (let ((tail (nthcdr (length prefix) (split-string (car replaced) " " t))))
        (cons (if tail (string-join tail " ") (car replaced))
              (cond ((not (equal (cdr replaced) name)) (cdr replaced))
                    (map (romacs-popup--prefix-name binding map key full))
                    (t (romacs-popup--humanise name))))))))

(defun romacs-popup--card-entry (prefix winner)
  "Return WINNER of PREFIX as (KEY LABEL PREFIX-P SOURCE ORDER BINDING ALSO SORT).
ALSO starts empty for `romacs-popup--card-merge'.  SORT is which-key's
(FULL-KEY . NAME), with the first event of a range on FULL-KEY.
Return nil for `ignore', `undefined' or a hidden replacement."
  (pcase-let* ((`(,key ,binding ,source ,order) winner)
               (item (and (eq (car-safe binding) 'menu-item) binding))
               (binding (if item (nth 2 item) binding))
               (prefix-p (keymapp binding))
               (event (aref key 0))
               (range (and (= (length key) 2) (cons event (aref key 1))))
               (description (if range (romacs-popup--range-name event (cdr range)) (key-description key)))
               (name (cond ((and binding (symbolp binding)) (symbol-name binding))
                           (prefix-p "prefix")
                           (t (or (romacs-popup--hint-label binding) "function"))))
               (map (and prefix-p (if (symbolp binding) (indirect-function binding) binding)))
               (full-key (key-description (vconcat prefix (if range (vector range) key))))
               (sort-key (cons (propertize full-key 'romacs-popup-event event)
                               (if (and binding (symbolp binding) (fboundp 'which-key--compute-binding))
                                   (which-key--compute-binding binding)
                                 name))))
    (unless (memq binding '(ignore undefined))
      (when-let* ((pair (if (stringp (nth 1 item)) (cons description (nth 1 item))
                          (romacs-popup--card-description prefix key description name binding map))))
        (list (car pair) (cdr pair) prefix-p source order binding nil sort-key)))))

(defun romacs-popup--card-entries (prefix)
  "The entries PREFIX's card shows, in its order: as
`which-key-sort-order' sorts which-key's bindings (Romacs's
`romacs-popup-key-order'; nil keeps the maps' order: a mode's before
global ones), one command's keys in one row (`romacs-popup--card-merge')."
  (romacs-popup--map-names-refresh)
  (let ((entries (delq nil (mapcar (lambda (w) (romacs-popup--card-entry prefix w))
                                   (romacs-popup--card-winners prefix))))
        (order (bound-and-true-p which-key-sort-order)))
    (romacs-popup--card-merge
     ;; Stable: what the order leaves tied keeps the maps' order.
     (if order (sort entries (lambda (a b) (funcall order (nth 7 a) (nth 7 b)))) entries))))

;;; Layout

(defun romacs-popup--card-text (entry &optional bare)
  "Render ENTRY's label with its aliases unless BARE."
  (let ((label (if (nth 2 entry)
                   (propertize (concat "+" (nth 1 entry)) 'face 'romacs-popup-group)
                 (propertize (nth 1 entry) 'face 'romacs-popup-description))))
    (if (or bare (null (nth 6 entry))) label
      (concat label (propertize (concat "  " (string-join (nth 6 entry) "  ")) 'face 'romacs-popup-also)))))

(defun romacs-popup--card-label (entry room)
  "Fit ENTRY's label in ROOM, dropping aliases before cutting the label."
  (let ((text (romacs-popup--card-text entry)))
    (if (and (<= (string-width text) room)
             (or (null (nth 6 entry)) (<= (romacs-layer--toast-width text) room)))
        text
      (romacs-grid-cut (if (nth 6 entry) (romacs-popup--card-text entry t) text) room))))

(defun romacs-popup--card-column (entries width)
  "Render ENTRIES within WIDTH, right-aligning the keys and stretching the gap."
  (let* ((key-width (seq-reduce (lambda (w e) (max w (string-width (car e)))) entries 0))
         (room (max 1 (- width key-width 2))))
    (mapcar (lambda (e)
              (concat (make-string (- key-width (string-width (car e))) ?\s)
                      (propertize (car e) 'face 'romacs-popup-key)
                      (propertize "  " 'romacs-grid-align (+ key-width 2))
                      (romacs-popup--card-label e room)))
            entries)))

(defun romacs-popup--card-blocks (entries rows width)
  "Split ENTRIES into columns of ROWS lines within WIDTH.
Score each break with the same label and key gap the column will draw."
  (mapcar (lambda (chunk) (romacs-popup--card-column chunk width))
          (romacs-grid-chunks entries rows
                              (lambda (e) (string-width (car e)))
                              (lambda (e k)
                                (+ k 2 (string-width (romacs-popup--card-label e (max 1 (- width k 2)))))))))

(defun romacs-popup--card-may-fit (entries rows width)
  "Whether ENTRIES could fit one page of ROWS rows and WIDTH columns: as
many columns of ROWS as the narrowest a column can be (its shortest key,
the gap, a cell of a cut label) leave room for hold them all.  When not,
the card pages without trying."
  (let ((narrowest (+ 3 (seq-reduce (lambda (w e) (min w (string-width (car e)))) entries most-positive-fixnum))))
    (<= (length entries) (* rows (max 1 (/ (+ width romacs-grid-gap) (+ narrowest romacs-grid-gap)))))))

(defun romacs-popup--card-painted-fits (pages rows width)
  "Whether every page of PAGES, its footer too, is at most ROWS rows and,
as painted, WIDTH columns."
  (seq-every-p (lambda (page) (let ((rows-of (split-string page "\n")))
                                (and (<= (length rows-of) rows)
                                     (seq-every-p (lambda (row) (<= (romacs-layer--toast-width row) width)) rows-of))))
               pages))

(defun romacs-popup--card-paged (entries rows width)
  "Paginate ENTRIES within ROWS and WIDTH, reserving two rows for the footer.
Align footers across pages.  A single page needs no footer."
  (when (>= rows 3)
    (let* ((body (- rows 2))
           (pages (romacs-grid-pages (romacs-popup--card-blocks entries body width) body width nil body))
           (count (length pages)) (i 0)
           (tallest (seq-reduce (lambda (n page) (max n (length page))) pages 0)))
      (if (= count 1)
          (list (string-join (car pages) "\n"))
        (mapcar (lambda (page)
                  (setq i (1+ i))
                  (concat (string-join page "\n") (make-string (+ 2 (- tallest (length page))) ?\n)
                          (format "%d/%d · " i count)
                          (propertize (key-description (vector help-char)) 'face 'romacs-popup-key)
                          (if (< i count) " next" " first")))
                pages)))))

(defun romacs-popup--card-pages (entries rows width)
  "ENTRIES in pages of at most ROWS rows and WIDTH columns, laid out by
`romacs-grid-pages' (`romacs-popup--card-blocks'): one page in the
fewest columns that hold it, else pages whose last row (inside ROWS),
below a blank one, is `N/M · C-h next' (`first' on the last), a label
cut at a word where one column is too narrow for it; each as painted
within the room.  Nil when no layout fits: a key wider than the room,
or no rows to spare."
  (let ((key-width (seq-reduce (lambda (w e) (max w (string-width (car e)))) entries 0)))
    (when (and entries (>= rows 1) (< (+ key-width 2) width))
      (let* ((one (and (romacs-popup--card-may-fit entries rows width)
                       (romacs-grid-pages (romacs-popup--card-blocks entries rows width) rows width nil rows)))
             (one (and one (= (length one) 1) (list (string-join (car one) "\n")))))
        ;; One page where it fits as painted; else pages, as painted.
        (if (and one (romacs-popup--card-painted-fits one rows width)) one
          (let ((pages (romacs-popup--card-paged entries rows width)))
            (and pages (romacs-popup--card-painted-fits pages rows width) pages)))))))

;;; Showing and hiding

(defun romacs-popup--card-display-p ()
  "Whether which-key's automatic hints show as Romacs's card."
  (and (bound-and-true-p which-key-mode) (display-graphic-p)
       (eq (bound-and-true-p which-key-popup-type) 'custom)
       (eq (bound-and-true-p which-key-custom-show-popup-function) #'romacs-popup-which-key-show)))

(defun romacs-popup--card-layout (prefix)
  "Return (PAGES WINDOW BOUNDS) for PREFIX, or nil when no card fits.
Try half the pane's lines and 70% of its columns before the frame.
Reserve two lines for the title and one column for continuation."
  (let* ((root (romacs-chrome-root-frame))
         (window (romacs-layer--toast-window))
         (cw (frame-char-width root)) (ch (frame-char-height root))
         (inset (* 2 (plist-get (alist-get 'card romacs-popup-look) :padding)))
         (entries (romacs-popup--card-entries prefix))
         (fit (lambda (bounds lines columns)
                (pcase-let* ((`(,left ,top ,right ,bottom) bounds)
                             (rows (- (min (floor (- bottom top inset) ch) lines) 2))
                             (width (1- (min (floor (- right left inset) cw) columns))))
                  (when (and entries (>= rows 1) (> width 0)
                             (<= (string-width (key-description prefix)) width))
                    (when-let* ((pages (romacs-popup--card-pages entries rows width)))
                      (list pages window bounds)))))))
    (or (funcall fit (romacs-popup--card-bounds window)
                 (max 1 (floor (* 0.5 (window-body-height window))))
                 (max 1 (floor (* 0.7 (window-body-width window)))))
        (funcall fit (list 12 (+ (romacs-chrome-top root) 12)
                           (- (frame-native-width root) 12) (- (romacs-chrome-bottom root) 12))
                 (frame-text-lines root) most-positive-fixnum))))

(defvar romacs-popup-prefix-renderer nil "Optional `(PREFIX PAGE)' override for pending prefix hints.")

(defun romacs-popup-show-prefix (kind prefix page pages text &rest show-args)
  "Show TEXT as PREFIX's PAGE of PAGES in a KIND popup, hooking auto-hide."
  (let ((window (romacs-layer--toast-window))
        (buffer (if (and (boundp 'which-key--buffer) (buffer-live-p which-key--buffer)) which-key--buffer
                  (setq which-key--buffer (get-buffer-create " *which-key*")))))
    (with-current-buffer buffer
      (let ((inhibit-read-only t))
        (setq-local mode-line-format nil header-line-format nil cursor-type nil truncate-lines t)
        (erase-buffer) (insert text) (goto-char (point-min))))
    (setq romacs-popup--card (list (vconcat prefix) page pages)
          romacs-popup--card-place (list window (window-edges window t nil t)))
    (apply #'romacs-popup-show kind buffer show-args)
    (romacs-popup--card-hooks t) t))

(defun romacs-popup--card-render (prefix page)
  "Show PREFIX's card at PAGE (wrapping), or return nil when no card fits."
  (if romacs-popup-prefix-renderer
      (funcall romacs-popup-prefix-renderer prefix page)
    (when-let* ((layout (romacs-popup--card-layout prefix)))
      (pcase-let* ((`(,pages ,window ,bounds) layout)
                   (page (mod page (length pages)))
                   (title (propertize (key-description prefix) 'face 'romacs-popup-key))
                   (text (concat title "\n\n" (nth page pages)))
                   (rows (mapcar (lambda (p) (split-string p "\n")) pages))
                   (root (romacs-chrome-root-frame))
                   (cw (frame-char-width root)) (ch (frame-char-height root))
                   (inset (* 2 (plist-get (alist-get 'card romacs-popup-look) :padding)))
                   (lines (+ 2 (seq-reduce (lambda (n p) (max n (length p))) rows 1)))
                   (columns (1+ (seq-reduce (lambda (w l) (max w (romacs-layer--toast-width l)))
                                            (cons title (mapcan #'identity rows)) 1)))
                   (anchor (romacs-popup--card-place window bounds
                                                     (+ (* columns cw) inset) (+ (* lines ch) inset))))
        (romacs-popup-show-prefix 'card prefix page pages text :anchor anchor :columns columns :lines lines)))))

(defun romacs-popup--card-hide (&rest _)
  "Hide the card or grouped prefix panel, keeping its state."
  (romacs-popup--card-hooks nil)
  (when-let* ((buffer (and (boundp 'which-key--buffer) which-key--buffer))
              ((buffer-live-p buffer))
              (frame (romacs-layer--frame-of buffer))
              ((memq (frame-parameter frame 'romacs-popup-kind) '(card panel))))
    (romacs-popup-hide buffer)))

(defun romacs-popup--card-follow (frame)
  "A window change on FRAME: hide the card when FRAME is the root frame
and the card's pane moved (another window selected, its edges changed);
showing the card itself changes nothing it was placed for."
  (when (and (eq frame (romacs-chrome-root-frame))
             (not (equal romacs-popup--card-place (romacs-popup--hints-place))))
    (romacs-popup--card-hide)))

(defun romacs-popup--card-hooks (on)
  "Hide the card on the next key, a focus change or a window change while
it shows (ON), else not."
  (if on
      (progn (add-hook 'romacs--key-read-functions #'romacs-popup--card-hide)
             (add-hook 'window-selection-change-functions #'romacs-popup--card-follow)
             (add-hook 'window-size-change-functions #'romacs-popup--card-follow)
             (add-function :after after-focus-change-function #'romacs-popup--card-hide))
    (remove-hook 'romacs--key-read-functions #'romacs-popup--card-hide)
    (remove-hook 'window-selection-change-functions #'romacs-popup--card-follow)
    (remove-hook 'window-size-change-functions #'romacs-popup--card-follow)
    (remove-function after-focus-change-function #'romacs-popup--card-hide)))

(defun romacs-popup--card-record (prefix title)
  "Give which-key a one-page pages object for PREFIX, so its timer sees
the prefix as shown."
  (setq romacs-popup--card-pages
        (make-which-key--pages :pages (list "") :height 1 :widths (list 1) :keys/page (list 0)
                               :page-nums (list 1) :num-pages 1 :total-keys 0
                               :prefix prefix :prefix-title (or title "")))
  (setq which-key--pages-obj romacs-popup--card-pages))

(defun romacs-popup--which-key-create (orig &optional prefix-keys from-keymap filter prefix-title)
  "`which-key--create-buffer-and-show' advice: an automatic hint for a
prefix shows as the card; anything else as which-key does."
  (if (and (bound-and-true-p which-key--automatic-display) (null from-keymap) (null filter)
           (> (length prefix-keys) 0) (romacs-popup--card-display-p))
      (progn (romacs-popup--card-record prefix-keys prefix-title)
             (romacs-popup--card-render prefix-keys 0))
    (funcall orig prefix-keys from-keymap filter prefix-title)))

(defun romacs-popup--card-help (prefix _event)
  "`romacs--prefix-help-functions': PREFIX's help key pages its card (its
first page when none showed), unless the card is not the display, a
macro plays, or one of which-key's explicit panels shows."
  (when (and (romacs-popup--card-display-p) (> (length prefix) 0) (not executing-kbd-macro)
             (not (and (fboundp 'which-key--popup-showing-p) (which-key--popup-showing-p)
                       (not (eq which-key--pages-obj romacs-popup--card-pages)))))
    ;; Taken only when a card shows: where none fits, GNU's fallback runs.
    (let ((page (if (equal (car romacs-popup--card) (vconcat prefix)) (1+ (nth 1 romacs-popup--card)) 0)))
      (when (romacs-popup--card-render prefix page)
        (romacs-popup--card-record prefix nil)
        t))))

(defun romacs-popup--card-mode-hook ()
  "`which-key-mode' off: no card."
  (unless (bound-and-true-p which-key-mode)
    (romacs-popup--card-hide)
    (setq romacs-popup--card nil)))

(with-eval-after-load 'which-key
  (advice-add 'which-key--create-buffer-and-show :around #'romacs-popup--which-key-create)
  (add-hook 'which-key-mode-hook #'romacs-popup--card-mode-hook))
(add-hook 'romacs--prefix-help-functions #'romacs-popup--card-help)

;;;; which-key's `custom' popup type (which-key.el `which-key-custom-*')

(defun romacs-popup-which-key-show (dimensions)
  "Show which-key's buffer as a `panel' menu as wide as its text, with
the column a fringe-less window keeps for its continuation glyph;
DIMENSIONS is (LINES . COLUMNS)."
  (romacs-popup-show 'panel which-key--buffer :lines (car dimensions)
                     :columns (1+ (car (romacs-layer--text-size which-key--buffer)))))

(defun romacs-popup-which-key-hide ()
  "Hide which-key's panel or card: which-key is done with the prefix."
  (romacs-popup--card-hooks nil)
  (setq romacs-popup--card nil)
  (when (buffer-live-p which-key--buffer)
    (romacs-popup-hide which-key--buffer)))

(defun romacs-popup-which-key-max-dimensions (_selected-window-width)
  "The most which-key's panel shows, as (LINES . COLUMNS)."
  (cons romacs-layer-max-lines (romacs-popup-panel-columns)))

;;;; Menus that take keys (romacs-floater.el)
;;
;; `romacs-popup-display-buffer' shows any buffer as a menu that takes keys.

(defun romacs-popup-take-keys (buffer &optional on-exit)
  "Make the menu showing BUFFER take the keys its local map binds
\(`romacs-floater-take-keys'), hidden by `romacs-popup-hide' on its
exit, then ON-EXIT, if given."
  (romacs-floater-take-keys buffer on-exit #'romacs-popup-hide))

;;;###autoload
(defun romacs-popup-display-buffer (buffer alist)
  "Show BUFFER as a centred `palette' menu taking its keys
\(`romacs-popup-take-keys'): a `display-buffer' action, as an entry of
`display-buffer-alist' names it.  ALIST's `window-width', a fraction of
the frame's columns or a number of them (by default 0.7), and
`window-height', its most lines (by default the frame's less six), size
it.  Return its window, or nil when it cannot show."
  (let* ((root (romacs-chrome-root-frame))
         (width (or (alist-get 'window-width alist) 0.7))
         (columns (if (integerp width) width (floor (* (frame-width root) width))))
         (most (or (alist-get 'window-height alist) (max 6 (- (frame-text-lines root) 6))))
         (frame (romacs-popup-show 'palette buffer :columns columns :max-lines most
                                   :lines (min most (with-current-buffer buffer (count-lines (point-min) (point-max)))))))
    (when frame
      (romacs-popup-take-keys buffer)
      (let ((window (frame-root-window frame)))
        (set-window-parameter window 'mode-line-format 'none)
        window))))

;;;###autoload
(defun romacs-popup-drawer-display-buffer (buffer alist)
  "Show BUFFER as a floating glass side `drawer' taking its keys
\(`romacs-popup-take-keys'): a `display-buffer' action.  ALIST's `side'
is `left' (default) or `right', `window-width' is a column count or
fraction of the frame's width (default 56, clamped to the frame), and
non-nil `footer' keeps BUFFER's `mode-line-format' pinned at the bottom
as a glass footer (otherwise hidden).  Return its window, or nil."
  (let* ((root (romacs-chrome-root-frame))
         (total (frame-width root))
         (side (or (alist-get 'side alist) 'left))
         (width (or (alist-get 'window-width alist) 56))
         (raw (if (integerp width) width (floor (* total width))))
         (columns (max 32 (min raw (- total 6))))
         (frame (progn (romacs-popup--style-drawer-bands buffer)
                       (romacs-popup-show 'drawer buffer :anchor side :columns columns))))
    (when frame
      (romacs-popup-take-keys buffer)
      (let* ((win (frame-root-window frame))
             (footer (or (alist-get 'footer alist)
                         (with-current-buffer buffer
                           (and (local-variable-p 'mode-line-format)
                                (not (eq mode-line-format (default-value 'mode-line-format))))))))
        (set-window-parameter win 'mode-line-format (if footer nil 'none))
        win))))

(provide 'romacs-popup)
;;; romacs-popup.el ends here
