;;; org-display-headings.el --- Heading markers, fold counts and motion for Org  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Heading markers, folded line counts, the active section beacon,
;; emphasis marker reveal and study polish for Org documents presented
;; while `org-display--active' is non-nil.  Org's presentation calls
;; `org-display-headings--setup' and `org-display-headings--teardown',
;; and runs `org-display-headings--fontify' and `org-display-headings--clear'
;; over the text it fontifies and unfontifies.  GPU motion lives in
;; `romacs-org-motion'.

;;; Code:

(require 'cl-lib)
(require 'face-remap)
(require 'org-macs)
(require 'romacs-org-viewport)
(declare-function romacs-org--heading-nav "org.rs" (op pos))
(require 'romacs-ui)
(require 'romacs-ui-faces)
(require 'romacs-org-motion)

(declare-function org-entry-is-done-p "org" ())
(declare-function org-romacs-engine--active-p "org-romacs-engine" ())
(declare-function romacs-org--headlines "org.rs" (&optional beg end filter-str max-count mode config))
(declare-function romacs-color-from-oklab "crates/romacs-vm/src/prims/colour.rs" (lab))
(declare-function romacs-color--oklch "crates/romacs-vm/src/prims/colour.rs" (l chroma hue))
(declare-function romacs-color-oklab "crates/romacs-vm/src/prims/colour.rs" (hex))

(defvar org-display--active)

(defvar romacs-org-chrome-headings t
  "Non-nil draws Org headings with GPU geometric nodes and fold counts.")
(defvar romacs-org-chrome-motion t
  "Non-nil enables subtle GPU motion: entry beacon, unfold and done flashes.")
(defvar romacs-org-chrome-study-polish t
  "Non-nil dims emphasis markers and checked items and prettifies arrows.")
(defvar romacs-org-chrome-beacon-settle-seconds 4.4
  "Seconds the active-section GPU beacon breathes before settling to a haloed orb.
Nil keeps it breathing while the buffer has focus.")

(defun org-display-headings--active-p (&optional buffer)
  "Non-nil when BUFFER, default the current one, has `org-display--active'."
  (let ((buf (or buffer (current-buffer))))
    (and (buffer-live-p buf)
         (buffer-local-boundp 'org-display--active buf)
         (buffer-local-value 'org-display--active buf))))

;;;; Faces

(defface romacs-org-chrome-arrow '((t :inherit romacs-ui-rule-label))
  "Prettified directional pathway arrow in Org prose."
  :group 'org-faces)
(defface romacs-org-chrome-done-item '((t :inherit romacs-ui-muted))
  "Dimmed text face for checked `[X]' Org checklist items."
  :group 'org-faces)
(defface romacs-org-chrome-emphasis-marker
  '((t :inherit romacs-ui-muted :weight normal :slant normal :underline nil :strike-through nil))
  "Dimmed delimiter face for Org emphasis markers."
  :group 'org-faces)
(defface romacs-org-chrome-fold-badge '((t :inherit romacs-ui-pill-muted :weight normal))
  "Compact soft pill showing hidden line count on a folded heading."
  :group 'org-faces)
(defface romacs-org-chrome-meta-label '((t :inherit romacs-ui-kv-label :weight normal))
  "Uniform dimmed chrome label face for Org metadata keywords and block headers."
  :group 'org-faces)
(defface romacs-org-chrome-src-band '((t :extend t))
  "Subtle lifted surface for Org source and example blocks."
  :group 'org-faces)
(defface romacs-org-chrome-beacon '((t :inherit romacs-ui-accent))
  "Colour of the active Org section's breathing GPU beacon."
  :group 'org-faces)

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
           (done-fg (romacs-ui-faces--on (romacs-color-mix fg bg 0.36) (list bg) 4.5))
           (marker-fg (romacs-ui-faces--on (romacs-color-mix fg bg 0.55) (list bg band) 2.6))
           (label-fg (romacs-ui-faces--on (romacs-color-mix fg bg 0.39) (list bg band) 4.5)))
      (romacs-faces-derive 'romacs-org-chrome-src-band `(:background ,band :extend t))
      (romacs-faces-derive 'romacs-org-chrome-done-item `(:foreground ,done-fg))
      (romacs-faces-derive 'romacs-org-chrome-emphasis-marker
                          `(:foreground ,marker-fg :weight normal :slant normal :underline nil :strike-through nil))
      (romacs-faces-derive 'romacs-org-chrome-meta-label `(:foreground ,label-fg :weight normal))))
  (let ((pill-spec '((t :inherit romacs-ui-pill-muted :weight normal))))
    (unless (equal pill-spec (get 'romacs-org-chrome-fold-badge 'face-defface-spec))
      (face-spec-set 'romacs-org-chrome-fold-badge pill-spec 'face-defface-spec)))
  (let ((spec '((t :inherit romacs-ui-accent))))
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
   ((and (= level 1) (romacs-org-chrome--override-colour-p 'org-display-level-1)) 'org-display-level-1)
   ((and (= level 2) (romacs-org-chrome--override-colour-p 'org-display-level-2)) 'org-display-level-2)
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

(defvar-local romacs-org-chrome--installed nil "Buffer that installed heading display, or nil.")
(defvar-local romacs-org-chrome--heading-overlays nil "Legacy heading list kept empty; cleared by range.")
(defvar-local romacs-org-chrome--reveal-range nil "List (BEG END INVISIBLE) of revealed emphasis markers.")
(defvar-local romacs-org-chrome--active-l1 nil "Marker at active level-1 heading start, or nil.")
(defvar-local romacs-org-chrome--active-l1-end nil "Marker at next level-1 heading after cached section.")

(defvar-local romacs-org-chrome--beacon-settled nil "Non-nil once active section's entry beacon settled.")
(defvar-local romacs-org-chrome--refresh-timer nil "Idle timer coalescing chrome refreshes after edits.")
(defvar-local romacs-org-chrome--saved-ellipsis nil "List of the `buffer-display-table' to restore.")
(defvar-local romacs-org-chrome--meta-remap nil "Face-remap cookie for `org-document-info-keyword'.")

(defun romacs-org-chrome--indexed-p ()
  "Whether indexed heading navigation is available."
  (and (fboundp 'romacs-org--heading-nav)
       (fboundp 'org-romacs-engine--active-p)
       (org-romacs-engine--active-p)))

(defun romacs-org-chrome--subtree-end (bol level)
  "Return end position of the Org subtree starting at BOL with LEVEL."
  (let ((node (and (romacs-org-chrome--indexed-p) (romacs-org--heading-nav 'at-or-before bol))))
    (if (and node (= (car node) bol)) (nth 1 node)
      (save-excursion
        (goto-char bol) (end-of-line)
        (if (re-search-forward (format "^\\*\\{1,%d\\} " level) nil t) (match-beginning 0) (point-max))))))

(defun romacs-org-chrome--hidden-line-count (heading-bol &optional level)
  "Count lines hidden under the folded heading at HEADING-BOL of LEVEL."
  (save-excursion
    (goto-char heading-bol)
    (let ((lvl (or level (and (looking-at "^\\(\\*+\\) ") (- (match-end 1) (match-beginning 1))) 1)))
      (max 0 (1- (count-lines heading-bol (romacs-org-chrome--subtree-end heading-bol lvl)))))))

(defun romacs-org-chrome--invalidate-marker (overlay after &rest _)
  "Drop the visual marker before an edit can stretch it over the TODO.
Otherwise tag alignment can count a whole keyword as one glyph."
  (unless after (delete-overlay overlay)))

(defun romacs-org-chrome--overlay (beg end kind priority &rest props)
  "Evaporating chrome overlay of KIND over BEG..END at PRIORITY with PROPS."
  (let ((ov (make-overlay beg end nil t)))
    (overlay-put ov 'romacs-org-chrome kind)
    (overlay-put ov 'evaporate t)
    (overlay-put ov 'priority priority)
    (when (eq kind 'heading)
      (overlay-put ov 'modification-hooks '(romacs-org-chrome--invalidate-marker)))
    (while props (overlay-put ov (pop props) (pop props)))
    ov))

(defun romacs-org-chrome--l1-section ()
  "Return (BOL . END) of the level-1 section around point.
BOL is nil before the first level-1 heading; END is the next one's start."
  (let* ((indexed (romacs-org-chrome--indexed-p))
         (node (and indexed (romacs-org--heading-nav 'at-or-before (point)))))
    (while (and node (> (nth 2 node) 1))
      (setq node (romacs-org--heading-nav 'parent (car node))))
    (cond
     ((and node (<= (point-min) (car node)) (romacs-org-chrome--l1-at-p (car node)))
      (cons (car node) (min (nth 1 node) (point-max))))
     ((and indexed (not node) (not (romacs-org--heading-nav 'next (point))))
      (cons nil (point-max)))
     (t
      (save-excursion
        (beginning-of-line)
        (let ((bol (if (looking-at-p "\\* ") (point) (and (re-search-backward "^\\* " nil t) (point)))))
          (end-of-line)
          (cons bol (if (re-search-forward "^\\* " nil t) (match-beginning 0) (point-max)))))))))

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
  (let ((prev-disp (get-text-property pos 'display)))
    (cond ((stringp prev-disp) (copy-sequence prev-disp))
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
     (and (org-display-headings--active-p (marker-buffer m))
          (eq (marker-position m) (and romacs-org-chrome--active-l1 (marker-position romacs-org-chrome--active-l1)))))
   (lambda (pos)
     (when (and (org-display-headings--active-p) romacs-org-chrome--active-l1
                (eql (marker-position romacs-org-chrome--active-l1) pos))
       (setq romacs-org-chrome--beacon-settled t) (romacs-org-motion-stop-beacon)
       (org-with-wide-buffer (romacs-org-chrome--refresh-heading-at pos pos))))))

(defun romacs-org-chrome--style-heading (bol stars-end eol level active-bol)
  "Style heading BOL through EOL at LEVEL, marking ACTIVE-BOL and folded tails."
  (let* ((folded (and (< eol (point-max)) (org-invisible-p eol)))
         (active (and (= level 1) active-bol (= bol active-bol)))
         (live-beacon (and active (not folded) (romacs-org-motion-active-p romacs-org-chrome-motion)
                           (not romacs-org-chrome--beacon-settled) (display-graphic-p))))
    (if live-beacon (romacs-org-chrome--apply-beacon-slot bol stars-end)
      (romacs-org-chrome--apply-heading-marker bol stars-end level folded active))
    (when (and folded (> eol stars-end))
      (romacs-org-chrome--style-folded-tail eol level (romacs-org-chrome--hidden-line-count bol level)))
    folded))

(defun romacs-org-chrome--clear-headings ()
  "Remove all heading overlays and stop any heading beacon."
  (romacs-org-motion-stop-beacon)
  (org-with-wide-buffer (remove-overlays (point-min) (point-max) 'romacs-org-chrome 'heading)))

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

(defun romacs-org-chrome--scan-headings (beg end)
  "List (BOL STARS-END EOL LEVEL) of Org headings in BEG..END by regexp."
  (save-excursion
    (goto-char beg)
    (let (out)
      (while (re-search-forward "^\\(\\*+\\) " end t)
        (push (list (match-beginning 0) (match-end 0) (line-end-position)
                    (- (match-end 1) (match-beginning 1)))
              out))
      (nreverse out))))

(defun romacs-org-chrome--native-headings (beg end)
  "List (BOL STARS-END EOL LEVEL) of headings in BEG..END from the native index.
Return `fallback' when the native Org engine cannot answer here."
  (let ((found (if (and (fboundp 'romacs-org--headlines) (fboundp 'org-romacs-engine--active-p)
                        (org-romacs-engine--active-p))
                   (romacs-org--headlines beg end nil nil 'positions nil)
                 'fallback)))
    (if (not (listp found)) 'fallback
      (cl-loop for (bol _ level eol) in found
               for stars-end = (+ bol level 1)
               ;; Keep only the `* ' form the overlays are built for.
               when (and (<= stars-end (1+ eol)) (eq (char-before stars-end) ?\s))
               collect (list bol stars-end eol level)))))

(defun romacs-org-chrome--headings-in (beg end)
  "List (BOL STARS-END EOL LEVEL) of Org headings in BEG..END.
Ask the native index when it can answer, else scan by regexp."
  (let ((native (romacs-org-chrome--native-headings beg end)))
    (if (listp native) native (romacs-org-chrome--scan-headings beg end))))

(defun romacs-org-chrome--sync-active-l1 (section prev &optional extra-pos)
  "Switch active level-1 chrome from PREV to SECTION's start (plus EXTRA-POS)."
  (let ((new-bol (car section)))
    (romacs-org-motion-stop-beacon) (setq romacs-org-chrome--beacon-settled nil)
    (romacs-org-chrome--cache-active-l1 section)
    (org-with-wide-buffer
      (when (and prev (not (eql prev new-bol))
                 (cl-some (lambda (ov) (eq (overlay-get ov 'romacs-org-chrome) 'heading))
                          (overlays-at prev))) (romacs-org-chrome--refresh-heading-at prev new-bol))
      (when new-bol (romacs-org-chrome--refresh-heading-at new-bol new-bol))
      (when (and extra-pos (not (eql extra-pos prev)) (not (eql extra-pos new-bol)))
        (romacs-org-chrome--refresh-heading-at extra-pos new-bol)))))

(defun romacs-org-chrome--decorate (windows active &optional from to)
  "Style headings shown by WINDOWS, highlighting ACTIVE, optionally in FROM..TO."
  (let ((seen (make-hash-table :test #'eql)))
    (dolist (window windows)
      (pcase-dolist (`(,beg . ,end) (romacs-org-viewport-ranges window))
        (setq beg (max beg (or from beg)) end (min end (or to end)))
        (when (< beg end)
          (pcase-dolist (`(,bol ,stars-end ,eol ,level) (romacs-org-chrome--headings-in beg end))
            (unless (gethash bol seen)
              (puthash bol t seen)
              (when from (remove-overlays bol eol 'romacs-org-chrome 'heading))
              (romacs-org-chrome--style-heading bol stars-end eol level active))))))))

(defun romacs-org-chrome-refresh-headings ()
  "Rebuild heading overlays in the views showing the current buffer."
  (romacs-org-chrome--clear-headings)
  (let ((windows (get-buffer-window-list nil nil t)))
    (when (and windows romacs-org-chrome-headings)
      (org-with-wide-buffer
       (let ((section (romacs-org-chrome--l1-section)))
         (romacs-org-chrome--cache-active-l1 section)
         (romacs-org-chrome--decorate windows (car section)))))))

;;;; Study polish: dimmed emphasis markers, done-item dimming & pathway arrows

(defconst romacs-org-chrome--arrow-table
  '(("<->" . "↔") ("->" . "→") ("<-" . "←") ("=>" . "⇒"))
  "Prose pathway arrow replacements.")

(defconst romacs-org-chrome--arrow-regexp
  (regexp-opt (mapcar #'car romacs-org-chrome--arrow-table) t)
  "Prose pathway arrows to prettify.")

(defconst romacs-org-chrome--done-item-regexp
  "^[ \t]*[-+*0-9.)]+[ \t]+\\[X\\][ \t]+\\(.+\\)$"
  "Checked list item; group 1 is its dimmed text.")

(defun romacs-org-chrome--prepend-face (beg end face)
  "Prepend FACE over BEG..END wherever the text does not already have it."
  (let ((pos beg))
    (while (< pos end)
      (let ((next (next-single-property-change pos 'face nil end)))
        (unless (memq face (ensure-list (get-text-property pos 'face)))
          (font-lock-prepend-text-property pos next 'face face))
        (setq pos next)))))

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
          (let ((opens (or (= pos (point-min)) (not (get-text-property (1- pos) 'org-emphasis)))))
            (when opens
              (romacs-org-chrome--prepend-face pos (1+ pos) 'romacs-org-chrome-emphasis-marker))
            ;; A region may start on a span's last character, its closing marker.
            (when (and (or (not opens) (> end (1+ pos)))
                       (or (= end (point-max)) (not (get-text-property end 'org-emphasis))))
              (romacs-org-chrome--prepend-face (1- end) end 'romacs-org-chrome-emphasis-marker))))
        (setq pos end))))
  nil)

(defun romacs-org-chrome--fontify-arrow ()
  "Apply typographic display glyph to a matched prose arrow."
  (let ((beg (match-beginning 0)) (end (match-end 0)))
    (unless (or (text-property-not-all beg end 'display nil)
                (romacs-org-chrome--in-code-or-table-p beg))
      (when-let* ((glyph (cdr (assoc (match-string-no-properties 1) romacs-org-chrome--arrow-table))))
        (put-text-property beg end 'display (propertize glyph 'face 'romacs-org-chrome-arrow)))))
  nil)

(defun org-display-headings--fontify (beg end)
  "Polish BEG..END after Org fontified it, src blocks included.
Dim emphasis markers and checked items and prettify prose arrows, once."
  (when (and romacs-org-chrome-study-polish (org-display-headings--active-p) (< beg end))
    (save-excursion
      (save-match-data
        (with-silent-modifications
          (goto-char beg)
          (romacs-org-chrome--dim-emphasis-markers end)
          (goto-char beg)
          (while (re-search-forward romacs-org-chrome--arrow-regexp end t)
            (romacs-org-chrome--fontify-arrow))
          (goto-char beg)
          (while (re-search-forward romacs-org-chrome--done-item-regexp end t)
            (romacs-org-chrome--prepend-face (match-beginning 1) (match-end 1)
                                             'romacs-org-chrome-done-item)))))))

(defun org-display-headings--clear (beg end)
  "Remove the prose arrow glyphs `org-display-headings--fontify' put in BEG..END."
  (save-excursion
    (with-silent-modifications
      (let ((pos beg))
        (while (< pos end)
          (let ((next (next-single-property-change pos 'display nil end))
                (disp (get-text-property pos 'display)))
            (when (and (stringp disp) (> (length disp) 0)
                       (eq (get-text-property 0 'face disp) 'romacs-org-chrome-arrow))
              (remove-text-properties pos next '(display nil)))
            (setq pos next)))))))

(defun romacs-org-chrome--clear-reveal ()
  "Restore any emphasis markers currently revealed at point."
  (when-let* ((range romacs-org-chrome--reveal-range))
    (pcase-let ((`(,beg ,end ,inv) range))
      (when (and (marker-buffer beg) (marker-buffer end))
        (let ((b (marker-position beg)) (e (marker-position end)))
          ;; Only restore a pair that still bounds the same markup.
          (org-with-wide-buffer
           (when (and (< (1+ b) e) (eq (char-after b) (char-before e))
                      (equal (cons b e) (romacs-org-chrome--emphasis-bounds b)))
             (with-silent-modifications
               (put-text-property b (1+ b) 'invisible inv)
               (put-text-property (1- e) e 'invisible inv))))))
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
    ;; Refontifying an edit can hide the delimiters at unchanged marker positions.
    (when (or (not (equal bounds prev))
              (and bounds (or (get-text-property (car bounds) 'invisible)
                              (get-text-property (1- (cdr bounds)) 'invisible))))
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

(defun romacs-org-chrome--flush-transition ()
  "Run any queued newline commit transition immediately in `post-command-hook'."
  (when-let* ((pending (romacs-org-motion-take-pending)))
    (pcase-let ((`(,kind . ,pos) pending))
      (pcase kind
        ('heading
         (when romacs-org-chrome-headings
           (romacs-org-chrome--sync-active-l1
            (romacs-org-chrome--l1-section)
            (and romacs-org-chrome--active-l1 (marker-position romacs-org-chrome--active-l1)) pos))
         (romacs-org-chrome--flash-heading pos))
        ('rule
         (romacs-org-motion-sweep-rule
          pos romacs-org-chrome-motion
          (lambda (m) (org-display-headings--active-p (marker-buffer m)))))))))

(defun romacs-org-chrome--on-cycle (state)
  "Refresh headings on `org-cycle-hook' and gently flash an unfolded heading."
  (when (and (org-display-headings--active-p) romacs-org-chrome-headings)
    (if (memq state '(folded children subtree))
        (let ((active (and romacs-org-chrome--active-l1 (marker-position romacs-org-chrome--active-l1)))
              (bol (line-beginning-position)))
          (when (eql bol active)
            (setq romacs-org-chrome--beacon-settled nil) (romacs-org-motion-stop-beacon))
          (org-with-wide-buffer
           (goto-char bol)
           (when (looking-at "^\\(\\*+\\) ")
             (romacs-org-chrome--decorate
              (get-buffer-window-list nil nil t) active bol
              (romacs-org-chrome--subtree-end bol (- (match-end 1) (match-beginning 1)))))))
      (setq romacs-org-chrome--beacon-settled nil)
      (romacs-org-chrome-refresh-headings)))
  (when (and (org-display-headings--active-p) (memq state '(children subtree)))
    (romacs-org-motion-flash-line romacs-org-chrome-motion 'romacs-ui-flash 260)))

(defun romacs-org-chrome--on-todo-change ()
  "Give a subtle success flash when a heading transitions to DONE."
  (when (and (org-display-headings--active-p) (fboundp 'org-entry-is-done-p) (org-entry-is-done-p))
    (romacs-org-motion-flash-line romacs-org-chrome-motion 'romacs-ui-success 280)))

(defun romacs-org-chrome--on-checkbox ()
  "Give a subtle success flash when a checkbox on the current line is checked."
  (when (and (org-display-headings--active-p)
             (save-excursion (beginning-of-line) (looking-at-p "^[ \t]*[-+*0-9.)]+[ \t]+\\[X\\]")))
    (romacs-org-motion-flash-line romacs-org-chrome-motion 'romacs-ui-success 240)))

(defun romacs-org-chrome--post-command ()
  "Flush newline transitions, sync active beacon, and reveal markers at point."
  (when (org-display-headings--active-p)
    (romacs-org-chrome--flush-transition)
    (when (and romacs-org-chrome-headings (not (romacs-org-chrome--in-active-l1-p)))
      (let ((section (romacs-org-chrome--l1-section))
            (prev (and romacs-org-chrome--active-l1 (marker-position romacs-org-chrome--active-l1))))
        (if (eql (car section) prev) (romacs-org-chrome--cache-active-l1 section)
          (romacs-org-chrome--sync-active-l1 section prev))))
    (romacs-org-chrome--update-reveal)))

(defun romacs-org-chrome--structural-change-p (beg end old-len)
  "Return non-nil if the edit BEG..END (replacing OLD-LEN chars) may affect
heading stars or fold lines.  An edit that splits or joins lines does so
only beside a chrome overlay, where it inserts a heading line, or deleting
a line's start: a newline typed in prose does not."
  (or (> old-len 1)
      (save-excursion
        (let ((lines (or (= old-len 1) (progn (goto-char beg) (search-forward "\n" end t)))))
          (goto-char beg)
          (beginning-of-line)
          (or (and (looking-at "^\\(\\*+\\)[ \t]*") (<= beg (+ (match-end 0) 1)))
              (and lines
                   (or (and (= old-len 1) (= beg (point)))
                       (cl-some (lambda (ov) (overlay-get ov 'romacs-org-chrome))
                                (overlays-in (max (point-min) (1- beg)) (min (point-max) (1+ end))))
                       (and (zerop (forward-line 1)) (<= (point) end)
                            (re-search-forward "^\\*"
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
                          (when (org-display-headings--active-p) (romacs-org-chrome--refresh)))))))))

(defun romacs-org-chrome--schedule-refresh (beg end old-len)
  "Queue newline commit transitions or coalesce chrome refresh after edits.
A structural edit also drops the cached active level-1 section."
  (when (org-display-headings--active-p)
    (let* ((queued (romacs-org-motion-queue-newline beg end old-len))
           (single-commit
            (and queued (zerop old-len)
                 (save-excursion
                   (goto-char beg)
                   (and (search-forward "\n" end t)
                        (not (re-search-forward "[^ \t]" end t)))))))
      (when (or queued (romacs-org-chrome--structural-change-p beg end old-len))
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
                    (cl-union '(org-tag romacs-org-chrome-fold-badge) romacs-spell-exclude-faces)))
    (when romacs-org-chrome--saved-spell-exclude
      (if (car romacs-org-chrome--saved-spell-exclude)
          (setq-local romacs-spell-exclude-faces (cdr romacs-org-chrome--saved-spell-exclude))
        (kill-local-variable 'romacs-spell-exclude-faces))
      (setq romacs-org-chrome--saved-spell-exclude nil))))

(defun romacs-org-chrome--refresh ()
  "Rebuild heading overlays and revealed emphasis markers."
  (romacs-org-chrome-refresh-headings)
  (romacs-org-chrome--update-reveal))

(defun romacs-org-chrome-refresh ()
  "Refresh heading display in the current presented Org buffer."
  (interactive)
  (when (org-display-headings--active-p) (romacs-org-chrome--refresh)))

(defun romacs-org-chrome--set-ellipsis (hide)
  "Hide Org's fold ellipsis when HIDE is non-nil, else restore it.
Org may share one display table among buffers, so hide it in a private copy."
  (if hide
      (when (and romacs-org-chrome-headings (display-graphic-p))
        (setq romacs-org-chrome--saved-ellipsis (list buffer-display-table))
        (setq buffer-display-table (if buffer-display-table (copy-sequence buffer-display-table)
                                     (make-display-table)))
        (set-display-table-slot buffer-display-table 4 []))
    (when romacs-org-chrome--saved-ellipsis
      (setq buffer-display-table (car romacs-org-chrome--saved-ellipsis)))
    (setq romacs-org-chrome--saved-ellipsis nil)))

(defconst romacs-org-chrome--hooks
  '((clone-indirect-buffer-hook org-display-headings--setup 90)
    (org-cycle-hook romacs-org-chrome--on-cycle 90)
    (romacs-org-viewport-change-hook romacs-org-chrome-refresh-headings nil)
    (org-after-todo-state-change-hook romacs-org-chrome--on-todo-change nil)
    (org-checkbox-statistics-hook romacs-org-chrome--on-checkbox nil)
    (post-command-hook romacs-org-chrome--post-command nil)
    (after-change-functions romacs-org-chrome--schedule-refresh nil))
  "Buffer-local hooks installed by `org-display-headings--setup'.")

(defun romacs-org-chrome--forget-inherited ()
  "Drop the handles an indirect clone copied from its base buffer.
The markers, timers and animations belong to the base, which still uses them."
  (org-with-wide-buffer
   (remove-overlays (point-min) (point-max) 'romacs-org-chrome 'heading))
  (setq romacs-org-chrome--refresh-timer nil romacs-org-chrome--active-l1 nil
        romacs-org-chrome--active-l1-end nil romacs-org-chrome--reveal-range nil)
  (romacs-org-motion-forget))

(defun romacs-org-chrome--release-own ()
  "Cancel the timers, markers, motion and overlays this buffer made."
  (when (timerp romacs-org-chrome--refresh-timer) (cancel-timer romacs-org-chrome--refresh-timer))
  (setq romacs-org-chrome--refresh-timer nil)
  (romacs-org-chrome--cache-active-l1 nil) (romacs-org-motion-teardown)
  (romacs-org-chrome--clear-headings) (romacs-org-chrome--clear-reveal))

(defun romacs-org-chrome--uninstall ()
  "Remove hooks, timers, markers, remaps and overlays of heading display.
Buffer-local settings come back in a clone too; shared handles stay the base's."
  (pcase-dolist (`(,hook ,fn ,_) romacs-org-chrome--hooks) (remove-hook hook fn t))
  (romacs-org-chrome--set-ellipsis nil) (romacs-org-chrome--exclude-tag-spell nil)
  (when romacs-org-chrome--meta-remap
    (face-remap-remove-relative romacs-org-chrome--meta-remap) (setq romacs-org-chrome--meta-remap nil))
  (cond ((eq romacs-org-chrome--installed (current-buffer)) (romacs-org-chrome--release-own))
        (romacs-org-chrome--installed (romacs-org-chrome--forget-inherited)))
  (setq romacs-org-chrome--installed nil))

(defun org-display-headings--teardown ()
  "Remove heading display from the current buffer; safe to repeat.
An indirect clone drops only its own overlays and the base's copied state.
Text polish goes with the caller's `org-display-headings--clear'
and refontification."
  (romacs-org-chrome--uninstall))

(defun org-display-headings--setup ()
  "Install heading display in the current Org buffer; safe to repeat.
Hooks act only while `org-display--active' is non-nil.  Text polish
comes with the caller's refontification through `org-display-headings--fontify'."
  (romacs-org-chrome--uninstall)
  (setq romacs-org-chrome--installed (current-buffer)
        romacs-org-chrome--beacon-settled nil
        romacs-org-chrome--meta-remap
        (face-remap-add-relative 'org-document-info-keyword 'romacs-org-chrome-meta-label))
  (romacs-org-chrome--set-ellipsis t) (romacs-org-chrome--exclude-tag-spell t)
  (pcase-dolist (`(,hook ,fn ,depth) romacs-org-chrome--hooks) (add-hook hook fn depth t))
  (romacs-org-chrome--refresh))

(provide 'org-display-headings)
;;; org-display-headings.el ends here
