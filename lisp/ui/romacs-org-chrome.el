;;; romacs-org-chrome.el --- Architectural headings, blocks, and GPU motion for Org  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Org heading markers, fold badges, block rails, and prose styling.
;; GPU motion lives in `romacs-org-motion'.

;;; Code:

(require 'cl-lib)
(require 'face-remap)
(require 'org-macs)
(require 'romacs-ui)
(require 'romacs-ui-faces)
(require 'romacs-org-motion)

(declare-function org-entry-is-done-p "org" ())
(declare-function romacs-color-from-oklab "crates/romacs-vm/src/prims/colour.rs" (lab))
(declare-function romacs-color--oklch "crates/romacs-vm/src/prims/colour.rs" (l chroma hue))
(declare-function romacs-color-oklab "crates/romacs-vm/src/prims/colour.rs" (hex))

(defgroup romacs-org-chrome nil
  "Architectural headings, blocks, and GPU motion for Org."
  :group 'org-modern :group 'romacs-ui)

(defcustom romacs-org-chrome-title t
  "Style the `#+title:' keyword as a muted metadata label."
  :type 'boolean :group 'romacs-org-chrome)
(defcustom romacs-org-chrome-headings t
  "Style Org headings with GPU geometric nodes and level-1 trailing rules."
  :type 'boolean :group 'romacs-org-chrome)
(defcustom romacs-org-chrome-blocks t
  "Style Org quote, callout, and source blocks with continuous GPU rails."
  :type 'boolean :group 'romacs-org-chrome)
(defcustom romacs-org-chrome-motion t
  "Enable subtle GPU motion in Org buffers (entry beacon, unfold/done flashes)."
  :type 'boolean :group 'romacs-org-chrome)
(defcustom romacs-org-chrome-study-polish t
  "Enable dimmed emphasis markers, done-item dimming, and prose arrows."
  :type 'boolean :group 'romacs-org-chrome)
(defcustom romacs-org-chrome-beacon-settle-seconds 4.4
  "Seconds the active-section GPU beacon breathes before settling to a haloed orb.
Nil keeps it breathing while the buffer has focus."
  :type '(choice (const :tag "Continuous while focused" nil) number) :group 'romacs-org-chrome)

;;;; Faces

(defface romacs-org-chrome-arrow '((t :inherit romacs-ui-rule-label))
  "Prettified directional pathway arrow in Org prose.")
(defface romacs-org-chrome-done-item '((t :inherit romacs-ui-muted))
  "Dimmed text face for checked `[X]' Org checklist items.")
(defface romacs-org-chrome-emphasis-marker
  '((t :inherit romacs-ui-muted :weight normal :slant normal :underline nil :strike-through nil))
  "Dimmed delimiter face for Org emphasis markers.")
(defface romacs-org-chrome-fold-badge '((t :inherit romacs-ui-pill-muted :height 0.83 :weight normal))
  "Compact soft pill showing hidden line count on a folded heading.")
(defface romacs-org-chrome-callout-info '((t :inherit romacs-ui-callout-info :extend t))
  "Calm tinted band for Org note and info callout blocks.")
(defface romacs-org-chrome-meta-label '((t :inherit romacs-ui-kv-label :weight normal))
  "Uniform dimmed chrome label face for Org metadata keywords and block headers.")
(defface romacs-org-chrome-src-band '((t :inherit romacs-ui-pill :extend t))
  "Subtle lifted surface for Org source and example blocks.")
(defface romacs-org-chrome-beacon '((t :inherit romacs-ui-accent))
  "Colour of the active Org section's breathing GPU beacon.")

(defun romacs-org-chrome--callout-tint (bg fg hue)
  "Calm callout tint off BG in HUE keeping FG legible, softer on light themes."
  (pcase-let* ((`(,l . ,_) (romacs-color-oklab bg))
               (light (> l 0.5))
               (step (if light -0.026 (max 0.042 (- 0.19 l))))
               (chroma (if light 0.015 0.026))
               (rad (* (or hue 210) (/ float-pi 180)))
               (floor (min 7.0 (* 0.85 (romacs-color-contrast fg bg))))
               (tint nil))
    (while (progn (setq tint (romacs-color-from-oklab
                              (romacs-color--oklch (+ l step) chroma rad)))
                  (and (< (romacs-color-contrast fg tint) floor) (> (abs step) 0.006)))
      (setq step (* step 0.8)))
    tint))

(defun romacs-org-chrome--surface-band (bg fg)
  "Derive a subtle theme-undertone block surface off BG keeping FG legible."
  (let* ((l (car (romacs-color-oklab bg)))
         (dark (< l 0.5))
         (frac (if dark 0.065 0.055))
         (tint (romacs-color-mix bg fg frac)))
    (when dark
      (while (and (< (car (romacs-color-oklab tint)) 0.18) (< frac 0.25))
        (setq frac (+ frac 0.015) tint (romacs-color-mix bg fg frac))))
    tint))

(defun romacs-org-chrome--refresh-faces (&rest _)
  "Derive block bands, done-item dim, emphasis marker, and beacon faces from theme."
  (when-let* ((colours (romacs-ui-faces-colours))
              (bg (plist-get colours :bg))
              (fg (plist-get colours :fg)))
    (let* ((band (romacs-org-chrome--surface-band bg fg))
           (info-hue (romacs-ui-faces--hue (romacs-color-hex (face-foreground 'romacs-ui-info nil t))))
           (info-band (romacs-org-chrome--callout-tint bg fg info-hue))
           (done-fg (romacs-ui-faces--on (romacs-color-mix fg bg 0.50) (list bg) 2.8))
           (marker-fg (romacs-ui-faces--on (romacs-color-mix fg bg 0.55) (list bg band) 2.6))
           (label-fg (romacs-ui-faces--on (romacs-color-mix fg bg 0.45) (list bg band) 3.8)))
      (romacs-faces-derive 'romacs-org-chrome-src-band `(:background ,band :extend t))
      (romacs-faces-derive 'romacs-org-chrome-callout-info `(:background ,info-band :extend t))
      (romacs-faces-derive 'romacs-org-chrome-done-item `(:foreground ,done-fg))
      (romacs-faces-derive 'romacs-org-chrome-emphasis-marker
                          `(:foreground ,marker-fg :weight normal :slant normal :underline nil :strike-through nil))
      (romacs-faces-derive 'romacs-org-chrome-meta-label `(:foreground ,label-fg :weight normal))))
  (let ((pill-spec '((t :inherit romacs-ui-pill-muted :height 0.83 :weight normal))))
    (unless (equal pill-spec (get 'romacs-org-chrome-fold-badge 'face-defface-spec))
      (face-spec-set 'romacs-org-chrome-fold-badge pill-spec 'face-defface-spec)))
  (let* ((lead (and (facep 'romacs-org-modern-level-1)
                    (not (equal (get 'romacs-org-modern-level-1 'face-defface-spec) '((t))))))
         (target (if (or lead (not (facep 'org-level-1))) 'romacs-ui-accent 'org-level-1))
         (spec `((t :inherit ,target))))
    (unless (equal spec (get 'romacs-org-chrome-beacon 'face-defface-spec))
      (face-spec-set 'romacs-org-chrome-beacon spec 'face-defface-spec))))

(add-hook 'romacs-chrome-faces-functions #'romacs-org-chrome--refresh-faces)
(with-eval-after-load 'org-faces (romacs-org-chrome--refresh-faces))
(romacs-org-chrome--refresh-faces)

(defun romacs-org-chrome--override-colour-p (face)
  "Return non-nil when FACE's spec sets `:inherit' or `:foreground'."
  (when-let* ((spec (and (facep face) (cdar (get face 'face-defface-spec)))))
    (or (plist-get spec :inherit) (plist-get spec :foreground))))

(defun romacs-org-chrome--level-face (level)
  "Heading face symbol for Org outline LEVEL (1-based)."
  (cond
   ((and (= level 1) (romacs-org-chrome--override-colour-p 'romacs-org-modern-level-1)) 'romacs-org-modern-level-1)
   ((and (= level 2) (romacs-org-chrome--override-colour-p 'romacs-org-modern-level-2)) 'romacs-org-modern-level-2)
   (t (let ((sym (intern (format "org-level-%d" (1+ (mod (1- level) 8))))))
        (if (facep sym) sym 'romacs-ui-accent)))))

;;;; Pure heading marker and trailing rule builders

(defun romacs-org-chrome--tree-node (kind face width step)
  "GPU SDF node display spec of KIND (`filled', `ring', `match') in FACE."
  (list 'tree :width width :step step :lane 0 :node kind :node-face face))

(defun romacs-org-chrome-heading-marker (level folded active _motion)
  "Return fallback propertized marker string for LEVEL, FOLDED, and ACTIVE."
  (let ((face (romacs-org-chrome--level-face level)))
    (pcase level
      (1 (propertize (cond (folded "○ ") (active "◉ ") (t "● ")) 'face face))
      (2 (propertize (if folded "◇ " "◆ ") 'face face))
      (3 (propertize (if folded "▫ " "▪ ") 'face face))
      (_ (propertize "· " 'face face)))))

;;;; Heading overlays & active section tracking

(defvar-local romacs-org-chrome--title-overlays nil "Overlays styling `#+title:' masthead.")
(defvar-local romacs-org-chrome--heading-overlays nil "Legacy heading list kept empty; cleared by range.")
(defvar-local romacs-org-chrome--reveal-range nil "List (BEG END INVISIBLE) of revealed emphasis markers.")
(defvar-local romacs-org-chrome--active-l1 nil "Marker at active level-1 heading start, or nil.")
(defvar-local romacs-org-chrome--active-l1-end nil "Marker at next level-1 heading after cached section.")
(defvar-local romacs-org-chrome--revealed-cap nil "Block fence revealed at point, or nil.")
(defvar-local romacs-org-chrome--beacon-settled nil "Non-nil once active section's entry beacon settled.")
(defvar-local romacs-org-chrome--refresh-timer nil "Idle timer coalescing chrome refreshes after edits.")
(defvar-local romacs-org-chrome--saved-ellipsis nil "Saved `buffer-display-table' slot 4 value.")
(defvar-local romacs-org-chrome--meta-remap nil "Face-remap cookie for `org-document-info-keyword'.")

(defun romacs-org-chrome--subtree-end (bol level)
  "Return end position of the Org subtree starting at BOL with LEVEL."
  (save-excursion
    (goto-char bol) (end-of-line)
    (if (re-search-forward (format "^\\*\\{1,%d\\} " level) nil t) (match-beginning 0) (point-max))))

(defun romacs-org-chrome--hidden-line-count (heading-bol &optional level)
  "Count lines hidden under the folded heading at HEADING-BOL of LEVEL."
  (save-excursion
    (goto-char heading-bol)
    (let ((lvl (or level (and (looking-at "^\\(\\*+\\) ") (- (match-end 1) (match-beginning 1))) 1)))
      (max 0 (1- (count-lines heading-bol (romacs-org-chrome--subtree-end heading-bol lvl)))))))

(defun romacs-org-chrome--overlay (beg end kind priority &rest props)
  "Evaporating chrome overlay of KIND over BEG..END at PRIORITY with PROPS."
  (romacs-org-chrome--decorate (make-overlay beg end nil t) kind priority props))

(defun romacs-org-chrome--decorate (ov kind priority props)
  "Set chrome properties on OV and return it."
  (overlay-put ov 'romacs-org-chrome kind) (overlay-put ov 'evaporate t) (overlay-put ov 'priority priority)
  (while props (overlay-put ov (pop props) (pop props)))
  ov)

(defun romacs-org-chrome--l1-section ()
  "Return (BOL . END) of the level-1 section around point.
BOL is nil before the first level-1 heading; END is the next one's start."
  (save-excursion
    (beginning-of-line)
    (let ((bol (if (looking-at-p "\\* ") (point) (and (re-search-backward "^\\* " nil t) (point)))))
      (end-of-line)
      (cons bol (if (re-search-forward "^\\* " nil t) (match-beginning 0) (point-max))))))

(defun romacs-org-chrome--l1-at-p (pos)
  "Non-nil when a level-1 heading starts at POS."
  (and (or (= pos (point-min)) (eq (char-before pos) ?\n))
       (eq (char-after pos) ?*) (eq (char-after (1+ pos)) ?\s)))

(defun romacs-org-chrome--in-active-l1-p ()
  "Non-nil when point is still in the cached level-1 section: O(1), no search."
  (when-let* ((end romacs-org-chrome--active-l1-end) (beg (or romacs-org-chrome--active-l1 (point-min))))
    (and (marker-buffer end) (<= beg (point)) (or (< (point) end) (= end (point-max)))
         (or (not romacs-org-chrome--active-l1) (romacs-org-chrome--l1-at-p beg))
         (or (= end (point-max)) (romacs-org-chrome--l1-at-p end)))))

(defun romacs-org-chrome--cache-active-l1 (section)
  "Cache SECTION, (BOL . END) from `romacs-org-chrome--l1-section'; nil forgets."
  (when romacs-org-chrome--active-l1 (set-marker romacs-org-chrome--active-l1 nil))
  (when romacs-org-chrome--active-l1-end (set-marker romacs-org-chrome--active-l1-end nil))
  (setq romacs-org-chrome--active-l1 (and (car section) (copy-marker (car section) t))
        romacs-org-chrome--active-l1-end (and section (copy-marker (cdr section) t))))

(defun romacs-org-chrome--folded-last-base (pos eol)
  "Visible display string of the last character POS..EOL before a fold."
  (let ((prev-disp (get-text-property pos 'display)) (ch (char-after pos)))
    (cond ((stringp prev-disp) (copy-sequence prev-disp))
          ;; Trailing colon of Org `:tags:' becomes a space under org-modern.
          ((and (eq ch ?:) (save-excursion (goto-char pos) (looking-back ":[[:alnum:]_@#%]+:" (line-beginning-position)))) " ")
          ;; Leave unpropertized so it inherits the heading's face once (no double height).
          (t (buffer-substring-no-properties pos eol)))))

(defun romacs-org-chrome--style-folded-tail (eol _level hidden-lines)
  "Attach a compact folded line-count pill before Org's fold boundary at EOL."
  (when (and hidden-lines (> hidden-lines 0))
    (let* ((pos (1- eol)) (base (romacs-org-chrome--folded-last-base pos eol))
           (badge (concat "  " (propertize (format " +%d lines " hidden-lines) 'face 'romacs-org-chrome-fold-badge))))
      (romacs-org-chrome--overlay pos eol 'heading 15 'display (concat base badge)))))

(defun romacs-org-chrome--space-overlay (beg end width-px)
  "Create a heading spacer overlay covering BEG..END of WIDTH-PX pixels."
  (romacs-org-chrome--overlay beg end 'heading 12 'display (list 'space :width (list width-px))))

(defun romacs-org-chrome--apply-heading-marker (bol stars-end level folded active)
  "Apply a fixed-slot GPU SDF node so all heading titles share one left x."
  (let* ((face (romacs-org-chrome--level-face level)) (graphic (display-graphic-p))
         (star-only (max (1+ bol) (1- stars-end)))
         (ov (romacs-org-chrome--overlay bol (if (and graphic (<= level 3)) star-only stars-end) 'heading 12)))
    (if (not (and graphic (<= level 3)))
        (overlay-put ov 'display (romacs-org-chrome-heading-marker level folded active nil))
      (overlay-put ov 'display
                   (pcase level
                     (1 (romacs-org-chrome--tree-node (cond (folded 'ring) (active 'match) (t 'filled)) face 20 (if folded 16 14)))
                     (2 (romacs-org-chrome--tree-node 'ring face 18 7))
                     (_ (romacs-org-chrome--tree-node (if folded 'ring 'filled) face 16 6))))
      (when (> level 1) (overlay-put ov 'before-string (propertize " " 'display `(space :width (,(* 2 (1- level)))))))
      (romacs-org-chrome--space-overlay star-only stars-end 10))))

(defun romacs-org-chrome--apply-beacon-slot (bol stars-end)
  "Start the live beacon at BOL, its star slot on the 30px axis of static markers."
  (let ((star-only (max (1+ bol) (1- stars-end))))
    (romacs-org-chrome--overlay bol star-only 'heading 12 'before-string (propertize " " 'display '(space :width (3))))
    (romacs-org-chrome--space-overlay star-only stars-end 14)
    (romacs-org-chrome--start-beacon bol)))

(defun romacs-org-chrome--start-beacon (bol)
  "Start the active-section GPU beacon at BOL and settle it after timeout."
  (romacs-org-motion-start-beacon
   bol 'romacs-org-chrome-beacon romacs-org-chrome-beacon-settle-seconds
   (lambda (m)
     (and (marker-buffer m) (buffer-local-value 'romacs-org-chrome-mode (marker-buffer m))
          (eq (marker-position m) (and romacs-org-chrome--active-l1 (marker-position romacs-org-chrome--active-l1)))))
   (lambda (pos)
     (when (and romacs-org-chrome-mode romacs-org-chrome--active-l1 (eql (marker-position romacs-org-chrome--active-l1) pos))
       (setq romacs-org-chrome--beacon-settled t) (romacs-org-motion-stop-beacon)
       (org-with-wide-buffer (romacs-org-chrome--refresh-heading-at pos pos))))))

(defun romacs-org-chrome--style-heading (bol stars-end eol level active-bol &optional defer-tail)
  "Apply marker overlay to a heading; return non-nil when folded.
When DEFER-TAIL is nil, also attach the folded line-count pill immediately."
  (let* ((folded (and (< eol (point-max)) (org-invisible-p eol)))
         (active (and (= level 1) active-bol (= bol active-bol)))
         (live-beacon (and active (not folded) (romacs-org-motion-active-p romacs-org-chrome-motion)
                           (not romacs-org-chrome--beacon-settled) (display-graphic-p))))
    (if live-beacon (romacs-org-chrome--apply-beacon-slot bol stars-end)
      (romacs-org-chrome--apply-heading-marker bol stars-end level folded active))
    (when (and folded (not defer-tail) (> eol stars-end))
      (romacs-org-chrome--style-folded-tail eol level (romacs-org-chrome--hidden-line-count bol level)))
    folded))

(defun romacs-org-chrome--clear-headings ()
  "Remove all heading overlays and stop any heading beacon."
  (romacs-org-motion-stop-beacon)
  (org-with-wide-buffer (remove-overlays (point-min) (point-max) 'romacs-org-chrome 'heading)))

(defun romacs-org-chrome--pop-folded (stack level line)
  "Pop folded headings in STACK closed by LEVEL at LINE and attach pills."
  (while (and stack (or (null level) (>= (nth 1 (car stack)) level)))
    (pcase-let ((`(,eol ,lvl ,start-line) (pop stack)))
      (romacs-org-chrome--style-folded-tail eol lvl (max 0 (- line start-line 1)))))
  stack)

(defun romacs-org-chrome--refresh-heading-at (pos active-bol)
  "Rebuild chrome overlays for the single heading line at POS with ACTIVE-BOL."
  (when (and pos (<= (point-min) pos) (< pos (point-max)))
    (save-excursion
      (goto-char pos)
      (let ((bol (line-beginning-position)) (eol (line-end-position)))
        (remove-overlays bol eol 'romacs-org-chrome 'heading)
        (goto-char bol)
        (when (looking-at "^\\(\\*+\\) ")
          (romacs-org-chrome--style-heading bol (match-end 0) eol (- (match-end 1) (match-beginning 1)) active-bol))))))

(defun romacs-org-chrome--refresh-headings-in (beg end active-bol)
  "Rebuild heading chrome overlays in BEG..END in one O(N) monotonic-stack pass."
  (remove-overlays beg end 'romacs-org-chrome 'heading)
  (save-excursion
    (goto-char beg)
    (let ((last-pos beg) (line 0) (stack nil))
      (while (re-search-forward "^\\(\\*+\\) " end t)
        (let* ((bol (match-beginning 0)) (stars-end (match-end 0))
               (eol (line-end-position)) (level (- (match-end 1) (match-beginning 1))))
          (setq line (+ line (count-lines last-pos bol)) last-pos bol
                stack (romacs-org-chrome--pop-folded stack level line))
          (when (and (romacs-org-chrome--style-heading bol stars-end eol level active-bol t) (> eol stars-end))
            (push (list eol level line) stack))))
      (when stack (romacs-org-chrome--pop-folded stack nil (+ line (count-lines last-pos end)))))))

(defun romacs-org-chrome--sync-active-l1 (section prev &optional extra-pos)
  "Switch active level-1 chrome from PREV to SECTION's start (plus EXTRA-POS)."
  (let ((new-bol (car section)))
    (romacs-org-motion-stop-beacon) (setq romacs-org-chrome--beacon-settled nil)
    (romacs-org-chrome--cache-active-l1 section)
    (org-with-wide-buffer
      (when (and prev (not (eql prev new-bol))) (romacs-org-chrome--refresh-heading-at prev new-bol))
      (when new-bol (romacs-org-chrome--refresh-heading-at new-bol new-bol))
      (when (and extra-pos (not (eql extra-pos prev)) (not (eql extra-pos new-bol)))
        (romacs-org-chrome--refresh-heading-at extra-pos new-bol)))))

(defun romacs-org-chrome-refresh-headings ()
  "Rebuild architectural heading overlays and active section marker."
  (romacs-org-chrome--clear-headings)
  (when romacs-org-chrome-headings
    (romacs-org-chrome--cache-active-l1 (romacs-org-chrome--l1-section))
    (let ((active-bol (and romacs-org-chrome--active-l1 (marker-position romacs-org-chrome--active-l1))))
      (org-with-wide-buffer (romacs-org-chrome--refresh-headings-in (point-min) (point-max) active-bol)))))

;;;; Document title masthead

(defun romacs-org-chrome--clear-title ()
  "Remove all `#+title:' masthead overlays in this buffer."
  (mapc #'delete-overlay romacs-org-chrome--title-overlays)
  (setq romacs-org-chrome--title-overlays nil))

(defun romacs-org-chrome-refresh-title (&optional shimmer)
  "Give `#+title:' the muted label `#+author:' and `#+date:' wear."
  (romacs-org-chrome--clear-title)
  (when romacs-org-chrome-title
    (org-with-wide-buffer
      (goto-char (point-min))
      (let ((case-fold-search t))
        (when (re-search-forward "^\\([ \t]*#\\+title:\\)[ \t]*\\(.*\\)$" (min (point-max) 2048) t)
          (push (romacs-org-chrome--overlay (match-beginning 0) (match-end 1) 'title 14
                                            'face 'romacs-org-chrome-meta-label)
                romacs-org-chrome--title-overlays)
          (when (and shimmer (< (match-beginning 2) (match-end 0)))
            (romacs-org-motion-flash-range
             (match-beginning 2) (match-end 0) romacs-org-chrome-motion 'romacs-ui-flash 280)))))))

;;;; Callout-style blocks
(defun romacs-org-chrome--block-faces (type)
  "Return (BAND-FACE . RAIL-FACE) for lowercase Org block TYPE."
  (pcase type
    ("quote" '(romacs-org-chrome-src-band . romacs-ui-rule-accent))
    ((or "note" "info" "tip") '(romacs-org-chrome-callout-info . romacs-ui-callout-rail-info))
    ((or "important" "warning" "caution") '(romacs-ui-callout-warning . romacs-ui-callout-rail-warning))
    ("danger" '(romacs-ui-callout-error . romacs-ui-callout-rail-error))
    (_ '(romacs-org-chrome-src-band . romacs-ui-rule))))

(defun romacs-org-chrome--rails (from to band)
  "Keep rails before new text inside BAND.  Only the opener follows insertions."
  (save-excursion
    (goto-char from)
    (let ((prefix (overlay-get band 'romacs-org-block-prefix)) (opener (overlay-start band)))
      (while (< (point) to)
        (romacs-org-chrome--decorate (make-overlay (point) (min to (1+ (line-end-position))) nil (= (point) opener))
                                     'block 7 (list 'before-string prefix 'wrap-prefix prefix))
        (forward-line 1)))))

(defun romacs-org-chrome--repair-rails (beg end)
  "Realign only the lines split or joined by an edit at BEG..END."
  (when-let* ((band (cl-find-if (lambda (o) (overlay-get o 'romacs-org-block-prefix)) (overlays-at beg))))
    (org-with-wide-buffer
      (goto-char beg)
      (let ((from (max (overlay-start band) (line-beginning-position)))
            (to (min (overlay-end band) (progn (goto-char end) (1+ (line-end-position))))))
        (dolist (ov (overlays-in from to))
          (when (eq (overlay-get ov 'before-string) (overlay-get band 'romacs-org-block-prefix)) (delete-overlay ov)))
        (romacs-org-chrome--rails from to band)))))

(defun romacs-org-chrome--plain-fence-p (beg end &optional end-type)
  "Whether BEG..END spans a plain quote opener or the closing line of END-TYPE."
  (let ((case-fold-search t)
        (re (if end-type (format "^[ \t]*#\\+end_%s[ \t]*$" (regexp-quote end-type)) "^#\\+begin_quote[ \t]*$")))
    (org-with-wide-buffer (goto-char beg) (and (= end (pos-eol)) (looking-at-p re)))))

(defun romacs-org-chrome--edit-cap (ov after &rest _)
  "Uncover a changed fence even when point never visited OV."
  (when (and after (overlay-buffer ov)
             (not (romacs-org-chrome--plain-fence-p (overlay-start ov) (overlay-end ov) (overlay-get ov 'romacs-org-end-type))))
    (delete-overlay ov) (romacs-org-chrome--refresh-later)))

(defun romacs-org-chrome--cap (ov label)
  "Show LABEL on OV until the fence is edited or visited."
  (dolist (prop '(romacs-org-cap display)) (overlay-put ov prop label))
  (dolist (prop '(modification-hooks insert-in-front-hooks insert-behind-hooks))
    (overlay-put ov prop '(romacs-org-chrome--edit-cap))))

(defun romacs-org-chrome--style-block (beg beg-eol end-bol end-eol type)
  "Style one Org block, keeping both fences editable at point."
  (pcase-let* ((`(,band . ,rail) (romacs-org-chrome--block-faces type))
               (prefix (concat (romacs-ui-rail rail) "  "))
               (to (min (point-max) (1+ end-eol))))
    (add-face-text-property 0 (length prefix) band t prefix)
    (romacs-org-chrome--rails beg to (romacs-org-chrome--overlay beg to 'block 7 'face band 'romacs-org-block-prefix prefix))
    (let ((header (romacs-org-chrome--overlay beg beg-eol 'block 9 'face 'romacs-org-chrome-meta-label)))
      (when (and (equal type "quote") (eq (bound-and-true-p org-modern-block-name) t)
                 (romacs-org-chrome--plain-fence-p beg beg-eol))
        (romacs-org-chrome--cap header (propertize "“" 'face 'romacs-ui-accent))))
    (when (romacs-org-chrome--plain-fence-p end-bol end-eol type)
      (romacs-org-chrome--cap (romacs-org-chrome--overlay end-bol end-eol 'block-end 11 'romacs-org-end-type type) " "))))

(defun romacs-org-chrome--update-block-caps ()
  "Reveal a decorated block fence while point is on its line."
  (let ((old romacs-org-chrome--revealed-cap)
        (cap (cl-find-if (lambda (ov) (overlay-get ov 'romacs-org-cap)) (overlays-in (pos-bol) (pos-eol)))))
    (unless (eq cap old)
      (when (and old (overlay-buffer old)) (overlay-put old 'display (overlay-get old 'romacs-org-cap)))
      (when cap (overlay-put cap 'display nil))
      (setq romacs-org-chrome--revealed-cap cap))))

(defun romacs-org-chrome--clear-blocks ()
  "Remove all block overlays in this buffer."
  (org-with-wide-buffer
    (remove-overlays (point-min) (point-max) 'romacs-org-chrome 'block)
    (remove-overlays (point-min) (point-max) 'romacs-org-chrome 'block-end))
  (setq romacs-org-chrome--revealed-cap nil))

(defun romacs-org-chrome--refresh-block-at (end-pos)
  "Rebuild chrome overlays for the single Org block ending at END-POS."
  (let ((case-fold-search t) defer)
    (org-with-wide-buffer
      (goto-char end-pos)
      (when (looking-at "^[ \t]*#\\+end_\\([^ \t\n]+\\).*$")
        (let ((end-bol (match-beginning 0)) (end-eol (match-end 0)) (type (downcase (match-string-no-properties 1))))
          (when (and (re-search-backward (format "^[ \t]*#\\+\\(begin\\|end\\)_%s\\b.*$" (regexp-quote type)) nil t)
                     (string-equal-ignore-case (match-string-no-properties 1) "begin"))
            (let ((beg (match-beginning 0)) (beg-eol (match-end 0)) (to (min (point-max) (1+ end-eol))))
              (if (cl-some (lambda (o) (and (overlay-get o 'romacs-org-block-prefix) (< (overlay-start o) beg)))
                           (overlays-at beg))
                  (setq defer t)
                (remove-overlays beg to 'romacs-org-chrome 'block)
                (remove-overlays beg to 'romacs-org-chrome 'block-end)
                (romacs-org-chrome--style-block beg beg-eol end-bol end-eol type)))))))
    (if defer (romacs-org-chrome-refresh-blocks) (romacs-org-chrome--update-block-caps))))

(defun romacs-org-chrome-refresh-blocks ()
  "Rebuild continuous-rail overlays for Org blocks in this buffer."
  (romacs-org-chrome--clear-blocks)
  (when romacs-org-chrome-blocks
    (org-with-wide-buffer
      (goto-char (point-min))
      (let ((case-fold-search t))
        (while (re-search-forward "^[ \t]*#\\+begin_\\([^ \t\n]+\\).*$" nil t)
          (let ((beg (match-beginning 0)) (beg-eol (match-end 0)) (type (downcase (match-string-no-properties 1))))
            (when (re-search-forward (format "^[ \t]*#\\+end_%s\\b.*$" (regexp-quote type)) nil t)
              (romacs-org-chrome--style-block beg beg-eol (match-beginning 0) (match-end 0) type))))))
    (romacs-org-chrome--update-block-caps)))

;;;; Study polish: dimmed emphasis markers, done-item dimming & pathway arrows

(defconst romacs-org-chrome--arrow-table
  '(("<->" . "↔") ("->" . "→") ("<-" . "←") ("=>" . "⇒"))
  "Prose pathway arrow replacements.")

(defconst romacs-org-chrome--polish-keywords
  `((romacs-org-chrome--dim-emphasis-markers)
    (,(regexp-opt (mapcar #'car romacs-org-chrome--arrow-table) t)
     (0 (romacs-org-chrome--fontify-arrow)))
    ("^[ \t]*[-+*0-9.)]+[ \t]+\\[X\\][ \t]+\\(.+\\)$"
     (1 'romacs-org-chrome-done-item prepend)))
  "Font-lock keywords for dimmed emphasis markers, prose arrows, and done items.")

(defun romacs-org-chrome--face-any-p (face targets)
  "Return non-nil if FACE mentions any face symbol in TARGETS."
  (cond ((symbolp face) (memq face targets))
        ((and (consp face) (keywordp (car face)))
         (romacs-org-chrome--face-any-p (plist-get face :inherit) targets))
        ((consp face) (cl-some (lambda (f) (romacs-org-chrome--face-any-p f targets)) face))))

(defun romacs-org-chrome--in-code-or-table-p (pos)
  "Return non-nil if POS is inside an Org table, src block, or code span."
  (or (save-excursion (goto-char pos) (beginning-of-line) (looking-at-p "^[ \t]*|"))
      (romacs-org-chrome--face-any-p
       (get-text-property pos 'face) '(org-block org-code org-verbatim org-meta-line org-table))))

(defun romacs-org-chrome--dim-emphasis-markers (limit)
  "Dim opening and closing delimiters of Org emphasis spans up to LIMIT."
  (let ((pos (point))
        (skip '(org-block org-block-begin-line org-block-end-line org-meta-line
                font-lock-comment-face org-document-title org-document-info)))
    (while (< pos limit)
      (let ((end (next-single-property-change pos 'org-emphasis nil limit)))
        (when (and (get-text-property pos 'org-emphasis)
                   (not (get-text-property pos 'src-block))
                   (not (romacs-org-chrome--face-any-p (get-text-property pos 'face) skip)))
          (when (or (= pos (point-min)) (not (get-text-property (1- pos) 'org-emphasis)))
            (font-lock-prepend-text-property pos (1+ pos) 'face 'romacs-org-chrome-emphasis-marker))
          (when (and (> end (1+ pos))
                     (or (= end (point-max)) (not (get-text-property end 'org-emphasis))))
            (font-lock-prepend-text-property (1- end) end 'face 'romacs-org-chrome-emphasis-marker)))
        (setq pos end))))
  nil)

(defun romacs-org-chrome--fontify-arrow ()
  "Apply typographic display glyph to a matched prose arrow."
  (let ((beg (match-beginning 0)) (end (match-end 0)))
    (unless (romacs-org-chrome--in-code-or-table-p beg)
      (when-let* ((glyph (cdr (assoc (match-string-no-properties 1) romacs-org-chrome--arrow-table))))
        (put-text-property beg end 'display (propertize glyph 'face 'romacs-org-chrome-arrow)))))
  nil)

(defun romacs-org-chrome--clear-reveal ()
  "Restore any emphasis markers currently revealed at point."
  (when-let* ((range romacs-org-chrome--reveal-range))
    (pcase-let ((`(,beg ,end ,inv) range))
      (when (and (marker-buffer beg) (marker-buffer end))
        (let ((b (marker-position beg)) (e (marker-position end)))
          (when (and (< b e) (<= e (point-max)))
            (with-silent-modifications
              (put-text-property b (min (1+ b) e) 'invisible inv)
              (put-text-property (max b (1- e)) e 'invisible inv)))))
      (set-marker beg nil) (set-marker end nil))
    (setq romacs-org-chrome--reveal-range nil)))

(defun romacs-org-chrome--emphasis-bounds (pos)
  "Return (BEG . END) of an Org emphasis span enclosing POS, or nil."
  (when-let* ((p (cond ((get-text-property pos 'org-emphasis) pos)
                       ((and (> pos (point-min)) (get-text-property (1- pos) 'org-emphasis)) (1- pos)))))
    (cons (if (or (= p (point-min)) (not (get-text-property (1- p) 'org-emphasis))) p
            (previous-single-property-change p 'org-emphasis nil (point-min)))
          (next-single-property-change p 'org-emphasis nil (point-max)))))

(defun romacs-org-chrome--on-emphasis-p ()
  "Non-nil when point touches Org emphasis, the only text that hides markers."
  (or (get-text-property (point) 'org-emphasis)
      (and (> (point) (point-min)) (get-text-property (1- (point)) 'org-emphasis))))

(defun romacs-org-chrome--update-reveal ()
  "Reveal hidden Org emphasis markers when point is inside an emphasis span."
  (let* ((bounds (and romacs-org-chrome-study-polish (bound-and-true-p org-hide-emphasis-markers)
                      (or romacs-org-chrome--reveal-range (romacs-org-chrome--on-emphasis-p))
                      (romacs-org-chrome--emphasis-bounds (point))))
         (prev (and romacs-org-chrome--reveal-range (marker-buffer (nth 0 romacs-org-chrome--reveal-range))
                    (cons (marker-position (nth 0 romacs-org-chrome--reveal-range))
                          (marker-position (nth 1 romacs-org-chrome--reveal-range))))))
    (unless (equal bounds prev)
      (romacs-org-chrome--clear-reveal)
      (when-let* ((b (car bounds)) (e (cdr bounds))
                  (inv (or (get-text-property b 'invisible) (get-text-property (1- e) 'invisible))))
        (with-silent-modifications
          (remove-text-properties b (min (1+ b) e) '(invisible nil))
          (remove-text-properties (max b (1- e)) e '(invisible nil)))
        (setq romacs-org-chrome--reveal-range (list (copy-marker b nil) (copy-marker e t) inv))))))

;;;; Lifecycle & hooks

(defun romacs-org-chrome--flash-heading (pos)
  "Flash the heading title text (before trailing tags) on the line at POS."
  (save-excursion
    (goto-char pos)
    (when (looking-at "^\\*+ +\\(.*?\\)\\(?:[ \t]+:[[:alnum:]_@#%:]+:\\)?[ \t]*$")
      (romacs-org-motion-flash-range (match-beginning 1) (match-end 1) romacs-org-chrome-motion 'romacs-ui-flash 520))))

(defun romacs-org-chrome--flash-block (end-pos)
  "Flash the body of the Org block ending at END-POS."
  (save-excursion
    (goto-char end-pos)
    (let ((case-fold-search t))
      (when (looking-at "^[ \t]*#\\+end_\\([^ \t\n]+\\)")
        (when (re-search-backward (format "^[ \t]*#\\+begin_%s\\b" (regexp-quote (match-string-no-properties 1))) nil t)
          (forward-line 1)
          (when (< (point) end-pos)
            (romacs-org-motion-flash-range (point) (1- end-pos) romacs-org-chrome-motion 'romacs-ui-flash 260)))))))

(defun romacs-org-chrome--flush-transition ()
  "Run any queued newline commit transition immediately in `post-command-hook'."
  (when-let* ((pending (romacs-org-motion-take-pending)))
    (pcase-let ((`(,kind . ,pos) pending))
      (pcase kind
        ('title (romacs-org-chrome-refresh-title t))
        ('heading
         (when romacs-org-chrome-headings
           (romacs-org-chrome--sync-active-l1
            (romacs-org-chrome--l1-section)
            (and romacs-org-chrome--active-l1 (marker-position romacs-org-chrome--active-l1)) pos))
         (romacs-org-chrome--flash-heading pos))
        ('block-end
         (when romacs-org-chrome-blocks (romacs-org-chrome--refresh-block-at pos))
         (romacs-org-chrome--flash-block pos))
        ('rule
         (romacs-org-motion-sweep-rule
          pos romacs-org-chrome-motion
          (lambda (m) (and (marker-buffer m) (buffer-local-value 'romacs-org-chrome-mode (marker-buffer m))))))))))

(defun romacs-org-chrome--on-cycle (state)
  "Refresh headings on `org-cycle-hook' and gently flash an unfolded heading."
  (when (and romacs-org-chrome-mode romacs-org-chrome-headings)
    (if (memq state '(folded children subtree))
        (let ((active-bol (and romacs-org-chrome--active-l1 (marker-position romacs-org-chrome--active-l1)))
              (bol (line-beginning-position)))
          (when (eql bol active-bol)
            (setq romacs-org-chrome--beacon-settled nil) (romacs-org-motion-stop-beacon))
          (org-with-wide-buffer
            (goto-char bol)
            (when (looking-at "^\\(\\*+\\) ")
              (if (eq state 'folded) (romacs-org-chrome--refresh-heading-at bol active-bol)
                (romacs-org-chrome--refresh-headings-in
                 bol (romacs-org-chrome--subtree-end bol (- (match-end 1) (match-beginning 1))) active-bol)))))
      (setq romacs-org-chrome--beacon-settled nil)
      (romacs-org-chrome-refresh-headings)))
  (when (and romacs-org-chrome-mode (memq state '(children subtree)))
    (romacs-org-motion-flash-line romacs-org-chrome-motion 'romacs-ui-flash 260)))

(defun romacs-org-chrome--on-todo-change ()
  "Give a subtle success flash when a heading transitions to DONE."
  (when (and romacs-org-chrome-mode (fboundp 'org-entry-is-done-p) (org-entry-is-done-p))
    (romacs-org-motion-flash-line romacs-org-chrome-motion 'romacs-ui-success 280)))

(defun romacs-org-chrome--on-checkbox ()
  "Give a subtle success flash when a checkbox on the current line is checked."
  (when (and romacs-org-chrome-mode
             (save-excursion (beginning-of-line) (looking-at-p "^[ \t]*[-+*0-9.)]+[ \t]+\\[X\\]")))
    (romacs-org-motion-flash-line romacs-org-chrome-motion 'romacs-ui-success 240)))

(defun romacs-org-chrome--post-command ()
  "Flush newline transitions, sync active beacon, and reveal markers at point."
  (romacs-org-chrome--flush-transition)
  (when (and romacs-org-chrome-headings (not (romacs-org-chrome--in-active-l1-p)))
    (let ((section (romacs-org-chrome--l1-section))
          (prev (and romacs-org-chrome--active-l1 (marker-position romacs-org-chrome--active-l1))))
      (if (eql (car section) prev) (romacs-org-chrome--cache-active-l1 section)
        (romacs-org-chrome--sync-active-l1 section prev))))
  (romacs-org-chrome--update-block-caps)
  (romacs-org-chrome--update-reveal))

(defun romacs-org-chrome--structural-change-p (beg end old-len)
  "Return non-nil if the edit BEG..END (replacing OLD-LEN chars) may affect
heading stars, fold lines, or block fences.  An edit that splits or joins
lines does so only beside a chrome overlay, where it inserts a heading or
`#+' line, or deleting a line's start: a newline typed in prose does not."
  (or (> old-len 1)
      (save-excursion
        (let ((lines (or (= old-len 1) (progn (goto-char beg) (search-forward "\n" end t))))
              (case-fold-search t))
          (goto-char beg)
          (beginning-of-line)
          (or (looking-at-p "^[ \t]*#\\+\\(?:begin\\|end\\)_")
              (and (looking-at "^\\([ \t]*#\\+title:\\)") (<= beg (match-end 1)))
              (and (looking-at "^\\(\\*+\\)[ \t]*") (<= beg (+ (match-end 0) 1)))
              (and lines
                   (or (and (= old-len 1) (= beg (point)))
                       (cl-some (lambda (ov) (overlay-get ov 'romacs-org-chrome))
                                (overlays-in (max (point-min) (1- beg)) (min (point-max) (1+ end))))
                       (and (zerop (forward-line 1)) (<= (point) end)
                            (re-search-forward "^\\(?:\\*\\|[ \t]*#\\+\\)"
                                               (save-excursion (goto-char end) (line-end-position)) t)))))))))

(defun romacs-org-chrome--refresh-later ()
  "Coalesce a full chrome refresh of this buffer into one idle timer."
  (when (timerp romacs-org-chrome--refresh-timer) (cancel-timer romacs-org-chrome--refresh-timer))
  (let ((buf (current-buffer)))
    (setq romacs-org-chrome--refresh-timer
          (run-with-idle-timer
           0.15 nil (lambda ()
                      (when (buffer-live-p buf)
                        (with-current-buffer buf
                          (setq romacs-org-chrome--refresh-timer nil)
                          (when romacs-org-chrome-mode (romacs-org-chrome-refresh)))))))))

(defun romacs-org-chrome--schedule-refresh (beg end old-len)
  "Queue newline commit transitions or coalesce chrome refresh after edits.
A structural edit also drops the cached active level-1 section."
  (when romacs-org-chrome-mode
    (let* ((queued (romacs-org-motion-queue-newline beg end old-len))
           (single-commit
            (and queued (zerop old-len)
                 (save-excursion
                   (goto-char beg)
                   (and (search-forward "\n" end t)
                        (not (re-search-forward "[^ \t]" end t)))))))
      (when (or queued (romacs-org-chrome--structural-change-p beg end old-len))
        (when romacs-org-chrome-blocks (romacs-org-chrome--repair-rails beg end))
        (when romacs-org-chrome--active-l1-end (set-marker romacs-org-chrome--active-l1-end nil))
        (unless single-commit (romacs-org-chrome--refresh-later))))))

(defvar romacs-spell-exclude-faces)

(defvar-local romacs-org-chrome--saved-spell-exclude nil
  "Saved `(WAS-LOCAL . VALUE)' of `romacs-spell-exclude-faces' before chrome.")

(defun romacs-org-chrome--exclude-tag-spell (enable)
  "Exclude Org tag pills from native spell-check when ENABLE, else restore."
  (if enable
      (when (boundp 'romacs-spell-exclude-faces)
        (setq romacs-org-chrome--saved-spell-exclude
              (cons (local-variable-p 'romacs-spell-exclude-faces) romacs-spell-exclude-faces))
        (setq-local romacs-spell-exclude-faces
                    (cl-union '(org-modern-tag org-tag romacs-org-chrome-fold-badge) romacs-spell-exclude-faces)))
    (when romacs-org-chrome--saved-spell-exclude
      (if (car romacs-org-chrome--saved-spell-exclude)
          (setq-local romacs-spell-exclude-faces (cdr romacs-org-chrome--saved-spell-exclude))
        (kill-local-variable 'romacs-spell-exclude-faces))
      (setq romacs-org-chrome--saved-spell-exclude nil))))

(defun romacs-org-chrome-refresh (&optional shimmer-title)
  "Refresh masthead, headings, and blocks in the current Org buffer."
  (interactive)
  (when romacs-org-chrome-mode
    (romacs-org-chrome-refresh-title shimmer-title) (romacs-org-chrome-refresh-headings)
    (romacs-org-chrome-refresh-blocks) (romacs-org-chrome--update-reveal)))

(defun romacs-org-chrome--clear-arrows ()
  "Remove prose arrow display properties left by `romacs-org-chrome-mode'."
  (let ((pos (point-min)))
    (with-silent-modifications
      (while (< pos (point-max))
        (let ((next (next-single-property-change pos 'display nil (point-max)))
              (disp (get-text-property pos 'display)))
          (when (and (stringp disp) (eq (get-text-property 0 'face disp) 'romacs-org-chrome-arrow))
            (remove-text-properties pos next '(display nil)))
          (setq pos next))))))

(defun romacs-org-chrome--set-ellipsis (hide)
  "Hide Org's default fold ellipsis when HIDE is non-nil, else restore it."
  (if hide
      (when (and romacs-org-chrome-headings (display-graphic-p))
        (unless buffer-display-table
          (setq buffer-display-table (make-display-table)))
        (setq romacs-org-chrome--saved-ellipsis (cons t (display-table-slot buffer-display-table 4)))
        (set-display-table-slot buffer-display-table 4 []))
    (when (and romacs-org-chrome--saved-ellipsis buffer-display-table)
      (set-display-table-slot buffer-display-table 4 (cdr romacs-org-chrome--saved-ellipsis)))
    (setq romacs-org-chrome--saved-ellipsis nil)))

(defun romacs-org-chrome--leave ()
  "Remove chrome before a mode change discards its buffer-local state."
  (save-restriction
    (widen)
    (if (buffer-base-buffer)
        ;; A clone has its own overlays but inherits handles to the base
        ;; buffer's overlays, markers and timers.  Leave those alone.
        (dolist (ov (overlays-in (point-min) (point-max)))
          (when (overlay-get ov 'romacs-org-chrome)
            (delete-overlay ov)))
      (romacs-org-chrome--teardown))))

(defconst romacs-org-chrome--hooks
  '((change-major-mode-hook romacs-org-chrome--leave nil)
    (org-cycle-hook romacs-org-chrome--on-cycle 90)
    (org-after-todo-state-change-hook romacs-org-chrome--on-todo-change nil)
    (org-checkbox-statistics-hook romacs-org-chrome--on-checkbox nil)
    (post-command-hook romacs-org-chrome--post-command nil)
    (after-change-functions romacs-org-chrome--schedule-refresh nil))
  "Buffer-local hooks installed by `romacs-org-chrome-mode'.")

(defun romacs-org-chrome--teardown ()
  "Remove all hooks, timers, markers, and overlays owned by Org chrome."
  (romacs-org-chrome--set-ellipsis nil) (romacs-org-chrome--exclude-tag-spell nil)
  (when romacs-org-chrome--meta-remap
    (face-remap-remove-relative romacs-org-chrome--meta-remap) (setq romacs-org-chrome--meta-remap nil))
  (font-lock-remove-keywords nil romacs-org-chrome--polish-keywords)
  (pcase-dolist (`(,hook ,fn ,_) romacs-org-chrome--hooks) (remove-hook hook fn t))
  (when (timerp romacs-org-chrome--refresh-timer) (cancel-timer romacs-org-chrome--refresh-timer))
  (setq romacs-org-chrome--refresh-timer nil)
  (romacs-org-chrome--cache-active-l1 nil) (romacs-org-motion-teardown)
  (romacs-org-chrome--clear-title) (romacs-org-chrome--clear-headings)
  (romacs-org-chrome--clear-blocks) (romacs-org-chrome--clear-reveal)
  (romacs-org-chrome--clear-arrows) (font-lock-flush))

;;;###autoload
(define-minor-mode romacs-org-chrome-mode
  "Architectural headings, GPU rails on blocks, study polish, and motion for Org."
  :global nil :group 'romacs-org-chrome
  (if romacs-org-chrome-mode
      (progn
        (setq romacs-org-chrome--beacon-settled nil
              romacs-org-chrome--meta-remap
              (face-remap-add-relative 'org-document-info-keyword 'romacs-org-chrome-meta-label))
        (romacs-org-chrome--set-ellipsis t) (romacs-org-chrome--exclude-tag-spell t)
        (when romacs-org-chrome-study-polish
          (font-lock-add-keywords nil romacs-org-chrome--polish-keywords 'append) (font-lock-flush))
        (pcase-dolist (`(,hook ,fn ,depth) romacs-org-chrome--hooks) (add-hook hook fn depth t))
        (romacs-org-chrome-refresh t))
    (romacs-org-chrome--teardown)))

(provide 'romacs-org-chrome)
;;; romacs-org-chrome.el ends here
