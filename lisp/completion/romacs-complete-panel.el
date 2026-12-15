;;; romacs-complete-panel.el --- Minibuffer panel and preview  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;; Portions Copyright (C) 2021-2026 Free Software Foundation, Inc.,
;; from vertico.el by Daniel Mendler, kept as the GPL requires.

;; Maintainer: Thanos Apollo <public@thanosapollo.org>
;; Keywords: convenience, files, matching, completion

;; Romacs: derived from vertico.el by Daniel Mendler
;; (https://github.com/minad/vertico), vertico commit c60d802 ("README:
;; Remove old section about Tramp"), version 2.15.

;; This program is free software: you can redistribute it and/or modify
;; it under the terms of the GNU General Public License as published by
;; the Free Software Foundation, either version 3 of the License, or
;; (at your option) any later version.

;; This program is distributed in the hope that it will be useful,
;; but WITHOUT ANY WARRANTY; without even the implied warranty of
;; MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
;; GNU General Public License for more details.

;; You should have received a copy of the GNU General Public License
;; along with this program.  If not, see <https://www.gnu.org/licenses/>.

;;; Commentary:

;; Turn the visible candidates into rows and fit the panel and preview to
;; the frame.  A prompt without candidates measures its own text.

;;; Code:

(eval-when-compile
  (require 'cl-lib)
  (require 'subr-x))
(require 'romacs-faces)
(require 'romacs-layer)
(require 'romacs-popup)
(require 'romacs-icons)
(require 'romacs-complete-state)

;; Romacs: one panel, as Zed's file finder shows one (its proportions:
;; about 11% down, 42% wide); the position moves it and nothing else.
(defcustom romacs-complete-position 'top
  "Where the minibuffer's panel shows, vertically.
`top': near the frame's top.  `center': centred on the frame.
`bottom': near its bottom, above the mode line of the window the
minibuffer was entered from.  `window': over the header line (else the
top line) of that window, as wide as it, so a reader that filters the
window's rows covers none of them while it offers no candidates; bind
it around such a read.  The panel is otherwise the same in each: centred
across the frame, `romacs-complete-center-width' of it wide, glass
\(`romacs-layer-glass'), its input on top and its candidates below.
At `top' and `center' its input stays where the tallest panel would
start, so it grows downward as candidates come and go; at `bottom' it is
as tall as what it shows, its bottom edge a line above the mode line, so
a prompt alone is one line there and the panel grows upward."
  :group 'romacs-complete
  :type '(choice (const top) (const center) (const bottom) (const window)))

(defcustom romacs-complete-center-width 0.42
  "Width of the centred panel, as a fraction of the frame's width."
  :group 'romacs-complete
  :type 'number)

(defcustom romacs-complete-file-preview nil
  "Show an image beside file completion when the current candidate is an image.
File readers can bind this while they read a name.  The preview needs
room beside the completion panel and only reads local images."
  :group 'romacs-complete
  :type 'boolean)

(defgroup romacs-complete-faces nil
  "Faces used by `romacs-complete-mode'."
  :group 'romacs-complete
  :group 'faces)

(defface romacs-complete-multiline '((t :inherit shadow))
  "Face used to highlight multiline replacement characters.")

(defface romacs-complete-group-title '((t :inherit shadow :slant italic))
  "Face used for the title text of the candidate group headlines.")

(defface romacs-complete-group-separator '((t :inherit romacs-complete-group-title :strike-through t))
  "Face used for the separator lines of the candidate groups.")

;; Romacs: the look of a picker's rows, after Zed's file finder (crates/picker,
;; crates/file_finder, crates/ui ListItem and HighlightedLabel at 5a5fbe79;
;; Apache-2.0 or GPL-3.0; ideas and values only, no code): the selected row a
;; subtle tinted band, rounded and inset (the host draws it from the
;; `romacs-layer-selection' parameter), matched characters in the accent
;; colour, a file's directory muted beside its name.  The row, match and
;; prompt faces are romacs-faces.el's; a theme colours them.
(defface romacs-complete-directory '((t :inherit shadow))
  "Face of the directory part of a file candidate, shown after its name;
the name keeps the default face.")

;;;; Candidate rows

(defvar-local romacs-complete--count-ov nil
  "Overlay showing the number of candidates.")

;; Romacs: the rows shown, for the layer's size and for agents and tests.
(defvar-local romacs-complete--current-line nil
  "The row of the shown candidates the current one is on, or nil.")

(defvar-local romacs-complete--lines nil
  "The candidate rows last shown.")

(defvar-local romacs-complete--file-preview nil
  "Whether this minibuffer's reader asked for image previews.")

(defun romacs-complete--affixate (cands)
  "Annotate CANDS using the table's affixes or annotations, then add icons."
  (romacs-complete--icons
   (if-let* ((aff (romacs-complete--metadata-get 'affixation-function)))
       (funcall aff cands)
     (let ((ann (romacs-complete--metadata-get 'annotation-function)))
       (cl-loop for cand in cands
                for text = (or (and ann (funcall ann cand)) "")
                for suffix = (if (or (not ann) (text-property-not-all 0 (length text) 'face nil text))
                                 text
                               (propertize text 'face 'completions-annotations))
                collect (list cand "" suffix))))))

;; Romacs: icons, before the prefix the table's affixation gives.
(defun romacs-complete--icons (rows)
  "ROWS, each (CANDIDATE PREFIX SUFFIX), with each candidate's icon before
its prefix, where its category has icons (`romacs-icons-for-completion').
While nerd-icons-completion's mode is on, that package's show instead."
  (if (or (not (romacs-icons-p 'completion)) (bound-and-true-p nerd-icons-completion-mode))
      rows
    (let ((category (romacs-complete--metadata-get 'category)))
      (mapcar (lambda (row)
                (if-let* ((icon (romacs-icons-for-completion category (car row))))
                    (list (car row) (concat icon (nth 1 row)) (nth 2 row))
                  row))
              rows))))

;; Romacs: a file candidate shown as a file finder shows it, its name
;; first and its directory muted after it.  Only the display changes: the
;; candidate itself is what RET and TAB take.
(defun romacs-complete--dim-directory (cand)
  "CAND, a file name, shown as its last component (a trailing separator
kept) then its directory in `romacs-complete-directory'."
  (let ((slash (string-match-p "/[^/]+/?\\'" cand)))
    (if (not slash)
        cand
      (let ((dir (substring cand 0 (1+ slash))))
        (add-face-text-property 0 (length dir) 'romacs-complete-directory 'append dir)
        (concat (substring cand (1+ slash)) "  " dir)))))

(defun romacs-complete--display-string (str)
  "Return display STR without display and invisible properties."
  (let ((end (length str)) (pos 0) chunks)
    (while (< pos end)
      (let ((nextd (next-single-property-change pos 'display str end))
            (disp (get-text-property pos 'display str)))
        (if (stringp disp)
            (let ((face (get-text-property pos 'face str)))
              (when face
                (add-face-text-property
                 0 (length disp) face t (setq disp (concat disp))))
              (setq pos nextd chunks (cons disp chunks)))
          (pcase disp (`(space :align-to . ,_) (push " " chunks)))
          (while (< pos nextd)
            (let ((nexti
                   (next-single-property-change pos 'invisible str nextd)))
              (unless (or (get-text-property pos 'invisible str)
                          (and (= pos 0) (= nexti end))) ;; full=>no allocation
                (push (substring str pos nexti) chunks))
              (setq pos nexti))))))
    (if chunks (apply #'concat (nreverse chunks)) str)))

;; Romacs: the rows are as wide as the layer's candidate window.
(defun romacs-complete--window-width ()
  "The width of the window showing the candidates, in columns."
  (let ((frame (romacs-complete--frame)))
    (window-width (frame-root-window frame))))

(defun romacs-complete--truncate-multiline (str max)
  "Truncate multiline STR to MAX."
  (let ((pos 0) (res ""))
    (while (and (< (length res) (* 2 max)) (string-match "\\(\\S-+\\)\\|\\s-+" str pos))
      (setq res (concat res (if (match-end 1) (match-string 0 str)
                              (if (string-search "\n" (match-string 0 str))
                                  (car romacs-complete-multiline) " ")))
            pos (match-end 0)))
    (truncate-string-to-width (string-trim res) max 0 nil (cdr romacs-complete-multiline))))

(defun romacs-complete--format-group-title (title cand)
  "Format group TITLE given the current CAND."
  ;; Copy candidate highlighting if title is a prefix of the candidate.
  (when (string-prefix-p title cand)
    (setq title (substring cand 0 (length title)))
    (romacs-complete--remove-face 0 (length title) 'completions-first-difference title))
  (setq title (substring title))
  (add-face-text-property 0 (length title) 'romacs-complete-group-title t title)
  (format (concat romacs-complete-group-format "\n") title))

(defun romacs-complete--format-count ()
  "Format the count string."
  (format (car romacs-complete-count-format)
          (format (cdr romacs-complete-count-format)
                  (cond ((>= romacs-complete--index 0) (1+ romacs-complete--index))
                        (romacs-complete--allow-prompt "*")
                        (t "!"))
                  romacs-complete--total)))

(defun romacs-complete--display-count ()
  "Update count overlay `romacs-complete--count-ov'."
  (move-overlay romacs-complete--count-ov (point-min) (point-min))
  (overlay-put romacs-complete--count-ov 'before-string
               (if romacs-complete-count-format
                   (propertize (romacs-complete--format-count) 'face 'romacs-complete-prompt)
                 "")))

(defun romacs-complete--prompt-selection ()
  "Highlight the prompt if selected."
  (let ((inhibit-modification-hooks t))
    (if (and (< romacs-complete--index 0) romacs-complete--allow-prompt)
        (add-face-text-property (minibuffer-prompt-end) (point-max) 'romacs-complete-current 'append)
      (romacs-complete--remove-face (minibuffer-prompt-end) (point-max) 'romacs-complete-current))))

(defun romacs-complete--format-candidate (cand prefix suffix index width)
  "Format CAND with PREFIX and SUFFIX at INDEX, fitting multiline text to WIDTH."
  (when (string-search "\n" cand)
    (setq cand (romacs-complete--truncate-multiline cand width)))
  (when (memq (romacs-complete--metadata-get 'category) '(file project-file))
    (setq cand (romacs-complete--dim-directory (copy-sequence cand))))
  (setq cand (romacs-complete--display-string (concat prefix cand suffix "\n")))
  (when (= index romacs-complete--index)
    (add-face-text-property 0 (length cand) 'romacs-complete-current 'append cand))
  cand)

(defun romacs-complete--arrange-candidates ()
  "Format visible candidates, keeping the selection among group titles."
  (romacs-complete--compute-scroll)
  (let* ((index romacs-complete--scroll)
         (group (and romacs-complete-group-format (romacs-complete--metadata-get 'group-function)))
         (visible (cl-loop repeat romacs-complete-count for c in (nthcdr index romacs-complete--candidates)
                           collect (romacs-complete--hilit c)))
         (curr-line 0) title lines)
    (pcase-dolist ((and cand `(,str . ,_)) (romacs-complete--affixate visible))
      (when-let* ((new-title (and group (funcall group str nil))))
        (unless (equal title new-title)
          (setq title new-title)
          (push (romacs-complete--format-group-title title str) lines))
        (setcar cand (funcall group str 'transform)))
      (when (= index romacs-complete--index)
        (setq curr-line (length lines)))
      (push (cons index cand) lines)
      (incf index))
    (let* ((extra (max 0 (- (length lines) romacs-complete-count)))
           (middle (/ (1- romacs-complete-count) 2))
           (above (min extra (max 0 (- curr-line middle)))))
      (setq lines (nthcdr above (nreverse (nthcdr (- extra above) lines)))
            romacs-complete--current-line (and (>= romacs-complete--index 0) (- curr-line above))))
    (let ((width (- (romacs-complete--window-width) 4)))
      (cl-loop for line on lines
               do (pcase (car line)
                    (`(,index ,cand ,prefix ,suffix)
                     (setcar line (romacs-complete--format-candidate cand prefix suffix index width))))))
    lines))

;; Romacs: the rows go into the layer's candidate buffer; vertico puts
;; them in an overlay of the minibuffer and grows its window.
(defun romacs-complete--display-candidates (lines)
  "Show LINES in the minibuffer's layer."
  (setq romacs-complete--lines lines)
  (let ((buffer (romacs-complete--candidates-buffer)))
    (with-current-buffer buffer
      (let ((inhibit-read-only t) (inhibit-modification-hooks t))
        (erase-buffer)
        (apply #'insert lines)
        (when lines (delete-char -1))
        (goto-char (point-min))))
    (romacs-complete--show buffer (length lines) romacs-complete--current-line)))

;;;; The minibuffer's layer (Romacs)

(defvar romacs-complete--layer nil "The child frame hosting the current prompt.")

(defun romacs-complete--candidates-buffer ()
  "The buffer showing the candidates of the current minibuffer depth."
  (let ((buffer (get-buffer-create (format " *romacs-complete-%d*" (max 1 (minibuffer-depth))))))
    (with-current-buffer buffer
      (setq-local truncate-lines t mode-line-format nil header-line-format nil
                  cursor-type nil cursor-in-non-selected-windows nil
                  ;; A truncated candidate ends in the layer's one-cell `›', not `$'.
                  buffer-display-table (romacs-layer-display-table)))
    buffer))

(defun romacs-complete--host (root)
  "Give top-level ROOT its own minibuffer layer, even before its first prompt."
  (unless (or (frame-parent root) (romacs--minibuffer-host root))
    (let* ((after-make-frame-functions nil)
           (frame (make-frame `((parent-frame . ,root) (romacs-popup-kind . palette)
                                (minibuffer . ,(minibuffer-window root)) (romacs-complete-host . t)
                                (visibility . nil) (romacs-layer-interaction . focusable)
                                ,@romacs-layer-frame-parameters)))
           (window (frame-root-window frame)))
      (set-window-buffer window (romacs-complete--candidates-buffer))
      (set-window-parameter window 'no-other-window t)
      (set-window-parameter window 'no-delete-other-windows t)
      (romacs--host-minibuffer frame))))

(defun romacs-complete--frame ()
  "The selected root's minibuffer layer, styled for the current prompt."
  (setq romacs-complete--layer
        (or (romacs--minibuffer-host) (romacs-complete--host (romacs-chrome-root-frame))))
  (romacs-complete--look romacs-complete--layer)
  romacs-complete--layer)

(defun romacs-complete--panel-width (room column)
  "The floating panel's text width in pixels, with ROOM pixels across the
frame and COLUMN-pixel characters: `romacs-complete-center-width' of the
room, at least 60 columns, never more than the room: a narrow frame or a
large font gets a panel as wide as the frame."
  (min room (max (* 60 column)
                 (min (- room (* 4 column))
                      (round (* romacs-complete-center-width room))))))

(defvar romacs-complete--prompt-width nil
  "The widest line of the shown prompt-only minibuffer, as painted, in
pixels; nil for a completion one (`romacs-complete--measure-prompt').")

(defvar romacs-complete--prompt-lines nil
  "Line count of the shown prompt-only minibuffer, or nil.")

(defvar romacs-complete--prompt-height nil
  "Minibuffer window pixel height last placed for a prompt-only layer, or nil.")

(defun romacs-complete--prompt-room (frame)
  "The widest FRAME's layer can be, in pixels: its root frame's text width
less the layer's borders."
  (- (frame-text-width (frame-parent frame)) (* 2 (or (frame-parameter frame 'child-frame-border-width) 0))))

(defun romacs-complete--measure-prompt (buffer column room)
  "The widest line of BUFFER's text (its prompt and input) as painted, in
pixels, COLUMN-pixel characters, at most ROOM: each line with its own
faces and display properties through `string-pixel-width', in BUFFER,
so a glyph the font draws wider than a cell and a face's height count;
its columns times COLUMN where the display cannot measure.  Only what
can matter is read, so an edit of a long input costs no more: a line is
read no further than ROOM's columns of characters, its end searched
for no further, and one longer than that counts as filling ROOM (a
small face's characters might still fit it: the layer then takes the
room rather than wrap them); no line is read once one has filled ROOM."
  (with-current-buffer buffer
    (save-excursion
      (goto-char (point-min))
      (let ((widest 0) (most (1+ (/ room (max 1 column)))))
        (while (and (not (eobp)) (< widest room))
          (let* ((start (point))
                 (limit (min (point-max) (+ start most)))
                 ;; The line's end, searched no further than LIMIT (past the
                 ;; prompt's field: the input is on the line too).
                 (end (if (search-forward "\n" limit t) (1- (point)) limit))
                 (cut (and (= end limit) (< limit (point-max)) (/= (char-after limit) ?\n))))
            (if cut
                (setq widest room)
              ;; The line with its faces, without the prompt's read-only and
              ;; field properties, which refuse its copy into the measuring
              ;; buffer.
              (let ((line (buffer-substring start end)))
                (remove-text-properties 0 (length line) '(read-only nil field nil front-sticky nil rear-nonsticky nil
                                                           inhibit-read-only nil cursor-intangible nil)
                                        line)
                (setq widest (max widest (or (and (fboundp 'string-pixel-width)
                                                  (ignore-errors (string-pixel-width line buffer)))
                                             (* column (string-width line))))))
              (goto-char (min (point-max) (1+ end))))))
        (min widest room)))))

(defun romacs-complete--prompt-only-p (buffer)
  "Whether BUFFER is a minibuffer with no completion of Romacs's: a
read-from-minibuffer menu (notmuch-jump, read-multiple-choice, y-or-n-p)."
  (and (buffer-live-p buffer) (not (local-variable-p 'romacs-complete--input buffer))))

(defun romacs-complete--prompt-clear-metrics ()
  "Reset cached prompt-only minibuffer geometry metrics."
  (setq romacs-complete--prompt-width nil
        romacs-complete--prompt-lines nil
        romacs-complete--prompt-height nil))

(defun romacs-complete--prompt-record (frame buffer &optional resize)
  "Record prompt metrics for BUFFER in FRAME and return whether they changed.
With RESIZE, let the visible minibuffer wrap before recording its height."
  (let* ((root (frame-parent frame))
         (width (and buffer
                     (romacs-complete--measure-prompt
                      buffer (frame-char-width root) (romacs-complete--prompt-room frame))))
         (lines (and buffer (with-current-buffer buffer (count-lines (point-min) (point-max)))))
         (resized (and resize (frame-visible-p frame) (romacs--resize-mini-window)))
         (height (and buffer (window-pixel-height (minibuffer-window root))))
         (changed (or resized
                      (not (equal width romacs-complete--prompt-width))
                      (not (equal lines romacs-complete--prompt-lines))
                      (not (equal height romacs-complete--prompt-height)))))
    (setq romacs-complete--prompt-width width
          romacs-complete--prompt-lines lines
          romacs-complete--prompt-height height)
    changed))

(defun romacs-complete--refit-panel (panel rows)
  "Place PANEL for ROWS candidates, refitting if the minibuffer height changes."
  (romacs-complete--place panel rows)
  (when (romacs--resize-mini-window)
    (romacs-complete--place panel rows)))

(defun romacs-complete--mode-line-top (root)
  "The top of the mode line of the window the minibuffer was entered
from, or the ROOT window a layer it was in is anchored to, in ROOT's
native pixels; or where a layer anchored at ROOT's bottom ends without
one (`romacs-chrome-bottom', the panel itself excepted)."
  (let ((window (romacs-layer-anchored-window (minibuffer-selected-window) root)))
    (if window
        (- (nth 3 (window-edges window nil nil t)) (window-mode-line-height window)
           (window-bottom-divider-width window))
      (romacs-chrome-bottom root romacs-complete--layer))))

(defun romacs-complete--panel-top (root tallest ch)
  "The panel's outer top in ROOT for `romacs-complete-position', the
panel TALLEST pixels at most (as tall as it is at `bottom'), with
CH-pixel lines."
  (let ((height (frame-text-height root)) (inset (frame-internal-border-width root)))
    (pcase romacs-complete-position
      ('center (+ inset (/ (- height tallest) 2)))
      ('bottom (- (romacs-complete--mode-line-top root) ch tallest))
      ;; Below the top row's pane headers (`romacs-chrome-top') by a line.
      (_ (max (+ (romacs-chrome-top root) ch) (+ inset (max (* 2 ch) (round (* 0.11 height)))))))))

(defun romacs-complete--rows ()
  "Most candidate rows the panel shows: `romacs-complete-count', fewer
at `bottom' where the panel would otherwise reach the mode line it ends
above, but at least one."
  (if (not (eq romacs-complete-position 'bottom))
      romacs-complete-count
    (let* ((frame (romacs-complete--frame)) (root (frame-parent frame))
           (ch (frame-char-height root))
           (room (- (romacs-complete--mode-line-top root) ch
                    (window-pixel-height (minibuffer-window root))
                    (* 2 (or (frame-parameter frame 'child-frame-border-width) 0)))))
      (max 1 (min romacs-complete-count (/ room ch))))))

(defun romacs-complete--anchor-rows (rows)
  "The candidate rows the panel is placed for when it shows ROWS: the
most it shows (`romacs-complete--rows'), so its input stays put, but
ROWS at `bottom', where its bottom edge stays put instead."
  (if (eq romacs-complete-position 'bottom) rows (romacs-complete--rows)))

(defun romacs-complete--window-placement (frame rows)
  "FRAME's (LEFT TOP WIDTH HEIGHT) for `window' with ROWS candidate rows, or
nil: its input over the header line (else top line) of the root window
the minibuffer was entered from, or a layer it was in is anchored to,
its bottom on that line's, as wide as the window; the candidates below."
  (let* ((root (frame-parent frame)) (window (romacs-layer-anchored-window (minibuffer-selected-window) root)))
    (when window
      (pcase-let* ((border (or (frame-parameter frame 'child-frame-border-width) 0))
                   (`(,left ,top . ,_) (window-edges window nil nil t))
                   (line (max (window-header-line-height window) (frame-char-height root)))
                   (mini (window-pixel-height (minibuffer-window root))))
        (list left
              (- (+ top (window-tab-line-height window) line) mini (* 2 border))
              (max (frame-char-width root) (- (window-pixel-width window) (* 2 border)))
              (+ (* rows (frame-char-height root)) mini))))))

(defun romacs-complete--placement (frame rows)
  "Where FRAME goes with ROWS candidate rows below the minibuffer
window: (LEFT TOP WIDTH HEIGHT) in pixels, the outer position in the
root frame and the text size.  It is placed for
`romacs-complete--anchor-rows': at its tallest, so it grows downward and
its input stays put, but at `bottom' as tall as it is, so it grows
upward from the mode line."
  (let* ((root (frame-parent frame))
         (border (or (frame-parameter frame 'child-frame-border-width) 0))
         (ch (frame-char-height root)) (cw (frame-char-width root))
         (mini (window-pixel-height (minibuffer-window root)))
         (room (- (frame-text-width root) (* 2 border)))
         (normal (romacs-complete--panel-width room cw))
         ;; A prompt with no candidates under it (read-from-minibuffer's
         ;; menus: notmuch-jump, read-multiple-choice, a long y-or-n-p) was
         ;; laid out for a minibuffer as wide as the frame, as GNU's is: the
         ;; layer widens to its widest line, two columns spare (the
         ;; continuation glyph's and the cursor's), up to the room.
         (prompt (and (= rows 0) romacs-complete--prompt-width))
         (width (if (and prompt (> (+ prompt (* 2 cw)) normal)) (min room (+ prompt (* 2 cw))) normal))
         (tallest (+ (* (romacs-complete--anchor-rows rows) ch) mini (* 2 border))))
    ;; Centred on the frame: child frames are placed from its native
    ;; origin, outside the internal border round the windows.
    (list (/ (- (frame-native-width root) width (* 2 border)) 2)
          (max 0 (romacs-complete--panel-top root tallest ch))
          width (+ (* rows ch) mini))))

(defvar romacs-complete--looks nil
  "The frame and glass setting the layer's look was last made for.")

(defun romacs-complete--look (frame)
  "Make FRAME glass (`romacs-layer-glass'), else GNU's square border,
when the setting changed."
  (let ((look (list frame romacs-layer-glass)))
    (unless (equal look romacs-complete--looks)
      (setq romacs-complete--looks look)
      (modify-frame-parameters frame (romacs-layer-glass-parameters romacs-layer-glass)))))

(defun romacs-complete--fit (placement border frame-width frame-height)
  "PLACEMENT, (LEFT TOP WIDTH HEIGHT) with BORDER round it, moved and cut
to lie inside a FRAME-WIDTH by FRAME-HEIGHT parent: a child frame out
of its parent is not drawn."
  (pcase-let* ((`(,left ,top ,width ,height) placement)
               (width (max 1 (min width (- frame-width (* 2 border)))))
               (height (max 1 (min height (- frame-height (* 2 border))))))
    (list (max 0 (min left (- frame-width width (* 2 border))))
          (max 0 (min top (- frame-height height (* 2 border))))
          width height)))

(defun romacs-complete--place (frame rows)
  "Move and size FRAME for ROWS candidate rows (`romacs-complete--placement')."
  (pcase-let ((`(,left ,top ,width ,height)
               (romacs-complete--fit
                (or (and (eq romacs-complete-position 'window) (romacs-complete--window-placement frame rows))
                    (romacs-complete--placement frame rows))
                (or (frame-parameter frame 'child-frame-border-width) 0)
                (frame-native-width (frame-parent frame))
                (frame-native-height (frame-parent frame)))))
    (unless (equal (frame-position frame) (cons left top))
      (set-frame-position frame left top))
    (unless (and (= (frame-text-width frame) width) (= (frame-text-height frame) height))
      (set-frame-size frame width height t))))

(defun romacs-complete--show (buffer rows &optional selection)
  "Show the minibuffer's layer with BUFFER's ROWS candidate rows, SELECTION
the current one's, running `romacs-floater-show-functions' when shown anew."
  (let* ((frame (romacs-complete--frame))
         (window (frame-root-window frame)))
    (unless (eq (frame-parameter frame 'romacs-layer-selection) selection)
      (set-frame-parameter frame 'romacs-layer-selection selection))
    (unless (eq (window-buffer window) buffer) (set-window-buffer window buffer))
    (romacs-complete--refit-panel frame rows)
    (set-window-start window (with-current-buffer buffer (point-min)))
    (unless (frame-visible-p frame)
      (make-frame-visible frame) (run-hook-with-args 'romacs-floater-show-functions frame 'palette))))

(defvar romacs-complete--preview-state nil
  "The selection last considered for preview, and where it would fit.")

(defconst romacs-complete--preview-buffer " *romacs-complete-preview*")

(defun romacs-complete--preview-placement (panel)
  "The image card's (ANCHOR COLUMNS LINES) beside PANEL, if it fits."
  (let* ((root (frame-parent panel))
         (cw (frame-char-width root))
         (ch (frame-char-height root))
         (position (frame-position panel))
         (left (+ (car position) (frame-pixel-width panel) 12))
         (top (cdr position))
         (padding (* 2 (alist-get 'child-frame-border-width
                                 (romacs-layer-glass-parameters romacs-layer-glass nil
                                    (plist-get (alist-get 'card romacs-popup-look) :padding)))))
         (right (- (frame-native-width root) (frame-internal-border-width root)))
         (columns (min 40 (/ (- right left padding) cw)))
         (lines (min 14 (/ (- (romacs-chrome-bottom root panel) top padding) ch))))
    (when (and (>= columns 16) (>= lines 4))
      (list (cons left top) columns lines))))

(defun romacs-complete--preview-image (file root columns lines)
  "Make a preview of local FILE within COLUMNS and LINES of ROOT."
  (ignore-error file-error
    (when-let* ((type (image-supported-file-p file))
                ((file-regular-p file))
                ((file-readable-p file)))
      (create-image file type nil :scale 1
                    :max-width (* (1- columns) (frame-char-width root))
                    :max-height (* lines (frame-char-height root))))))

(defun romacs-complete--preview-draw (image placement)
  "Show IMAGE at PLACEMENT, or clear the card when IMAGE is nil."
  (when-let* ((buffer (if image (get-buffer-create romacs-complete--preview-buffer)
                       (get-buffer romacs-complete--preview-buffer))))
    (with-current-buffer buffer
      (setq-local truncate-lines t mode-line-format nil cursor-type nil)
      (erase-buffer)
      (when image (insert-image image " ") (goto-char (point-min))))
    (if image
        (pcase-let ((`(,anchor ,columns ,lines) placement))
          (romacs-popup-show 'card buffer :anchor anchor :columns columns :lines lines))
      (romacs-popup-hide buffer))))

(defun romacs-complete--preview-clear ()
  "Clear the preview as its minibuffer is left or suspended."
  (when romacs-complete--preview-state
    (setq romacs-complete--preview-state nil)
    (romacs-complete--preview-draw nil nil)))

(defun romacs-complete--preview-file (category)
  "Resolve the current local candidate for CATEGORY, or nil."
  (when (and (memq category '(file project-file)) (not (file-remote-p default-directory)))
    (let* ((candidate (romacs-complete--candidate))
           (name (if (eq category 'file)
                     (ignore-errors (substitute-in-file-name candidate))
                   candidate)))
      (when (and name (not (file-remote-p name))) (expand-file-name name)))))

(defun romacs-complete--preview ()
  "Show the current file candidate beside the panel, if it is an image."
  (if-let* ((romacs-complete--file-preview)
            (panel romacs-complete--layer)
            (root (frame-parent panel))
            (file (romacs-complete--preview-file (romacs-complete--metadata-get 'category)))
            (placement (romacs-complete--preview-placement panel)))
      (let ((state (list root file placement)))
        (unless (equal state romacs-complete--preview-state)
          (romacs-complete--preview-draw
           (romacs-complete--preview-image file root (nth 1 placement) (nth 2 placement))
           placement)
          (setq romacs-complete--preview-state state)))
    (romacs-complete--preview-clear)))

(defun romacs-complete--preview-resize (frame)
  "Refit the active prompt panel and any file preview when FRAME resizes."
  (when-let* ((panel romacs-complete--layer)
              ((frame-live-p panel))
              ((frame-visible-p panel))
              ((eq frame (frame-parent panel)))
              (mini (active-minibuffer-window)))
    (with-current-buffer (window-buffer mini)
      (cond
       ((romacs-complete--prompt-only-p (current-buffer))
        (when (or (eq romacs-complete-position 'bottom)
                  romacs-complete--prompt-width)
          (romacs-complete--prompt-record panel (current-buffer))
          (romacs-complete--refit-panel panel 0)
          (setq romacs-complete--prompt-height
                (window-pixel-height (minibuffer-window frame)))))
       ((or romacs-complete--file-preview
            (eq romacs-complete-position 'bottom))
        (let ((rows (min (length romacs-complete--lines) (romacs-complete--rows))))
          (romacs-complete--refit-panel panel rows))
        (when romacs-complete--file-preview
          (romacs-complete--preview)))))))

(provide 'romacs-complete-panel)
;;; romacs-complete-panel.el ends here
