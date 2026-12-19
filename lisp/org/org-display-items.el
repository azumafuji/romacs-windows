;;; org-display-items.el --- Editable Org tasks and metadata  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(require 'face-remap)
(require 'font-lock)
(require 'romacs-ui-faces)

(defvar org-display--active)
(defvar org-list-full-item-re)
(defvar org-tag-line-re)
(defvar org-tags-column)

(declare-function org-presentation--local-faces "org-display" ())
(declare-function org-presentation-blocks--delimiter "org-presentation-blocks" (beg end label))

(defface org-presentation-items-open '((t :inherit romacs-ui-info :weight semibold))
  "An outstanding task or a partially checked box."
  :group 'org-faces)

(defface org-presentation-items-done '((t :inherit romacs-ui-success :weight normal))
  "Completed work."
  :group 'org-faces)

(defface org-presentation-items-secondary '((t :inherit romacs-ui-muted :weight normal))
  "Supporting information, including tags and metadata labels."
  :group 'org-faces)

(defface org-presentation-items-priority '((t :inherit romacs-ui-accent))
  "Priority cookie of an Org task."
  :group 'org-faces)

(defface org-presentation-items-link '((t :inherit romacs-ui-info :underline t))
  "Link with an underline in the text colour."
  :group 'org-faces)

(defface org-presentation-items-code '((t :inherit romacs-ui-info :slant normal))
  "Code inside prose, including quotations."
  :group 'org-faces)

(defface org-presentation-items-date '((t :inherit default :underline nil))
  "An active date or time."
  :group 'org-faces)

(defconst org-display-items--roles
  '((org-code . org-presentation-items-code)
    (org-verbatim . org-presentation-items-code)
    (org-link . org-presentation-items-link)
    (org-headline-done . org-presentation-items-secondary)
    (org-todo . org-presentation-items-open)
    (org-done . org-presentation-items-done)
    (org-checkbox-statistics-todo . org-presentation-items-secondary)
    (org-checkbox-statistics-done . org-presentation-items-done)
    (org-priority . org-presentation-items-priority)
    (org-tag . org-presentation-items-secondary)
    (org-date . org-presentation-items-date)
    (org-special-keyword . org-presentation-items-secondary)
    (org-drawer . org-presentation-items-secondary)))

(defun org-display-items--make-glyphs (spec)
  "Build a constant glyph alist from SPEC entries `(KEY GLYPH FACE)'."
  (mapcar (lambda (entry)
            (let ((text (copy-sequence (nth 1 entry))))
              (add-face-text-property 0 (length text) (nth 2 entry) t text)
              (cons (car entry) text)))
          spec))

(defconst org-display-items--boxes
  (org-display-items--make-glyphs
   '((?X "☑" org-presentation-items-done)
     (?- "◩" org-presentation-items-open)
     (?\s "□" org-presentation-items-secondary))))

(defconst org-display-items--bullets
  (org-display-items--make-glyphs
   '((?- "–" org-presentation-items-secondary)
     (?+ "•" org-presentation-items-secondary)
     (?* "◦" org-presentation-items-secondary))))

(defconst org-display-items--empty "")

(defconst org-display-items--rule-display
  '(space :width text :rule hairline))

(defconst org-display-items--line-re
  (rx bol
      (or (seq (+ "*") " ")
          (seq (* (any " \t"))
               (or (seq "#+" (+ (any alnum "_-")) ":")
                   (seq (>= 5 "-") (* (any " \t")) eol)
                   (seq (any "-+") (or (any " \t") eol))
                   (seq (or (+ (any "0-9")) (any "A-Za-z"))
                        (any ".)") (+ (any " \t")) "[")))
          (seq (+ (any " \t")) "*" (or (any " \t") eol)))))

(defconst org-display-items--metadata-re
  (rx bol (* (any " \t"))
      (group "#+" (+ (any alnum "_-")) ":")
      (* (any " \t"))
      (group (* nonl))))

(defconst org-display-items--inactive-ts-re
  (rx "[" (= 4 digit) "-" (+ (not (any "]\n"))) "]"))

(defvar-local org-display-items--remaps nil)

(defun org-display-items--face (pos)
  "Return the leading face symbol at POS, or nil."
  (let ((face (get-text-property pos 'face)))
    (if (consp face) (car face) face)))

(defun org-display-items--has-face-p (pos target)
  "Return non-nil when TARGET is in the face property at POS."
  (let ((face (get-text-property pos 'face)))
    (or (eq face target)
        (and (consp face) (memq target face)))))

(defun org-display-items--src-block-p (pos)
  "Return non-nil when POS lies inside a source or verbatim block."
  (or (get-text-property pos 'src-block)
      (org-display-items--has-face-p pos 'org-block)))

(defun org-display-items--within-p (beg end wbeg wend)
  "Return non-nil when BEG..END lies completely within WBEG..WEND."
  (and (>= beg wbeg) (<= end wend)))

(defun org-display-items--display (beg end glyph)
  "Apply display GLYPH to BEG..END unless another display property exists."
  (when (and glyph (< beg end) (not (text-property-not-all beg end 'display nil)))
    (add-text-properties beg end (list 'display glyph 'org-display-items glyph))
    t))

(defun org-display-items--add-face (beg end face)
  "Prepend FACE on BEG..END and tag the span for clearing."
  (when (< beg end)
    (add-face-text-property beg end face)
    (put-text-property beg end 'org-display-items face)))

(defun org-display-items--atomic-bounds (beg end)
  "Expand BEG..END only across non-symbol display glyphs it splits."
  (let ((pmin (point-min))
        (pmax (point-max))
        (cbeg beg)
        (cend end))
    (let ((tag (and (> beg pmin) (get-text-property beg 'org-display-items))))
      (when (and tag (not (symbolp tag))
                 (eq tag (get-text-property (1- beg) 'org-display-items)))
        (setq cbeg (or (previous-single-property-change
                        beg 'org-display-items nil pmin)
                       pmin))))
    (let ((tag (and (< end pmax) (> end pmin)
                    (get-text-property (1- end) 'org-display-items))))
      (when (and tag (not (symbolp tag))
                 (eq tag (get-text-property end 'org-display-items)))
        (setq cend (next-single-property-change
                    (1- end) 'org-display-items nil pmax))))
    (cons cbeg cend)))

(defun org-display-items--tag-gap (lend wbeg wend)
  "Align existing tag padding on the current headline within WBEG..WEND."
  (when (and (integerp org-tags-column)
             (not (zerop org-tags-column))
             (not (org-display-items--src-block-p (point))))
    (goto-char (min lend (line-end-position)))
    (skip-chars-backward " \t")
    (when (eq (char-before) ?:)
      (beginning-of-line)
      (when (and (looking-at org-tag-line-re) (<= (match-end 1) lend))
        (let ((tbeg (match-beginning 1))
              (tags (match-string-no-properties 1)))
          (goto-char tbeg)
          (skip-chars-backward " \t")
          (let ((sbeg (1+ (point)))
                (col (max 0 (if (> org-tags-column 0)
                                org-tags-column
                              (- (- org-tags-column) (string-width tags))))))
            (when (and (> (- tbeg (point)) 2)
                       (org-display-items--within-p sbeg tbeg wbeg wend))
              (org-display-items--display sbeg tbeg `(space :align-to ,col)))))))))

(defun org-display-items--list (wbeg wend)
  "Style a checkbox and/or unordered bullet at point within WBEG..WEND."
  (when (looking-at org-list-full-item-re)
    (let* ((beg (match-beginning 1))
           (char (char-after beg))
           (box (match-beginning 3))
           (box-end (match-end 3)))
      (unless (or (org-display-items--face beg)
                  (get-text-property beg 'src-block)
                  (and (eq char ?*) (= beg (match-beginning 0))))
        (let* ((glyph (and box (alist-get (char-after (1+ box)) org-display-items--boxes)))
               (styled (and glyph (eq (org-display-items--face box) 'org-checkbox)
                            (if (org-display-items--within-p box box-end wbeg wend)
                                (org-display-items--display box box-end glyph)
                              (eq glyph (get-text-property box 'org-display-items))))))
          (when (memq char '(?- ?+ ?*))
            (let ((bend (if (and styled (= box (match-end 1))) box (1+ beg)))
                  (bglyph (if (and styled (= box (match-end 1)))
                              org-display-items--empty
                            (alist-get char org-display-items--bullets))))
              (when (org-display-items--within-p beg bend wbeg wend)
                (org-display-items--display beg bend bglyph)))))))))

(defun org-display-items--rule (pos lend wbeg wend)
  "Render a horizontal rule starting at POS within WBEG..WEND as a hairline."
  (when (and (not (org-display-items--face pos))
             (not (get-text-property pos 'src-block)))
    (goto-char pos)
    (skip-chars-forward "-" lend)
    (when (and (org-display-items--within-p pos (point) wbeg wend)
               (org-display-items--display pos (point) org-display-items--rule-display))
      (add-face-text-property pos (point) 'romacs-ui-rule))))

(defun org-display-items--metadata (wbeg wend)
  "Style a metadata keyword line at point within WBEG..WEND."
  (when (looking-at org-display-items--metadata-re)
    (let* ((kbeg (match-beginning 1))
           (kend (match-end 1))
           (vbeg (match-beginning 2))
           (vend (match-end 2)))
      (when (and (< kbeg kend) (org-display-items--has-face-p kbeg 'org-meta-line))
        (let* ((keyword (buffer-substring-no-properties kbeg kend))
               (attr-p (string-prefix-p "#+attr_" keyword t))
               (ks (max kbeg wbeg))
               (ke (min kend wend))
               (vs (max vbeg wbeg))
               (ve (min vend wend)))
          (when (and (< ks ke) (eq (org-display-items--face ks) 'org-meta-line))
            (org-display-items--add-face ks ke 'org-presentation-items-secondary)
            (when (and attr-p
                       (> (length keyword) 8)
                       (org-display-items--within-p kbeg kend wbeg wend)
                       (bound-and-true-p org-display--active)
                       (fboundp 'org-presentation-blocks--delimiter)
                       (not (get-text-property kbeg 'org-presentation-blocks)))
              (org-presentation-blocks--delimiter
               kbeg kend (upcase (substring keyword 7 -1)))))
          (when (and (< vs ve) (eq (org-display-items--face vs) 'org-meta-line))
            (org-display-items--add-face
             vs ve (if attr-p 'org-presentation-items-secondary 'default))))))))

(defun org-display-items--fontify-lines (lbeg lend wbeg wend)
  "Apply line-anchored item styling in LBEG..LEND clipped to WBEG..WEND."
  (goto-char lbeg)
  (while (and (< (point) lend) (re-search-forward org-display-items--line-re lend t))
    (let ((bol (match-beginning 0)))
      (goto-char bol)
      (skip-chars-forward " \t" lend)
      (let ((pos (point))
            (char (char-after)))
        (cond
         ((and (= pos bol) (eq char ?*))
          (org-display-items--tag-gap lend wbeg wend))
         ((eq char ?#)
          (goto-char bol)
          (org-display-items--metadata wbeg wend))
         ((and (eq char ?-) (eq (char-after (1+ pos)) ?-))
          (org-display-items--rule pos lend wbeg wend))
         (t
          (goto-char bol)
          (org-display-items--list wbeg wend))))
      (goto-char bol)
      (forward-line 1))))

(defun org-display-items--inactive-timestamps (lbeg lend wbeg wend)
  "Style inactive timestamps in LBEG..LEND clipped to WBEG..WEND."
  (goto-char lbeg)
  (while (re-search-forward org-display-items--inactive-ts-re lend t)
    (let ((ts (max (match-beginning 0) wbeg))
          (te (min (match-end 0) wend)))
      (when (and (< ts te) (eq (org-display-items--face ts) 'org-date))
        (org-display-items--add-face ts te 'org-presentation-items-secondary)))))

;;;###autoload
(defun org-display-items--clear (beg end &optional _loud)
  "Remove only our display and face properties from BEG to END."
  (let ((pos (max (point-min) (min beg (point-max))))
        (end (max (point-min) (min end (point-max)))))
    (when (< pos end)
      (with-silent-modifications
        (while (setq pos (text-property-not-all pos end 'org-display-items nil))
          (let ((next (next-single-property-change pos 'org-display-items nil end))
                (tag (get-text-property pos 'org-display-items)))
            (if (symbolp tag)
                (font-lock--remove-face-from-text-property pos next 'face tag)
              (when (eq tag org-display-items--rule-display)
                (font-lock--remove-face-from-text-property pos next 'face 'romacs-ui-rule))
              (let ((cur pos))
                (while (< cur next)
                  (let ((stop (next-single-property-change cur 'display nil next)))
                    (when (eq tag (get-text-property cur 'display))
                      (remove-list-of-text-properties cur stop '(display)))
                    (setq cur stop)))))
            (remove-list-of-text-properties pos next '(org-display-items))
            (setq pos next)))))))

;;;###autoload
(defun org-display-items--fontify (beg end)
  "Style Org tasks, list markers, rules, metadata and timestamps in BEG..END."
  (let ((beg (max (point-min) (min beg (point-max))))
        (end (max (point-min) (min end (point-max)))))
    (when (< beg end)
      (with-silent-modifications
        (save-excursion
          (save-match-data
            (let* ((case-fold-search nil)
                   (bounds (org-display-items--atomic-bounds beg end))
                   (wbeg (car bounds))
                   (wend (cdr bounds))
                   (lbeg (progn (goto-char wbeg) (line-beginning-position)))
                   (lend (progn (goto-char wend)
                                (if (and (> wend wbeg) (bolp)) wend (line-end-position)))))
              (org-display-items--clear wbeg wend)
              (org-display-items--fontify-lines lbeg lend wbeg wend)
              (org-display-items--inactive-timestamps lbeg lend wbeg wend))))))))

;;;###autoload
(defun org-display-items--setup ()
  "Install buffer-local face remappings for Org display items."
  (mapc #'face-remap-remove-relative org-display-items--remaps)
  (setq org-display-items--remaps nil)
  (when (fboundp 'org-presentation--local-faces)
    (org-presentation--local-faces))
  (setq org-display-items--remaps
        (mapcar (lambda (entry)
                  (face-remap-add-relative (car entry) (cdr entry)))
                org-display-items--roles)))

;;;###autoload
(defun org-display-items--teardown ()
  "Remove buffer-local face remappings installed for Org display items."
  (mapc #'face-remap-remove-relative org-display-items--remaps)
  (setq org-display-items--remaps nil))

(provide 'org-display-items)
;;; org-display-items.el ends here
