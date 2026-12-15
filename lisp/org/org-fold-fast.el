;;; org-fold-fast.el --- Fast paths for Org folding and font-lock -*- lexical-binding: t; -*-

;; Copyright (C) 2026 Free Software Foundation, Inc.
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; Focused fast-path helpers for `org-fold-core', `org-src', and Org's
;; font-lock matchers.  Every helper preserves exact GNU Emacs observable
;; semantics: text properties, faces, match-data, narrowing, indirect
;; buffers, undo-in-progress, and `:fragile' / sticky folding behavior.

;;; Code:

(defvar org-fold-core-style)
(defvar org-fold-core--specs)
(defvar org-fold-core--spec-list)
(defvar org-fold-core--optimize-for-huge-buffers)
(defvar org-fold-core--indirect-buffers)
(defvar org-fold-core--ignore-modifications)
(defvar org-fold-core--ignore-fragility-checks)
(defvar org-fold-core--suppress-folding-fix)
(defvar org-fold-core--last-buffer-chars-modified-tick)
(defvar org-fold-core-extend-changed-region-functions)

(defvar org-src-content-indentation)
(defvar org-emphasis-regexp-components)
(defvar org-emphasis-alist)
(defvar org-emph-re)
(defvar org-verbatim-re)
(defvar org-outline-regexp-bol)
(defvar org-element-paragraph-separate)
(defvar org-hide-emphasis-markers)
(defvar org-highlight-links)
(defvar org-link-any-re)
(defvar org-link-types-re)
(defvar org-link-parameters)
(defvar org-link-descriptive)
(defvar org-link-abbrev-alist)
(defvar org-link-abbrev-alist-local)
(defvar org-link-translation-function)
(defvar org-target-link-regexp)
(defvar org-mouse-map)
(defvar flyspell-mode)

(declare-function org-fold-core-folding-spec-list "org-fold-core" (&optional buffer))
(declare-function org-fold-core--property-symbol-get-create "org-fold-core" (spec &optional buffer return-only))
(declare-function org-fold-core-get-folding-spec-property "org-fold-core" (spec-or-alias property))
(declare-function org-fold-core-get-folding-spec "org-fold-core" (&optional spec-or-alias pom))
(declare-function org-fold-core-folded-p "org-fold-core" (&optional pos spec-or-alias))
(declare-function org-fold-core-region-folded-p "org-fold-core" (beg end &optional spec-or-alias))
(declare-function org-fold-core-get-region-at-point "org-fold-core" (&optional spec-or-alias pom))
(declare-function org-fold-core-next-folding-state-change "org-fold-core" (&optional spec-or-alias pos limit previous-p))
(declare-function org-fold-core-region "org-fold-core" (from to flag &optional spec-or-alias))
(declare-function org-fold-core--region-delayed "org-fold-core" (from to flag &optional spec-or-alias))
(declare-function org-src-preserve-indentation-p "org-src" (&optional node))
(declare-function org-current-text-indentation "org-macs" ())
(declare-function org-match-line "org-macs" (regexp))
(declare-function org-at-comment-p "org" ())
(declare-function org-rear-nonsticky-at "org" (pos))
(declare-function org-remove-flyspell-overlays-in "org-compat" (beg end))
(declare-function org-element-link-parser "org-element" ())
(declare-function org-element-property "org-element-ast"
                  (property node &optional dflt force-undefer))
(declare-function org-link-expand-abbrev "ol" (link))

;;;; Folding caches and `org-fold-core--fix-folded-region' fast path

(defvar org-fold-fast--global-prop-cache (make-hash-table :test 'eq)
  "Map folding spec symbol -> global property symbol for overlay style.")

(defvar-local org-fold-fast--spec-entries-cache nil
  "Per-buffer cache: (BUF STYLE OPT SPECS ENTRIES).
Each entry is (SPEC PROP FRONT-STICKY . REAR-STICKY).")

(defvar-local org-fold-fast--fragile-cache nil
  "Per-buffer cache: (BUF STYLE OPT SPECS ENTRIES).
Each entry is (SPEC PROP . FRAGILE-FN) for specs with non-nil `:fragile'.")

(defun org-fold-fast--invalidate-caches ()
  "Invalidate per-buffer folding metadata caches in current and indirect buffers."
  (setq org-fold-fast--spec-entries-cache nil
        org-fold-fast--fragile-cache nil)
  (when (or (buffer-base-buffer) org-fold-core--indirect-buffers)
    (let* ((base (or (buffer-base-buffer) (current-buffer)))
           (bufs (cons base (buffer-local-value
                             'org-fold-core--indirect-buffers base))))
      (dolist (buf bufs)
        (when (buffer-live-p buf)
          (with-current-buffer buf
            (setq org-fold-fast--spec-entries-cache nil
                  org-fold-fast--fragile-cache nil)))))))

(defun org-fold-fast--cache-valid-p (cache)
  "Return non-nil if CACHE matches current buffer and folding state."
  (and cache
       (eq (nth 0 cache) (current-buffer))
       (eq (nth 1 cache) org-fold-core-style)
       (eq (nth 2 cache) org-fold-core--optimize-for-huge-buffers)
       (eq (nth 3 cache) org-fold-core--specs)))

(defun org-fold-fast--spec-entries ()
  "Return cached (SPEC PROP FRONT-STICKY . REAR-STICKY) list for current buffer."
  (if (org-fold-fast--cache-valid-p org-fold-fast--spec-entries-cache)
      (nth 4 org-fold-fast--spec-entries-cache)
    (let (entries)
      (dolist (spec (org-fold-core-folding-spec-list))
        (let* ((prop (org-fold-core--property-symbol-get-create spec nil t))
               (alist (cdr (assq spec org-fold-core--specs)))
               (front (cdr (assq :front-sticky alist)))
               (rear (cdr (assq :rear-sticky alist))))
          (push (cons spec (cons prop (cons front rear))) entries)))
      (setq entries (nreverse entries)
            org-fold-fast--spec-entries-cache
            (list (current-buffer) org-fold-core-style
                  org-fold-core--optimize-for-huge-buffers
                  org-fold-core--specs entries))
      entries)))

(defun org-fold-fast--fragile-entries ()
  "Return cached (SPEC PROP . FRAGILE-FN) list for specs with `:fragile'."
  (if (org-fold-fast--cache-valid-p org-fold-fast--fragile-cache)
      (nth 4 org-fold-fast--fragile-cache)
    (let (entries)
      (dolist (spec (org-fold-core-folding-spec-list))
        (let ((fragile (cdr (assq :fragile (cdr (assq spec org-fold-core--specs))))))
          (when fragile
            (push (cons spec
                        (cons (org-fold-core--property-symbol-get-create spec nil t)
                              fragile))
                  entries))))
      (setq entries (nreverse entries)
            org-fold-fast--fragile-cache
            (list (current-buffer) org-fold-core-style
                  org-fold-core--optimize-for-huge-buffers
                  org-fold-core--specs entries))
      entries)))

(defun org-fold-fast--prop-symbol (spec)
  "Return read-only folding property symbol for SPEC in current buffer."
  (if (and (eq org-fold-core-style 'overlays)
           (null org-fold-core--optimize-for-huge-buffers))
      (or (gethash spec org-fold-fast--global-prop-cache)
          (puthash spec (org-fold-core--property-symbol-get-create spec nil t)
                   org-fold-fast--global-prop-cache))
    (or (cadr (assq spec (org-fold-fast--spec-entries)))
        (org-fold-core--property-symbol-get-create spec nil t))))

(defun org-fold-fast--get-folding-spec-at (spec pos)
  "Return folding state for resolved SPEC (`all', nil, or symbol) at POS."
  (let ((tp (eq org-fold-core-style 'text-properties)))
    (if (and spec (not (eq spec 'all)))
        (let ((prop (org-fold-fast--prop-symbol spec)))
          (if tp (get-text-property pos prop) (get-char-property pos prop)))
      (catch :single-spec
        (let (result)
          (dolist (lspec (org-fold-core-folding-spec-list))
            (let* ((prop (org-fold-fast--prop-symbol lspec))
                   (val (if tp (get-text-property pos prop)
                          (get-char-property pos prop))))
              (when (and val (null spec)) (throw :single-spec val))
              (when val (push val result))))
          (nreverse result))))))

(defun org-fold-fast--reveal-undo-folds (spec p-from p-to)
  "Reveal folds of SPEC adjacent to undone deletion at P-FROM and P-TO."
  (let ((lregion (org-fold-core-get-region-at-point spec p-from))
        (rregion (org-fold-core-get-region-at-point spec p-to)))
    (if (and lregion rregion)
        (org-fold-core-region (car lregion) (cdr rregion) nil spec)
      (when lregion
        (org-fold-core-region (car lregion) (cdr lregion) nil spec))
      (when rregion
        (org-fold-core-region (car rregion) (cdr rregion) nil spec)))))

(defun org-fold-fast--fix-insert-spec
    (from to pmin pmax p-from p-to spec prop front-sticky rear-sticky
          at-from at-ins at-to)
  "Apply sticky/reveal rules for SPEC on text-property insert FROM..TO."
  (let ((region-folded (and at-ins (not (text-property-any from to prop nil)))))
    (when (and (or (eq from pmin) (not at-from))
               (or (eq to pmax) (not at-to))
               region-folded)
      (org-fold-core-region from to nil spec)
      (setq region-folded nil
            at-from (get-text-property p-from prop)
            at-to (get-text-property p-to prop)))
    (unless region-folded
      (when undo-in-progress
        (org-fold-fast--reveal-undo-folds spec p-from p-to))
      (when (and (or at-from (eq from pmin))
                 (or at-to (eq to pmax))
                 (or at-from at-to)
                 (eq at-to at-from)
                 (or front-sticky rear-sticky))
        (unless (and (eq from pmin) (eq to pmax))
          (org-fold-core-region from to t (or at-from at-to))))
      (when (and at-from rear-sticky)
        (org-fold-core-region from to t at-from))
      (when (and at-to (not (eq to pmax)) front-sticky)
        (org-fold-core-region from to t at-to)))))

(defun org-fold-fast--fix-insert-buffer-fallback (from to)
  "Fallback text-property insert fix when FROM..TO is outside narrowing."
  (dolist (spec (org-fold-core-folding-spec-list))
    (when (and (or (eq from (point-min))
                   (not (org-fold-core-folded-p (1- from) spec)))
               (or (eq to (point-max))
                   (not (org-fold-core-folded-p to spec)))
               (org-fold-core-region-folded-p from to spec))
      (org-fold-core-region from to nil spec))
    (unless (org-fold-core-region-folded-p from to spec)
      (let* ((p-to (min to (1- (point-max))))
             (p-from (max (point-min) (1- from)))
             (spec-to (org-fold-core-get-folding-spec spec p-to))
             (spec-from (org-fold-core-get-folding-spec spec p-from)))
        (when undo-in-progress
          (org-fold-fast--reveal-undo-folds spec p-from p-to))
        (when (and (or spec-from (eq from (point-min)))
                   (or spec-to (eq to (point-max)))
                   (or spec-from spec-to)
                   (eq spec-to spec-from)
                   (or (org-fold-core-get-folding-spec-property spec :front-sticky)
                       (org-fold-core-get-folding-spec-property spec :rear-sticky)))
          (unless (and (eq from (point-min)) (eq to (point-max)))
            (org-fold-core-region from to t (or spec-from spec-to))))
        (when (and spec-from (org-fold-core-get-folding-spec-property spec-from :rear-sticky))
          (org-fold-core-region from to t spec-from))
        (when (and spec-to (not (eq to (point-max)))
                   (org-fold-core-get-folding-spec-property spec-to :front-sticky))
          (org-fold-core-region from to t spec-to))))))

(defun org-fold-fast--fix-insert-buffer (from to)
  "Fix text-property folds around insertion FROM..TO in current buffer."
  (let ((pmin (point-min))
        (pmax (point-max)))
    (if (not (and (< pmin pmax) (<= pmin from) (< from to) (<= to pmax)))
        (org-fold-fast--fix-insert-buffer-fallback from to)
      (let ((p-from (max pmin (1- from)))
            (p-to (min to (1- pmax))))
        (when (or (text-properties-at p-from)
                  (text-properties-at from)
                  (text-properties-at p-to))
          (dolist (entry (org-fold-fast--spec-entries))
            (let* ((spec (car entry))
                   (prop (cadr entry))
                   (at-from (get-text-property p-from prop))
                   (at-ins (get-text-property from prop))
                   (at-to (get-text-property p-to prop)))
              (when (or at-from at-ins at-to)
                (org-fold-fast--fix-insert-spec
                 from to pmin pmax p-from p-to
                 spec prop (caddr entry) (cdddr entry)
                 at-from at-ins at-to)))))))))

(defun org-fold-fast--check-fragile-spec (from to spec fragile-fn)
  "Run FRAGILE-FN over all SPEC folds overlapping FROM..TO in widened buffer."
  (save-excursion
    (let ((local-from from)
          (local-to to)
          (region-from (org-fold-core-get-region-at-point spec (max (point-min) (1- from))))
          (region-to (org-fold-core-get-region-at-point spec (min to (1- (point-max))))))
      (when region-from (setq local-from (car region-from)))
      (when region-to (setq local-to (cdr region-to)))
      (let ((pos local-from))
        (unless (org-fold-core-get-folding-spec spec pos)
          (setq pos (org-fold-core-next-folding-state-change spec pos local-to)))
        (while (< pos local-to)
          (save-match-data
            (let ((fold-begin (and (org-fold-core-get-folding-spec spec pos) pos))
                  (fold-end (org-fold-core-next-folding-state-change spec pos local-to)))
              (when (and fold-begin fold-end
                         (save-excursion
                           (funcall fragile-fn (cons fold-begin fold-end) spec)))
                (org-fold-core--region-delayed fold-begin fold-end nil))))
          (setq pos (org-fold-core-next-folding-state-change spec pos local-to)))))))

(defun org-fold-fast--check-fragile-overlays (from to ovs fragile)
  "Run fragility checks for FRAGILE specs present on overlays OVS."
  (dolist (entry fragile)
    (let ((prop (cadr entry))
          (found nil))
      (dolist (ov ovs)
        (when (and (not found) (overlay-get ov prop))
          (setq found t)))
      (when found
        (org-fold-fast--check-fragile-spec from to (car entry) (cddr entry))))))

(defun org-fold-fast--check-fragile-buffer (from to)
  "Check fragile folds overlapping FROM..TO in current buffer."
  (when-let* ((fragile (org-fold-fast--fragile-entries)))
    (save-restriction
      (widen)
      (let ((pmin (point-min))
            (pmax (point-max)))
        (when (< pmin pmax)
          (let ((scan-from (min pmax (max pmin (1- from))))
                (scan-to (max pmin (min pmax (1+ (max from to))))))
            (if (eq org-fold-core-style 'overlays)
                (when-let* ((ovs (overlays-in scan-from scan-to)))
                  (org-fold-fast--check-fragile-overlays from to ovs fragile))
              (dolist (entry fragile)
                (when (text-property-not-all scan-from scan-to (cadr entry) nil)
                  (org-fold-fast--check-fragile-spec
                   from to (car entry) (cddr entry)))))))))))

;;;; Src-block fontification helpers

(defun org-fold-fast--same-major-mode-p (current target)
  "Return non-nil if CURRENT major mode satisfies TARGET.
Follows `major-mode-remap' and symbol alias chains."
  (or (eq current target)
      (and (fboundp 'major-mode-remap)
           (eq current (major-mode-remap target)))
      (let ((sym target) (depth 0))
        (while (and (< depth 8) (symbolp sym) (fboundp sym)
                    (symbolp (symbol-function sym)))
          (setq sym (symbol-function sym)
                depth (1+ depth)))
        (eq current sym))))

(defun org-fold-fast--fontify-src-tabs (start end native-tab-width)
  "Display native tab indentation in src block START..END as spaces.
Computes `indent-offset' lazily on the first tab match."
  (save-excursion
    (goto-char start)
    (let (indent-offset)
      (while (re-search-forward "^[ ]*\t" end t)
        (unless indent-offset
          (setq indent-offset
                (save-excursion
                  (goto-char start)
                  (if (org-src-preserve-indentation-p) 0
                    (+ (progn (backward-char)
                              (org-current-text-indentation))
                       org-src-content-indentation)))))
        (let* ((b (and (eq indent-offset (move-to-column indent-offset))
                       (point)))
               (e (progn (skip-chars-forward "\t") (point)))
               (s (and b (make-string (* (- e b) native-tab-width) ? ))))
          (when (and b (< b e)) (add-text-properties b e `(display ,s)))
          (forward-char))))))

;;;; Org font-lock helpers (`org-do-emphasis-faces' and `org-activate-links')

(defvar org-fold-fast--emph-quick-re-cache nil
  "Cons (PRE-STR . QUICK-RE) caching the quick emphasis search regexp.")

(defvar org-fold-fast--para-sep-cache nil
  "Cons (REGEXP . STANDARD-P) caching `org-element-paragraph-separate'.")

(defun org-fold-fast--emph-quick-re ()
  "Return cached quick emphasis search regexp."
  (let ((pre (car org-emphasis-regexp-components)))
    (if (and org-fold-fast--emph-quick-re-cache
             (equal pre (car org-fold-fast--emph-quick-re-cache)))
        (cdr org-fold-fast--emph-quick-re-cache)
      (let ((re (format "\\([%s]\\|^\\)\\([~=*/_+]\\)" pre)))
        (setq org-fold-fast--emph-quick-re-cache (cons pre re))
        re))))

(defun org-fold-fast--std-para-sep-p ()
  "Return non-nil if `org-element-paragraph-separate' has its standard structure."
  (let ((re org-element-paragraph-separate))
    (if (and org-fold-fast--para-sep-cache
             (eq re (car org-fold-fast--para-sep-cache)))
        (cdr org-fold-fast--para-sep-cache)
      (let ((std (and (stringp re)
                      (string-prefix-p
                       "^\\(?:\\*+ \\|\\[fn:[-_[:word:]]+\\]\\|%%(\\|[ \t]*\\(?:$"
                       re))))
        (setq org-fold-fast--para-sep-cache (cons re std))
        std))))

(defvar org-fold-fast--emph-face-cache nil
  "Cons (ALIST . CHAR-MAP) mapping emphasis marker char -> (FACE . WRAPPED).")

(defun org-fold-fast--emph-face-map ()
  "Return cached alist mapping emphasis marker char to (FACE . WRAPPED)."
  (if (and org-fold-fast--emph-face-cache
           (eq org-emphasis-alist (car org-fold-fast--emph-face-cache)))
      (cdr org-fold-fast--emph-face-cache)
    (let (entries)
      (dolist (entry org-emphasis-alist)
        (when (and (stringp (car entry)) (= (length (car entry)) 1))
          (let* ((face (nth 1 entry))
                 (wrapped (if (and (listp face) (not (keywordp (car face))))
                              face
                            (list face))))
            (push (cons (aref (car entry) 0) (cons face wrapped)) entries))))
      (setq entries (nreverse entries)
            org-fold-fast--emph-face-cache (cons org-emphasis-alist entries))
      entries)))

(defun org-fold-fast--prepend-face (beg end face wrapped)
  "Prepend FACE (canonical list WRAPPED) to `face' property in BEG..END."
  (if (= (next-single-property-change beg 'face nil end) end)
      (let ((prev (get-text-property beg 'face)))
        (put-text-property
         beg end 'face
         (cond
          ((null prev) wrapped)
          ((or (not (listp prev))
               (keywordp (car prev))
               (memq (car prev) '(foreground-color background-color)))
           (append wrapped (list prev)))
          (t (append wrapped prev)))))
    (font-lock-prepend-text-property beg end 'face face)))

(defun org-fold-fast--emph-match-valid-p (marker-char verbatim? std-para)
  "Return non-nil if emphasis candidate at match-data is valid.
STD-PARA is non-nil when `org-element-paragraph-separate' is standard.
Leaves match-data set to the full emphasis match when valid."
  (save-excursion
    (goto-char (match-beginning 0))
    (and
     (not (and (eq marker-char ?+)
               (org-match-line "[ \t]*\\(|[-+]+|?\\|\\+[-+]+\\+\\)[ \t]*$")))
     (not (and (eq marker-char ?*)
               (save-excursion
                 (forward-char)
                 (skip-chars-backward "*")
                 (and (bolp) (looking-at-p org-outline-regexp-bol)))))
     (looking-at (if verbatim? org-verbatim-re org-emph-re))
     (let ((m2-beg (match-beginning 2))
           (m2-end (match-end 2))
           (eol (line-end-position)))
       (and
        ;; Table cell check at `(match-beginning 0)' (no extra save-excursion).
        (not (and (progn (forward-line 0)
                         (skip-chars-forward " \t")
                         (eq (char-after) ?|))
                  (string-match-p "|" (match-string-no-properties 4))))
        ;; Paragraph-separate check.
        (or (and std-para
                 (not (or (eq marker-char ?*) (eq marker-char ?+)))
                 (or (<= m2-end eol)
                     (progn (goto-char m2-beg)
                            (<= m2-end (line-end-position)))))
            (not (string-match-p org-element-paragraph-separate
                                 (match-string-no-properties 2)))))))))

(defun org-fold-fast--do-emphasis-faces (limit)
  "Fast implementation of `org-do-emphasis-faces' up to LIMIT."
  (let ((quick-re (org-fold-fast--emph-quick-re))
        (std-para (org-fold-fast--std-para-sep-p)))
    (catch :exit
      (while (re-search-forward quick-re limit t)
        (let* ((marker-char (char-after (match-beginning 2)))
               (verbatim? (or (eq marker-char ?~) (eq marker-char ?=))))
          (when (org-fold-fast--emph-match-valid-p marker-char verbatim? std-para)
            (let* ((pair (cdr (assq marker-char (org-fold-fast--emph-face-map))))
                   (m (if org-hide-emphasis-markers 4 2))
                   (m2-beg (match-beginning 2))
                   (m2-end (match-end 2)))
              (org-fold-fast--prepend-face
               (match-beginning m) (match-end m) (car pair) (cdr pair))
              (when verbatim?
                (when (bound-and-true-p flyspell-mode)
                  (org-remove-flyspell-overlays-in (match-beginning 0) (match-end 0)))
                (remove-text-properties m2-beg m2-end
                                        '(display t invisible t intangible t)))
              (add-text-properties m2-beg m2-end
                                   '(font-lock-multiline t org-emphasis t))
              (when (and org-hide-emphasis-markers
                         (not (org-at-comment-p)))
                (add-text-properties (match-end 4) (match-beginning 5) '(invisible t))
                (org-rear-nonsticky-at (match-beginning 5))
                (add-text-properties (match-beginning 3) (match-end 3) '(invisible t)))
              (throw :exit t))))))))

(defun org-fold-fast--expand-pure-abbrev (raw)
  "Expand bracket link RAW if its abbrev is pure; return `:fallback' otherwise."
  (if (not (or org-link-abbrev-alist-local org-link-abbrev-alist))
      raw
    (let* ((colon (string-search ":" raw))
           (key (if colon (substring raw 0 colon) raw))
           (as (or (assoc key org-link-abbrev-alist-local)
                   (assoc key org-link-abbrev-alist))))
      (cond
       ((not as) raw)
       ((and (stringp (cdr as))
             (not (string-match-p "%([^)]+)" (cdr as))))
        (org-link-expand-abbrev raw))
       (t :fallback)))))

(defun org-fold-fast--parse-bracket-link (raw)
  "Classify single-line unescaped bracket link RAW as (RAW TYPE PATH), or nil."
  (when (and (not (string-search "\n" raw))
             (not (string-search "\\" raw)))
    (save-match-data
      (setq raw (org-fold-fast--expand-pure-abbrev raw))
      (unless (eq raw :fallback)
        (cond
         ((or (file-name-absolute-p raw)
              (string-match-p "\\`\\.\\.?/" raw))
          nil)
         ((string-match org-link-types-re raw)
          (let ((type (match-string 1 raw)))
            (unless (string-prefix-p "file" type)
              (list raw type (substring raw (match-end 0))))))
         ((and (> (length raw) 1)
               (eq (aref raw 0) ?\()
               (eq (aref raw (1- (length raw))) ?\)))
          (list raw "coderef" (substring raw 1 -1)))
         ((eq (string-to-char raw) ?#)
          (list raw "custom-id" (substring raw 1)))
         (t (list raw "fuzzy" raw)))))))

(defun org-fold-fast--parse-link (start style)
  "Return (RAW-LINK TYPE PATH) for `org-link-any-re' match at START of STYLE."
  (or (and (not org-target-link-regexp)
           (not org-link-translation-function)
           (cond
            ((and (eq style 'plain) (match-beginning 8) (match-beginning 9))
             (let ((type (match-string-no-properties 8)))
               (unless (string-prefix-p "file" type)
                 (list (match-string-no-properties 0) type
                       (match-string-no-properties 9)))))
            ((and (eq style 'angle) (match-beginning 5) (match-beginning 6))
             (let ((type (match-string-no-properties 5))
                   (path (match-string-no-properties 6)))
               (unless (or (string-prefix-p "file" type)
                           (string-search "\n" path))
                 (list (buffer-substring-no-properties (match-beginning 5) (match-end 6))
                       type path))))
            ((and (eq style 'bracket) (match-beginning 2))
             (org-fold-fast--parse-bracket-link (match-string-no-properties 2)))))
      (let ((link-object (save-excursion
                           (goto-char start)
                           (save-match-data (org-element-link-parser)))))
        (list (org-element-property :raw-link link-object)
              (org-element-property :type link-object)
              (org-element-property :path link-object)))))

(defun org-fold-fast--link-para-sep-p (start end style)
  "Return non-nil if link START..END of STYLE matches paragraph separator."
  (if (and (org-fold-fast--std-para-sep-p)
           (not (eq style 'plain))
           (save-excursion (goto-char start) (<= end (line-end-position))))
      nil
    (string-match-p org-element-paragraph-separate
                    (buffer-substring-no-properties start end))))

(defun org-fold-fast--apply-link-props (start end vis-start vis-end style link type path)
  "Apply font-lock link properties for LINK (TYPE, PATH) on START..END."
  (let* ((params (cdr (assoc type org-link-parameters)))
         (face-spec (plist-get params :face))
         (face-property (cond ((functionp face-spec) (funcall face-spec path))
                              ((or (facep face-spec) (consp face-spec)) face-spec)
                              (t 'org-link)))
         (echo-spec (plist-get params :help-echo))
         (html-spec (plist-get params :htmlize-link))
         (properties
          (list 'mouse-face (or (plist-get params :mouse-face) 'highlight)
                'keymap (or (plist-get params :keymap) org-mouse-map)
                'help-echo (if (or (stringp echo-spec) (functionp echo-spec))
                               echo-spec
                             (concat "LINK: " link))
                'htmlize-link (if (functionp html-spec)
                                  (funcall html-spec)
                                (list :uri link))
                'font-lock-multiline t)))
    (when (bound-and-true-p flyspell-mode)
      (org-remove-flyspell-overlays-in start end))
    (org-rear-nonsticky-at end)
    (if (not (eq 'bracket style))
        (progn
          (add-face-text-property start end face-property)
          (add-text-properties start end properties))
      (remove-text-properties start end '(invisible nil))
      (let ((hidden (if org-link-descriptive
                        (cons 'invisible
                              (cons (or (plist-get params :display) 'org-link)
                                    properties))
                      properties)))
        (add-text-properties start vis-start hidden)
        (add-face-text-property start end face-property)
        (add-text-properties vis-start vis-end properties)
        (add-text-properties vis-end end hidden)
        (org-rear-nonsticky-at vis-start)
        (org-rear-nonsticky-at vis-end)))
    (let ((f (plist-get params :activate-func)))
      (when (functionp f)
        (funcall f start end path (eq style 'bracket))))))

(defun org-fold-fast--activate-links (limit)
  "Fast implementation of `org-activate-links' up to LIMIT."
  (catch :exit
    (while (re-search-forward org-link-any-re limit t)
      (let* ((start (match-beginning 0))
             (end (match-end 0))
             (vis-start (or (match-beginning 3) (match-beginning 2)))
             (vis-end (or (match-end 3) (match-end 2)))
             (style (cond ((eq ?< (char-after start)) 'angle)
                          ((eq ?\[ (char-after (1+ start))) 'bracket)
                          (t 'plain))))
        (if (and (memq style org-highlight-links)
                 (not (org-fold-fast--link-para-sep-p start end style))
                 (not (and (eq style 'plain)
                           (let ((face (get-text-property
                                        (max (1- start) (point-min)) 'face)))
                             (if (consp face) (memq 'org-tag face)
                               (eq 'org-tag face))))))
            (let ((parsed (org-fold-fast--parse-link start style)))
              (org-fold-fast--apply-link-props
               start end vis-start vis-end style
               (nth 0 parsed) (nth 1 parsed) (nth 2 parsed))
              (throw :exit t))
          (goto-char (1+ start)))))
    nil))

(provide 'org-fold-fast)
;;; org-fold-fast.el ends here
