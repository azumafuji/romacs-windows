;;; org-table-fast.el --- Fast display-width and table alignment helpers -*- lexical-binding: t; -*-

;; Copyright (C) 2026 Free Software Foundation, Inc.

;; This file is part of Romacs.
;;
;; Romacs is free software: you can redistribute it and/or modify
;; it under the terms of the GNU General Public License as published by
;; the Free Software Foundation, either version 3 of the License, or
;; (at your option) any later version.
;;
;; Romacs is distributed in the hope that it will be useful,
;; but WITHOUT ANY WARRANTY; without even the implied warranty of
;; MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
;; GNU General Public License for more details.
;;
;; You should have received a copy of the GNU General Public License
;; along with Romacs.  If not, see <https://www.gnu.org/licenses/>.

;;; Commentary:

;; Performance helpers for `org-string-width', `org-table-align',
;; `org-table--shrink-columns', and `org-table-recalculate'.
;; Preserves GNU Emacs observable behavior (text, text properties,
;; markers, overlays, narrowing, indirect buffers, custom faces,
;; invisibility specs, and display properties).

;;; Code:

(declare-function org-buffer-text-pixel-width "org-compat" ())
(declare-function org-string-width-invisibility-spec "org-macs" ())
(declare-function org-at-table-hline-p "org-table" ())
(declare-function org-table--shrink-field "org-table" (width align start end contents &optional invisibility-spec))

(defvar org-hide-emphasis-markers)
(defvar org-fontify-emphasized-text)
(defvar org-pretty-entities)
(defvar org-link-descriptive)
(defvar org-hide-macro-markers)
(defvar org-display-custom-times)
(defvar org-font-lock-hook)
(defvar org-font-lock-set-keywords-hook)
(defvar org-font-lock-keywords)
(defvar org-emphasis-alist)
(defvar font-lock-keywords-alist)
(defvar font-lock-ensure-function)
(defvar font-lock-fontify-region-function)
(defvar jit-lock-functions)
(defvar prettify-symbols-mode)
(defvar org-modern-mode)

;;; String Display Width

(defconst org-table-fast--safe-text-props
  '(face fontified font-lock-multiline font-lock-fontified
    wrap-prefix line-prefix org-emphasis org-category
    htmlize-link help-echo keymap mouse-face
    rear-nonsticky front-sticky org-linked-text intangible)
  "Text properties that cannot alter display width when `face' is overwritten.")

(defconst org-table-fast--ascii-probe
  (apply #'string (number-sequence 32 126))
  "All 95 printable ASCII characters used to detect fixed-width GUI faces.")

(defvar org-table-fast--width-buffer nil
  "Cached internal scratch buffer \" *Org string width*\".")

(defvar org-table-fast--face-cache nil
  "Bounded alist mapping (FRAME FACE FONT BOX) to (SYMBOL-WIDTH . FIXED-ASCII-P).")

(defun org-table-fast--pure-ascii-p (string)
  "Return non-nil when STRING consists solely of printable ASCII (0x20..0x7e)."
  (and (= (length string) (string-bytes string))
       (let ((case-fold-search nil))
         (not (string-match-p "[^ -~]" string)))))

(defun org-table-fast--prop-aliased-p (prop alias-alist)
  "Return non-nil if PROP is an alias target in ALIAS-ALIST."
  (let ((found nil))
    (while (and alias-alist (not found))
      (when (memq prop (cdr (car alias-alist)))
        (setq found t))
      (setq alias-alist (cdr alias-alist)))
    found))

(defun org-table-fast--width-scratch-buffer ()
  "Return live scratch buffer \" *Org string width*\" with static locals set."
  (if (buffer-live-p org-table-fast--width-buffer)
      org-table-fast--width-buffer
    (let ((buf (get-buffer-create " *Org string width*" t)))
      (with-current-buffer buf
        (setq-local display-line-numbers nil)
        (setq-local line-prefix nil)
        (setq-local wrap-prefix nil))
      (setq org-table-fast--width-buffer buf))))

(defun org-table-fast--measure-buffer-px (buf string face pixels inv-spec alias-alist)
  "Insert STRING into BUF and return its pixel width via the layout engine."
  (with-current-buffer buf
    (when display-line-numbers (setq-local display-line-numbers nil))
    (when line-prefix (setq-local line-prefix nil))
    (when wrap-prefix (setq-local wrap-prefix nil))
    (unless (eq buffer-invisibility-spec inv-spec)
      (setq-local buffer-invisibility-spec inv-spec))
    (unless (eq char-property-alias-alist alias-alist)
      (setq-local char-property-alias-alist alias-alist))
    (with-silent-modifications
      (erase-buffer)
      (insert string)
      (remove-text-properties (point-min) (point-max)
                              '(wrap-prefix t line-prefix t))
      (unless pixels
        (put-text-property (point-min) (point-max) 'face face))
      (org-buffer-text-pixel-width))))

(defun org-table-fast--measure-sample (buf sample face)
  "Measure pixel width of ASCII SAMPLE with FACE in scratch buffer BUF."
  (with-current-buffer buf
    (with-silent-modifications
      (erase-buffer)
      (insert sample)
      (put-text-property (point-min) (point-max) 'face face)
      (org-buffer-text-pixel-width))))

(defun org-table-fast--probe-gui-face (face box-attr)
  "Measure (SYMBOL-WIDTH . FIXED-ASCII-P) for GUI FACE."
  (let* ((buf (org-table-fast--width-scratch-buffer))
         (wa (org-table-fast--measure-sample buf "a" face))
         (fixed
          (and (> wa 0)
               (null box-attr)
               (= (org-table-fast--measure-sample buf "aa" face) (* 2 wa))
               (= (org-table-fast--measure-sample buf "i" face) wa)
               (= (org-table-fast--measure-sample buf "W" face) wa)
               (= (org-table-fast--measure-sample buf " " face) wa)
               (= (org-table-fast--measure-sample buf "0" face) wa)
               (= (org-table-fast--measure-sample buf org-table-fast--ascii-probe face)
                  (* 95 wa)))))
    (cons wa fixed)))

(defun org-table-fast--face-metrics (face)
  "Return (SYMBOL-WIDTH . FIXED-ASCII-P) for FACE, or nil if uncacheable."
  (cond
   ((or standard-display-table default-text-properties
        (and char-property-alias-alist
             (org-table-fast--prop-aliased-p 'face char-property-alias-alist)))
    nil)
   ((not (display-graphic-p))
    (let ((cw (frame-char-width)))
      (and (> cw 0) (cons cw t))))
   ((and (symbolp face) (facep face))
    (let ((font (face-font face)))
      (when font
        (let* ((box (face-attribute face :box nil t))
               (key (list (selected-frame) face font box))
               (hit (assoc key org-table-fast--face-cache)))
          (if hit
              (cdr hit)
            (let ((val (org-table-fast--probe-gui-face face box)))
              (when (>= (length org-table-fast--face-cache) 32)
                (setq org-table-fast--face-cache
                      (butlast org-table-fast--face-cache 16)))
              (push (cons key val) org-table-fast--face-cache)
              val))))))))

(defun org-table-fast--scan-span-props (plist alias-alist)
  "Check PLIST for width-safe properties; return (OK . INVIS-VALUE)."
  (let ((ok t)
        (inv nil))
    (while (and plist ok)
      (let ((k (car plist))
            (v (cadr plist)))
        (cond
         ((eq k 'invisible)
          (setq inv v))
         ((and (memq k org-table-fast--safe-text-props)
               (or (null alias-alist)
                   (not (org-table-fast--prop-aliased-p k alias-alist)))))
         (t (setq ok nil))))
      (setq plist (cddr plist)))
    (cons ok inv)))

(defun org-table-fast--ascii-span-width (string &optional invisibility-spec allow-invis)
  "Compute display width of pure printable ASCII STRING, or nil to fall back.
When ALLOW-INVIS is nil, any non-nil `invisible' property causes a fallback."
  (let ((len (length string)))
    (if (and (null (text-properties-at 0 string))
             (null (next-property-change 0 string)))
        len
      (let ((pos 0)
            (width 0)
            (spec invisibility-spec)
            (alias char-property-alias-alist)
            (ok t))
        (while (and pos ok)
          (let* ((next (or (next-property-change pos string) len))
                 (scan (org-table-fast--scan-span-props
                        (text-properties-at pos string) alias))
                 (inv (cdr scan)))
            (if (not (car scan))
                (setq ok nil)
              (cond
               ((null inv)
                (setq width (+ width (- next pos))))
               ((or (not allow-invis) (integerp inv) (markerp inv))
                (setq ok nil))
               (t
                (unless spec
                  (setq spec (org-string-width-invisibility-spec)))
                (let ((hidden (let ((buffer-invisibility-spec spec))
                                (invisible-p inv))))
                  (cond ((null hidden)
                         (setq width (+ width (- next pos))))
                        ((eq hidden t) nil)
                        (t (setq ok nil)))))))
            (setq pos (and (< next len) next))))
        (and ok width)))))

(defun org-table-fast-string-width (string &optional pixels default-face invisibility-spec)
  "Fast implementation of `org-string-width' for Emacs 28+."
  (if (= (length string) 0)
      0
    (let* ((face (or default-face 'default))
           (metrics (and (not pixels) (org-table-fast--face-metrics face)))
           (fast (and (cdr metrics)
                      (org-table-fast--pure-ascii-p string)
                      (org-table-fast--ascii-span-width string invisibility-spec t))))
      (or fast
          (let* ((buf (org-table-fast--width-scratch-buffer))
                 (spec (or invisibility-spec (org-string-width-invisibility-spec)))
                 (px (org-table-fast--measure-buffer-px
                      buf string face pixels spec char-property-alias-alist)))
            (if pixels
                px
              (let ((sym-w (or (car metrics)
                               (org-table-fast--measure-sample buf "a" face))))
                (round px sym-w))))))))

;;; Table Font-Lock Elision

(defvar-local org-table-fast--fl-cache nil
  "Cached table font-lock state vector for `org-table-align'.")

(defun org-table-fast--fl-cache-hit-p (beg end)
  "Return non-nil if [BEG, END] is covered by our unmodified font-lock cache."
  (let ((c org-table-fast--fl-cache))
    (and c
         (= (buffer-modified-tick) (aref c 0))
         (>= beg (aref c 1))
         (<= end (aref c 2))
         (eq org-hide-emphasis-markers (aref c 3))
         (eq org-fontify-emphasized-text (aref c 4))
         (eq org-emphasis-alist (aref c 5))
         (eq org-pretty-entities (aref c 6))
         (eq org-link-descriptive (aref c 7))
         (eq org-hide-macro-markers (aref c 8))
         (eq org-display-custom-times (aref c 9))
         (eq org-font-lock-hook (aref c 10))
         (eq font-lock-keywords (aref c 11))
         (equal (cdr (assq major-mode font-lock-keywords-alist)) (aref c 12))
         (equal (and (boundp 'jit-lock-functions) jit-lock-functions) (aref c 13))
         (eq (and (boundp 'font-lock-ensure-function) font-lock-ensure-function)
             (aref c 14))
         (eq (and (boundp 'font-lock-fontify-region-function)
                  font-lock-fontify-region-function)
             (aref c 15)))))

(defun org-table-fast-record-fl-cache (beg end)
  "Record that table [BEG, END] has up-to-date width-affecting properties."
  (setq org-table-fast--fl-cache
        (vector (buffer-modified-tick) beg end
                org-hide-emphasis-markers org-fontify-emphasized-text
                org-emphasis-alist org-pretty-entities
                org-link-descriptive org-hide-macro-markers
                org-display-custom-times org-font-lock-hook
                font-lock-keywords
                (copy-sequence (cdr (assq major-mode font-lock-keywords-alist)))
                (and (boundp 'jit-lock-functions) (copy-sequence jit-lock-functions))
                (and (boundp 'font-lock-ensure-function) font-lock-ensure-function)
                (and (boundp 'font-lock-fontify-region-function)
                     font-lock-fontify-region-function))))

(defun org-table-fast--standard-jit-lock-p ()
  "Return non-nil when `jit-lock-functions' has no extra fontifiers."
  (or (not (boundp 'jit-lock-functions))
      (let ((ok t)
            (fns jit-lock-functions))
        (while (and fns ok)
          (unless (memq (car fns) '(font-lock-fontify-region t))
            (setq ok nil))
          (setq fns (cdr fns)))
        ok)))

(defun org-table-fast--standard-emphasis-p ()
  "Return non-nil when `org-emphasis-alist' uses only standard marker chars."
  (let ((ok t)
        (alist org-emphasis-alist))
    (while (and alist ok)
      (unless (member (caar alist) '("*" "/" "_" "=" "~" "+"))
        (setq ok nil))
      (setq alist (cdr alist)))
    ok))

(defun org-table-fast--standard-org-font-lock-p ()
  "Return non-nil when buffer uses unmodified standard `org-mode' font-lock."
  (and (eq major-mode 'org-mode)
       (null org-font-lock-hook)
       (null org-font-lock-set-keywords-hook)
       (null (assq major-mode font-lock-keywords-alist))
       (eq (car-safe font-lock-defaults) 'org-font-lock-keywords)
       (org-table-fast--standard-jit-lock-p)
       (or (not (boundp 'font-lock-ensure-function))
           (eq font-lock-ensure-function #'jit-lock-fontify-now)
           (and (eq font-lock-ensure-function
                    (default-value 'font-lock-ensure-function))
                (not (symbolp font-lock-ensure-function))))
       (or (not (boundp 'font-lock-fontify-region-function))
           (eq font-lock-fontify-region-function #'font-lock-default-fontify-region))
       (not (or (assq 'invisible char-property-alias-alist)
                (assq 'display char-property-alias-alist)
                (assq 'composition char-property-alias-alist)))
       (not (bound-and-true-p prettify-symbols-mode))
       (not (bound-and-true-p org-modern-mode))
       (or (null font-lock-keywords)
           (and (eq (car-safe font-lock-keywords) t)
                (eq (cadr font-lock-keywords) org-font-lock-keywords)))
       (or (not org-hide-emphasis-markers)
           (org-table-fast--standard-emphasis-p))))

(defun org-table-fast--needs-font-lock-p (beg end)
  "Return non-nil if [BEG, END] may gain width-altering properties from font-lock."
  (or (not (org-table-fast--standard-org-font-lock-p))
      (text-property-not-all beg end 'invisible nil)
      (text-property-not-all beg end 'display nil)
      (text-property-not-all beg end 'composition nil)
      (let ((skip (concat "^["
                          (and org-fontify-emphasized-text
                               org-hide-emphasis-markers "*_/=~+")
                          (and org-pretty-entities "\\\\_^")
                          (and org-hide-macro-markers "{")
                          (and org-display-custom-times "<"))))
        (save-excursion
          (goto-char beg)
          (skip-chars-forward skip end)
          (< (point) end)))))

(defun org-table-fast-ensure-font-lock (beg end)
  "Ensure font-lock width properties in [BEG, END], skipping provable no-ops."
  (unless (org-table-fast--fl-cache-hit-p beg end)
    (when (org-table-fast--needs-font-lock-p beg end)
      (font-lock-ensure beg end))))

;;; Table Column Specs & Row Rewriting

(defconst org-table-fast--default-number-re
  "^\\([<>]?[-+^.0-9]*[0-9][-+^.0-9eEdDx()%:]*\\|[<>]?[-+]?0[xX][[:xdigit:].]+\\|[<>]?[-+]?[0-9]+#[0-9a-zA-Z.]+\\|nan\\|[-+u]?inf\\)$"
  "Default value of `org-table-number-regexp' for fast first-char prefiltering.")

(defun org-table-fast--maybe-number-char-p (c)
  "Return non-nil if C can begin a match of `org-table-fast--default-number-re'."
  (or (and (>= c ?0) (<= c ?9))
      (memq c '(?- ?+ ?. ?< ?> ?^ ?n ?N ?i ?I ?u ?U))))

(defun org-table-fast--cell-width (cell cache fixed-ascii invisibility-spec)
  "Return display width of CELL using CACHE and FIXED-ASCII fast path."
  (let ((len (length cell)))
    (cond
     ((= len 0) 0)
     ((and fixed-ascii
           (null (text-properties-at 0 cell))
           (null (next-property-change 0 cell))
           (org-table-fast--pure-ascii-p cell))
      len)
     ((and cache (gethash cell cache)))
     (t
      (let ((w (or (and fixed-ascii
                        (org-table-fast--pure-ascii-p cell)
                        (org-table-fast--ascii-span-width cell invisibility-spec t))
                   (org-table-fast-string-width cell nil 'org-table invisibility-spec))))
        (when cache (puthash cell w cache))
        w)))))

(defun org-table-fast-compute-specs (rows ncols invisibility-spec number-re number-frac)
  "Compute alignment specs for ROWS with NCOLS columns.
Returns (WIDTHS ALIGNS WIDTHS-VEC ALIGNS-VEC CACHE FIXED-ASCII ALL-LEN-EQ)."
  (let* ((max-w (make-vector ncols 1))
         (fixed-a (make-vector ncols nil))
         (nums (make-vector ncols 0))
         (non-e (make-vector ncols 0))
         (cache (make-hash-table :test 'equal))
         (fixed-ascii (cdr (org-table-fast--face-metrics 'org-table)))
         (default-num-re (equal number-re org-table-fast--default-number-re))
         (all-len-eq t)
         (aligns-vec (make-vector ncols ?l))
         widths-list aligns-list)
    (dolist (row rows)
      (let ((i 0))
        (dolist (cell row)
          (let* ((cell (or cell ""))
                 (w (org-table-fast--cell-width cell cache fixed-ascii invisibility-spec)))
            (when (/= w (length cell)) (setq all-len-eq nil))
            (when (> w (aref max-w i)) (aset max-w i w))
            (cond
             ((aref fixed-a i))
             ((= (length cell) 0))
             ((and (= (aref cell 0) ?<)
                   (string-match "\\`<\\([lrc]\\)[0-9]*>\\'" cell))
              (aset fixed-a i (match-string 1 cell)))
             (t
              (aset non-e i (1+ (aref non-e i)))
              (when (and (or (not default-num-re)
                             (org-table-fast--maybe-number-char-p (aref cell 0)))
                         (string-match-p number-re cell))
                (aset nums i (1+ (aref nums i)))))))
          (setq i (1+ i)))))
    (let ((i (1- ncols)))
      (while (>= i 0)
        (let ((a (or (aref fixed-a i)
                     (if (>= (aref nums i) (* number-frac (aref non-e i))) "r" "l"))))
          (aset aligns-vec i (aref a 0))
          (push (aref max-w i) widths-list)
          (push a aligns-list))
        (setq i (1- i))))
    (list widths-list aligns-list max-w aligns-vec cache fixed-ascii all-len-eq)))

(defun org-table-fast--spaces (cache n)
  "Return a string of N spaces, reusing CACHE vector when possible."
  (cond
   ((<= n 0) "")
   ((< n (length cache))
    (or (aref cache n)
        (aset cache n (make-string n ?\s))))
   (t (make-string n ?\s))))

(defun org-table-fast--format-row
    (row ncols widths-vec aligns-vec wcache spaces sep-pre sep-post indent fixed-ascii inv-spec all-len-eq)
  "Format table ROW as an aligned line string with a single `concat'."
  (let ((parts (list indent))
        (tail row)
        (i 0)
        (pre-p (> (length sep-pre) 0))
        (post-p (> (length sep-post) 0)))
    (while (< i ncols)
      (let* ((field (if tail (or (car tail) "") ""))
             (w (aref widths-vec i))
             (a (aref aligns-vec i))
             (fw (if all-len-eq
                     (length field)
                   (org-table-fast--cell-width field wcache fixed-ascii inv-spec)))
             (pad (- w fw)))
        (when tail (setq tail (cdr tail)))
        (when pre-p (push sep-pre parts))
        (cond
         ((eq a ?r)
          (when (> pad 0) (push (org-table-fast--spaces spaces pad) parts))
          (push field parts))
         ((eq a ?c)
          (let ((left (/ pad 2)))
            (when (> left 0) (push (org-table-fast--spaces spaces left) parts))
            (push field parts)
            (when (> (- pad left) 0)
              (push (org-table-fast--spaces spaces (- pad left)) parts))))
         (t
          (push field parts)
          (when (> pad 0) (push (org-table-fast--spaces spaces pad) parts))))
        (when post-p (push sep-post parts))
        (push "|" parts))
      (setq i (1+ i)))
    (apply #'concat (nreverse parts))))

(defun org-table-fast-rewrite-table
    (table ncols widths-vec aligns-vec wcache sep-pre sep-post fixed-ascii inv-spec all-len-eq)
  "Rewrite changed rows of TABLE at point using precomputed column vectors."
  (let* ((max-col 0)
         (i 0))
    (while (< i ncols)
      (when (> (aref widths-vec i) max-col)
        (setq max-col (aref widths-vec i)))
      (setq i (1+ i)))
    (let* ((spaces (make-vector (1+ max-col) nil))
           (indent (progn (looking-at "[ \t]*|") (match-string 0)))
           (rule (and (memq 'hline table)
                      (concat indent
                              (mapconcat (lambda (w) (make-string (+ 2 w) ?-))
                                         widths-vec "+")
                              "|"))))
      (dolist (row table)
        (let ((previous (buffer-substring-no-properties (point) (line-end-position)))
              (new (if (eq row 'hline)
                       rule
                     (org-table-fast--format-row
                      row ncols widths-vec aligns-vec wcache spaces
                      sep-pre sep-post indent fixed-ascii inv-spec all-len-eq))))
          (if (equal new previous)
              (forward-line)
            (insert new "\n")
            (delete-region (point) (line-beginning-position 2))))))))

;;; Shrunk Columns Helpers

(defun org-table-fast--trimmed-field (start end)
  "Return substring between START and END without leading/trailing blanks."
  (save-excursion
    (goto-char start)
    (skip-chars-forward " \t" end)
    (let ((b (point)))
      (goto-char end)
      (skip-chars-backward " \t" b)
      (buffer-substring b (point)))))

(defun org-table-fast-shrink-cut-point (begin end width lead invisibility-spec)
  "Return cut position in [BEGIN, END) showing WIDTH characters."
  (let* ((upper (1- end))
         (target (if (= lead 0) (1+ width) width))
         (metrics (org-table-fast--face-metrics 'org-table)))
    (if (and (cdr metrics)
             (> upper begin)
             (let ((slice (buffer-substring begin upper)))
               (and (org-table-fast--pure-ascii-p slice)
                    (org-table-fast--ascii-span-width slice invisibility-spec nil))))
        (min upper (+ begin target))
      (let ((lower begin))
        (catch :exit
          (while (> (- upper lower) 1)
            (let* ((mean (+ (ash lower -1)
                            (ash upper -1)
                            (logand lower upper 1)))
                   (w (org-table-fast-string-width
                       (buffer-substring begin mean) nil 'org-table invisibility-spec)))
              (cond ((= target w) (throw :exit mean))
                    ((< target w) (setq upper mean))
                    (t (setq lower mean)))))
          upper)))))

(defun org-table-fast--collect-column-fields (c beg end)
  "Collect (WIDTH ALIGN FIELDS) for column C across [BEG, END)."
  (goto-char beg)
  (let (align width fields)
    (while (< (point) end)
      (let* ((hline? (org-at-table-hline-p))
             (sep (if hline? "+" "|"))
             (eol (line-end-position)))
        (search-forward "|")
        (when (or (= c 1) (search-forward sep eol t (1- c)))
          (let* ((start (point))
                 (fend (progn
                         (skip-chars-forward (if hline? "^|+" "^|") eol)
                         (point)))
                 (contents (if hline?
                               'hline
                             (org-table-fast--trimmed-field start fend))))
            (push (list start fend contents) fields)
            (when (and (not hline?)
                       (> (length contents) 2)
                       (= (aref contents 0) ?<)
                       (string-match "\\`<\\([lrc]\\)?\\([0-9]+\\)>\\'" contents))
              (unless align (setq align (match-string 1 contents)))
              (unless width (setq width (string-to-number (match-string 2 contents))))))))
      (forward-line))
    (list width align fields)))

(defun org-table-fast-shrink-columns (columns beg end)
  "Shrink COLUMNS in table [BEG, END)."
  (when columns
    (save-excursion
      (save-restriction
        (widen)
        (org-table-fast-ensure-font-lock beg end)
        (let ((inv-spec (org-string-width-invisibility-spec)))
          (dolist (c columns)
            (let* ((info (org-table-fast--collect-column-fields c beg end))
                   (width (or (nth 0 info) 0))
                   (align (or (nth 1 info) "l"))
                   (fields (nth 2 info))
                   (chain (list 'siblings)))
              (dolist (field fields)
                (dolist (new (org-table--shrink-field
                              width align (nth 0 field) (nth 1 field) (nth 2 field) inv-spec))
                  (push new (cdr chain))
                  (overlay-put new 'org-table-column-overlays chain))))))))))

(provide 'org-table-fast)

;;; org-table-fast.el ends here
