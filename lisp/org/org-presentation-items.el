;;; org-presentation-items.el --- Editable Org tasks and metadata  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(require 'org)
(require 'custom)
(require 'cl-lib)
(require 'face-remap)
(require 'org-presentation)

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

(defconst org-presentation-items--roles
  '((org-modern-todo org-headline-done org-presentation-items-secondary)
    (org-modern-todo org-todo org-presentation-items-open)
    (org-modern-todo org-done org-presentation-items-done)
    (org-modern-progress org-checkbox-statistics-todo org-presentation-items-secondary)
    (org-modern-progress org-checkbox-statistics-done org-presentation-items-done)
    (org-modern-priority org-priority org-presentation-items-priority)
    (org-modern-tag org-tag org-presentation-items-secondary)
    (org-modern-timestamp org-date org-presentation-items-date)
    (org-modern-keyword org-special-keyword org-presentation-items-secondary)
    (org-modern-keyword org-drawer org-presentation-items-secondary)))

(defvar-local org-presentation-items--remaps nil)
(defvar-local org-presentation-items--boxes nil)
(defvar-local org-presentation-items--bullets nil)

(defun org-presentation-items--option (option &optional fallback)
  (if (boundp option) (symbol-value option) fallback))

(defun org-presentation-items--face (pos)
  (let ((face (get-text-property pos 'face)))
    (if (consp face) (car face) face)))

(defun org-presentation-items--glyphs (option defaults)
  "Use DEFAULTS unless the user customized the glyph map OPTION."
  (let* ((value (org-presentation-items--option option defaults))
         (map (if (custom--standard-value-p option value) defaults value)))
    (cl-loop for (key . glyph) in map
             when (and (stringp glyph) (not (string-empty-p glyph)))
             collect (let ((text (copy-sequence glyph))
                           (face (pcase key
                                   (?X 'org-presentation-items-done)
                                   ((guard (and (eq option 'org-modern-checkbox) (eq key ?-)))
                                    'org-presentation-items-open)
                                   (_ 'org-presentation-items-secondary))))
                       (add-face-text-property 0 (length text) face t text)
                       (cons key text)))))

(defun org-presentation-items--display (beg end glyph)
  (when (and glyph (not (text-property-not-all beg end 'display nil)))
    (add-text-properties beg end (list 'display glyph 'org-presentation-items glyph))
    t))

(defun org-presentation-items--clear (beg end &optional _loud)
  "Remove only our glyphs from BEG to END, preserving other display properties."
  (with-silent-modifications
    (while (setq beg (text-property-not-all beg end 'org-presentation-items nil))
      (let* ((glyph (get-text-property beg 'org-presentation-items))
             (next (next-single-property-change beg 'org-presentation-items nil end))
             (stop (next-single-property-change beg 'display nil next)))
        (remove-list-of-text-properties
         beg stop (if (eq glyph (get-text-property beg 'display))
                      '(org-presentation-items display)
                    '(org-presentation-items)))
        (setq beg stop)))))

(defun org-presentation-items--list ()
  "Let a styled checkbox stand in for an unordered bullet, never a number."
  (let* ((beg (match-beginning 1))
         (char (char-after beg))
         (box (match-beginning 3)))
    (unless (or (org-presentation-items--face beg) (get-text-property beg 'src-block)
                (and (eq char ?*) (= beg (match-beginning 0))))
      (let ((styled (and box (eq (org-presentation-items--face box) 'org-checkbox)
                         (org-presentation-items--display
                          box (match-end 3)
                          (alist-get (char-after (1+ box)) org-presentation-items--boxes)))))
        (when (memq char '(?- ?+ ?*))
          (if (and styled (= box (match-end 1)))
              (org-presentation-items--display beg box "")
            (org-presentation-items--display beg (1+ beg)
                                             (alist-get char org-presentation-items--bullets)))))))
  nil)

(declare-function org-presentation-blocks--delimiter "org-presentation-blocks" (beg end label))

(defun org-presentation-items--metadata ()
  (when (and (eq (org-presentation-items--face (match-beginning 1)) 'org-meta-line)
             (org-presentation-items--option 'org-modern-keyword t))
    (add-face-text-property (match-beginning 1) (match-end 1) 'org-presentation-items-secondary)
    (let ((keyword (match-string-no-properties 1)))
      (when (and (bound-and-true-p org-presentation-blocks-mode)
                 (> (length keyword) 8) (string-prefix-p "#+attr_" keyword t))
        (org-presentation-blocks--delimiter
         (match-beginning 1) (match-end 1) (upcase (substring keyword 7 -1)))))
    (when (eq (org-presentation-items--face (match-beginning 2)) 'org-meta-line)
      (add-face-text-property
       (match-beginning 2) (match-end 2)
       (if (string-prefix-p "#+attr_" (match-string-no-properties 1) t)
           'org-presentation-items-secondary 'default))))
  nil)

(defun org-presentation-items--custom-face (beg end key faces)
  (when-let* ((face (or (cdr (assoc key faces)) (alist-get t faces))))
    (add-face-text-property beg end face)))

(defun org-presentation-items--customize (end)
  "Apply explicit task, priority and tag faces to Org's runs up to END."
  (let ((beg (point))
        (todos (bound-and-true-p org-modern-todo-faces))
        (priorities (bound-and-true-p org-modern-priority-faces))
        (tags (bound-and-true-p org-modern-tag-faces)))
    (when (or todos priorities tags)
      (while (< beg end)
        (let ((next (next-single-property-change beg 'face nil end)))
          (pcase (org-presentation-items--face beg)
            ((or 'org-todo 'org-done)
             (when (and todos (org-presentation-items--option 'org-modern-todo t))
               (org-presentation-items--custom-face
                beg next (buffer-substring-no-properties beg next) todos)))
            ('org-priority
             (when (and priorities (>= (- next beg) 4)
                        (org-presentation-items--option 'org-modern-priority t))
               (let ((value (buffer-substring-no-properties (+ beg 2) (1- next))))
                 (org-presentation-items--custom-face
                  beg next (org-priority-to-value value) priorities))))
            ('org-tag
             (when (and tags (org-presentation-items--option 'org-modern-tag t))
               (goto-char beg)
               (while (re-search-forward "[^: \t\n]+" next t)
                 (org-presentation-items--custom-face
                  (match-beginning 0) (point) (match-string-no-properties 0) tags)))))
          (setq beg next))))))

(defun org-presentation-items--rule ()
  (let* ((beg (match-beginning 1))
         (rule (org-presentation-items--option 'org-modern-horizontal-rule t)))
    (when (and rule (not (org-presentation-items--face beg))
               (not (get-text-property beg 'src-block))
               (org-presentation-items--display
                beg (match-end 1) (if (eq rule t) '(space :width text :rule hairline) rule)))
      'romacs-ui-rule)))

(defun org-presentation-items--tag-gap ()
  "Make existing tag padding line up across differently sized headings."
  (when (and (org-presentation-items--option 'org-modern-tag t)
             (not (get-text-property (match-beginning 0) 'src-block)))
    (let ((beg (match-beginning 1)))
      (save-excursion
        (goto-char beg)
        (skip-chars-backward " \t")
        (when (and (> (- beg (point)) 2) (integerp org-tags-column)
                   (not (zerop org-tags-column)))
          (org-presentation-items--display
           (point) beg `(space :align-to ,(if (> org-tags-column 0) org-tags-column
                                            (- (- org-tags-column)
                                               (string-width (match-string-no-properties 1))))))))))
  nil)

(defconst org-presentation-items--keywords
  `((,org-tag-line-re (0 (org-presentation-items--tag-gap)))
    (,org-list-full-item-re (0 (org-presentation-items--list)))
    (,(rx bol (* blank) (group (>= 5 "-")) (* blank) eol) (1 (org-presentation-items--rule)))
    (,(rx bol (* blank) (group "#+" (+ (any alnum "_-")) ":") (* blank) (group (* nonl)))
     (0 (org-presentation-items--metadata)))
    (,(rx "[" (= 4 digit) "-" (+ (not (any "]\n"))) "]")
     (0 (and (eq (org-presentation-items--face (match-beginning 0)) 'org-date)
             (org-presentation-items--option 'org-modern-timestamp t)
             'org-presentation-items-secondary) prepend))
    (org-presentation-items--customize)))

(defvar org-presentation-items-mode)

(defun org-presentation-items--leave ()
  (unless (and (buffer-base-buffer)
               (buffer-local-value 'org-presentation-items-mode (buffer-base-buffer)))
    (save-restriction
      (widen)
      (org-presentation-items--clear (point-min) (point-max)))))

(define-minor-mode org-presentation-items-mode
  "Style Org tasks, lists and metadata in this buffer, keeping syntax editable."
  :group 'org
  (mapc #'face-remap-remove-relative org-presentation-items--remaps)
  (setq org-presentation-items--remaps nil)
  (font-lock-remove-keywords nil org-presentation-items--keywords)
  (if (not org-presentation-items-mode)
      (progn
        (remove-hook 'change-major-mode-hook #'org-presentation-items--leave t)
        (remove-function (local 'font-lock-unfontify-region-function) #'org-presentation-items--clear)
        (org-presentation-items--leave))
    (org-presentation--local-faces)
    (setq org-presentation-items--boxes
          (org-presentation-items--glyphs 'org-modern-checkbox '((?X . "☑") (?- . "◩") (?\s . "□")))
          org-presentation-items--bullets
          (org-presentation-items--glyphs 'org-modern-list '((?- . "–") (?+ . "•") (?* . "◦"))))
    (dolist (face '(org-code org-verbatim))
      (push (face-remap-add-relative face 'org-presentation-items-code) org-presentation-items--remaps))
    (push (face-remap-add-relative 'org-link 'org-presentation-items-link) org-presentation-items--remaps)
    (pcase-dolist (`(,option ,face ,role) org-presentation-items--roles)
      (when (org-presentation-items--option option t)
        (push (face-remap-add-relative face role) org-presentation-items--remaps)))
    (add-hook 'change-major-mode-hook #'org-presentation-items--leave nil t)
    (add-function :before (local 'font-lock-unfontify-region-function) #'org-presentation-items--clear)
    (font-lock-add-keywords nil org-presentation-items--keywords 'append))
  (org-with-wide-buffer (font-lock-flush)))

(provide 'org-presentation-items)
;;; org-presentation-items.el ends here
