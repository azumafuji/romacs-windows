;;; org-element-context-cache.el --- Fast object lexing and context span cache  -*- lexical-binding: t; -*-

;; Copyright (C) 2026 Free Software Foundation, Inc.

;; This file is part of Romacs.

;; Romacs is free software: you can redistribute it and/or modify
;; it under the terms of the GNU General Public License as published by
;; the Free Software Foundation, either version 3 of the License, or
;; (at your option) any later version.

;; Romacs is distributed in the hope that it will be useful,
;; but WITHOUT ANY WARRANTY; without even the implied warranty of
;; MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
;; GNU General Public License for more details.

;; You should have received a copy of the GNU General Public License
;; along with Romacs.  If not, see <https://www.gnu.org/licenses/>.

;;; Commentary:

;; Performance helpers for `org-element.el':
;; 1. Precomputed emphasis opening/closing regexps (avoids runtime
;;    `rx-to-string' in `org-element--parse-generic-emphasis').
;; 2. Bitmask restriction dispatch for `org-element--object-lex'
;;    without per-match string allocation.
;; 3. Incremental object-span cache for `org-element-context' that
;;    turns O(K^2) repeated container re-lexing into O(K) forward and
;;    O(log K) random access while re-lexing only the single hit object
;;    to guarantee fresh `:parent' and zero mutation aliasing.
;; 4. Direct `parray' slot shifting for `org-element--cache-shift-positions'.

;;; Code:

(require 'org-element-ast)

(defvar org-element--object-regexp)
(defvar org-element-object-restrictions)
(defvar org-target-link-regexp)
(defvar org-target-link-regexps)
(defvar org-link-plain-re)
(defvar org-link-angle-re)
(defvar org-link-bracket-re)
(defvar org-link-types-re)
(defvar org-entities-user)
(defvar org-match-substring-regexp)

(declare-function romacs--char-table-writes "crates/romacs-vm/src/prims/org_tree.rs" ())
(declare-function romacs--syntax-cons-writes "crates/romacs-vm/src/prims/org_tree.rs"
                  (&optional watch-props))
(declare-function org-element--object-lex "org-element" (restriction))
(declare-function org-element-restriction "org-element" (element))
(declare-function org-element-bold-parser "org-element" ())
(declare-function org-element-citation-parser "org-element" ())
(declare-function org-element-code-parser "org-element" ())
(declare-function org-element-entity-parser "org-element" ())
(declare-function org-element-export-snippet-parser "org-element" ())
(declare-function org-element-footnote-reference-parser "org-element" ())
(declare-function org-element-inline-babel-call-parser "org-element" ())
(declare-function org-element-inline-src-block-parser "org-element" ())
(declare-function org-element-italic-parser "org-element" ())
(declare-function org-element-latex-fragment-parser "org-element" ())
(declare-function org-element-line-break-parser "org-element" ())
(declare-function org-element-link-parser "org-element" ())
(declare-function org-element-macro-parser "org-element" ())
(declare-function org-element-radio-target-parser "org-element" ())
(declare-function org-element-statistics-cookie-parser "org-element" ())
(declare-function org-element-strike-through-parser "org-element" ())
(declare-function org-element-subscript-parser "org-element" ())
(declare-function org-element-superscript-parser "org-element" ())
(declare-function org-element-target-parser "org-element" ())
(declare-function org-element-timestamp-parser "org-element" ())
(declare-function org-element-underline-parser "org-element" ())
(declare-function org-element-verbatim-parser "org-element" ())

;;;; Precomputed Emphasis Regexps

(defun org-element--emphasis-regexps-for-mark (mark)
  "Build (OPENING-RE . CLOSING-RE) pair for emphasis delimiter MARK."
  (cons
   (rx-to-string
    `(seq (or line-start (any space ?- ?\( ?' ?\" ?\{))
          ,mark
          (not space)))
   (rx-to-string
    `(seq (not space)
          (group ,mark)
          (or (any space ?- ?. ?, ?\; ?: ?! ?? ?' ?\" ?\) ?\} ?\\ ?\[)
              line-end)))))

(defconst org-element--emphasis-re-bold
  (org-element--emphasis-regexps-for-mark "*"))
(defconst org-element--emphasis-re-italic
  (org-element--emphasis-regexps-for-mark "/"))
(defconst org-element--emphasis-re-underline
  (org-element--emphasis-regexps-for-mark "_"))
(defconst org-element--emphasis-re-code
  (org-element--emphasis-regexps-for-mark "~"))
(defconst org-element--emphasis-re-verbatim
  (org-element--emphasis-regexps-for-mark "="))
(defconst org-element--emphasis-re-strike
  (org-element--emphasis-regexps-for-mark "+"))

(defun org-element--emphasis-regexps (mark)
  "Return (OPENING-RE . CLOSING-RE) for emphasis delimiter string MARK."
  (if (= (length mark) 1)
      (pcase (aref mark 0)
        (?* org-element--emphasis-re-bold)
        (?/ org-element--emphasis-re-italic)
        (?_ org-element--emphasis-re-underline)
        (?~ org-element--emphasis-re-code)
        (?= org-element--emphasis-re-verbatim)
        (?+ org-element--emphasis-re-strike)
        (_ (org-element--emphasis-regexps-for-mark mark)))
    (org-element--emphasis-regexps-for-mark mark)))

;;;; Object-Lex Bitmask & Fast Dispatch

(defconst org-element--obj-bit-table-cell         (ash 1 0))
(defconst org-element--obj-bit-citation-ref       (ash 1 1))
(defconst org-element--obj-bit-link               (ash 1 2))
(defconst org-element--obj-bit-inline-babel-call  (ash 1 3))
(defconst org-element--obj-bit-inline-src-block   (ash 1 4))
(defconst org-element--obj-bit-superscript        (ash 1 5))
(defconst org-element--obj-bit-underline          (ash 1 6))
(defconst org-element--obj-bit-subscript          (ash 1 7))
(defconst org-element--obj-bit-bold               (ash 1 8))
(defconst org-element--obj-bit-italic             (ash 1 9))
(defconst org-element--obj-bit-code               (ash 1 10))
(defconst org-element--obj-bit-verbatim           (ash 1 11))
(defconst org-element--obj-bit-strike-through     (ash 1 12))
(defconst org-element--obj-bit-export-snippet     (ash 1 13))
(defconst org-element--obj-bit-macro              (ash 1 14))
(defconst org-element--obj-bit-latex-fragment     (ash 1 15))
(defconst org-element--obj-bit-radio-target       (ash 1 16))
(defconst org-element--obj-bit-target             (ash 1 17))
(defconst org-element--obj-bit-timestamp          (ash 1 18))
(defconst org-element--obj-bit-line-break         (ash 1 19))
(defconst org-element--obj-bit-entity             (ash 1 20))
(defconst org-element--obj-bit-footnote-reference (ash 1 21))
(defconst org-element--obj-bit-citation           (ash 1 22))
(defconst org-element--obj-bit-statistics-cookie  (ash 1 23))

(defconst org-element--object-type-bits
  (let ((ht (make-hash-table :test #'eq :size 32)))
    (dolist (pair
             `((table-cell . ,org-element--obj-bit-table-cell)
               (citation-reference . ,org-element--obj-bit-citation-ref)
               (link . ,org-element--obj-bit-link)
               (inline-babel-call . ,org-element--obj-bit-inline-babel-call)
               (inline-src-block . ,org-element--obj-bit-inline-src-block)
               (superscript . ,org-element--obj-bit-superscript)
               (underline . ,org-element--obj-bit-underline)
               (subscript . ,org-element--obj-bit-subscript)
               (bold . ,org-element--obj-bit-bold)
               (italic . ,org-element--obj-bit-italic)
               (code . ,org-element--obj-bit-code)
               (verbatim . ,org-element--obj-bit-verbatim)
               (strike-through . ,org-element--obj-bit-strike-through)
               (export-snippet . ,org-element--obj-bit-export-snippet)
               (macro . ,org-element--obj-bit-macro)
               (latex-fragment . ,org-element--obj-bit-latex-fragment)
               (radio-target . ,org-element--obj-bit-radio-target)
               (target . ,org-element--obj-bit-target)
               (timestamp . ,org-element--obj-bit-timestamp)
               (line-break . ,org-element--obj-bit-line-break)
               (entity . ,org-element--obj-bit-entity)
               (footnote-reference . ,org-element--obj-bit-footnote-reference)
               (citation . ,org-element--obj-bit-citation)
               (statistics-cookie . ,org-element--obj-bit-statistics-cookie)))
      (puthash (car pair) (cdr pair) ht))
    ht)
  "Hash table mapping object type symbols to bitmask bits.")

(defvar org-element--restriction-mask-cache
  (make-hash-table :test #'eq :size 32)
  "Bounded `eq' cache mapping restriction lists to bitmask integers.")

(defun org-element--restriction-mask (restriction)
  "Return bitmask integer for object RESTRICTION list."
  (if (null restriction)
      0
    (or (gethash restriction org-element--restriction-mask-cache)
        (let ((mask 0) (tail restriction) (bits org-element--object-type-bits))
          (while tail
            (when-let* ((bit (gethash (car tail) bits)))
              (setq mask (logior mask bit)))
            (setq tail (cdr tail)))
          (when (< (hash-table-count org-element--restriction-mask-cache) 64)
            (puthash restriction mask org-element--restriction-mask-cache))
          mask))))

(defun org-element--object-lex-bracket (mask ch2)
  "Dispatch an object starting with `[' given restriction MASK and 2nd char CH2."
  (pcase ch2
    (?\[ (and (/= 0 (logand mask org-element--obj-bit-link))
              (org-element-link-parser)))
    (?f (and (/= 0 (logand mask org-element--obj-bit-footnote-reference))
             (org-element-footnote-reference-parser)))
    (?c (and (/= 0 (logand mask org-element--obj-bit-citation))
             (org-element-citation-parser)))
    ((or ?% ?/)
     (and (/= 0 (logand mask org-element--obj-bit-statistics-cookie))
          (org-element-statistics-cookie-parser)))
    (_ (or (and (/= 0 (logand mask org-element--obj-bit-timestamp))
                (org-element-timestamp-parser))
           (and (/= 0 (logand mask org-element--obj-bit-statistics-cookie))
                (org-element-statistics-cookie-parser))))))

(defun org-element--object-lex-angle-or-slash (mask ch ch2)
  "Dispatch an object starting with `<' or `\\' given MASK, CH, and 2nd char CH2."
  (if (eq ch ?<)
      (if (eq ch2 ?<)
          (or (and (/= 0 (logand mask org-element--obj-bit-radio-target))
                   (org-element-radio-target-parser))
              (and (/= 0 (logand mask org-element--obj-bit-target))
                   (org-element-target-parser)))
        (or (and (/= 0 (logand mask org-element--obj-bit-timestamp))
                 (org-element-timestamp-parser))
            (and (/= 0 (logand mask org-element--obj-bit-link))
                 (org-element-link-parser))))
    (if (eq ch2 ?\\)
        (and (/= 0 (logand mask org-element--obj-bit-line-break))
             (org-element-line-break-parser))
      (or (and (/= 0 (logand mask org-element--obj-bit-entity))
               (org-element-entity-parser))
          (and (/= 0 (logand mask org-element--obj-bit-latex-fragment))
               (org-element-latex-fragment-parser))))))

(defun org-element--object-lex-dispatch (mask match-end)
  "Dispatch object parser at point using restriction MASK and MATCH-END."
  (let ((ch (char-after)))
    (cond
     ((and (memq ch '(?c ?C))
           (>= (- match-end (point)) 5)
           (let ((case-fold-search t)) (looking-at-p "call_")))
      (and (/= 0 (logand mask org-element--obj-bit-inline-babel-call))
           (org-element-inline-babel-call-parser)))
     ((and (memq ch '(?s ?S))
           (>= (- match-end (point)) 4)
           (let ((case-fold-search t)) (looking-at-p "src_")))
      (and (/= 0 (logand mask org-element--obj-bit-inline-src-block))
           (org-element-inline-src-block-parser)))
     (t
      (pcase ch
        (?^ (and (/= 0 (logand mask org-element--obj-bit-superscript))
                 (org-element-superscript-parser)))
        (?_ (or (and (/= 0 (logand mask org-element--obj-bit-underline))
                     (org-element-underline-parser))
                (and (/= 0 (logand mask org-element--obj-bit-subscript))
                     (org-element-subscript-parser))))
        (?* (and (/= 0 (logand mask org-element--obj-bit-bold))
                 (org-element-bold-parser)))
        (?/ (and (/= 0 (logand mask org-element--obj-bit-italic))
                 (org-element-italic-parser)))
        (?~ (and (/= 0 (logand mask org-element--obj-bit-code))
                 (org-element-code-parser)))
        (?= (and (/= 0 (logand mask org-element--obj-bit-verbatim))
                 (org-element-verbatim-parser)))
        (?+ (and (/= 0 (logand mask org-element--obj-bit-strike-through))
                 (org-element-strike-through-parser)))
        (?@ (and (/= 0 (logand mask org-element--obj-bit-export-snippet))
                 (org-element-export-snippet-parser)))
        (?{ (and (/= 0 (logand mask org-element--obj-bit-macro))
                 (org-element-macro-parser)))
        (?$ (and (/= 0 (logand mask org-element--obj-bit-latex-fragment))
                 (org-element-latex-fragment-parser)))
        ((or ?< ?\\)
         (org-element--object-lex-angle-or-slash mask ch (char-after (1+ (point)))))
        (?\[
         (org-element--object-lex-bracket mask (char-after (1+ (point)))))
        (_ (and (/= 0 (logand mask org-element--obj-bit-link))
                (org-element-link-parser))))))))

;;;; Incremental Object-Span Cache for `org-element-context'

;; Buffer-local cache layout: [TICK SIG MRU-ENTRY ENTRY-TABLE].
;; Each entry layout: [BEG END RESTRICTION SCANNED-POS DONE-P COUNT BEGS ENDS].
(defvar-local org-element--context-span-cache nil
  "Buffer-local incremental object-span cache for `org-element-context'.")

(defconst org-element--context-span-cache-p
  (and (fboundp 'romacs--char-table-writes)
       (fboundp 'romacs--syntax-cons-writes))
  "Non-nil when Romacs syntax mutation counters support safe span caching.")

(defun org-element--context-make-sig ()
  "Capture current dynamic syntax state affecting object lexing."
  (let ((props-p (and parse-sexp-lookup-properties t)))
    (vector org-element--object-regexp
            org-target-link-regexp
            org-target-link-regexps
            org-link-plain-re
            org-link-angle-re
            org-link-bracket-re
            org-link-types-re
            org-entities-user
            org-match-substring-regexp
            case-fold-search
            (syntax-table)
            props-p
            (when props-p (buffer-modified-tick))
            (romacs--char-table-writes)
            (romacs--syntax-cons-writes props-p))))

(defun org-element--context-sig-match-p (sig)
  "Return non-nil when syntax signature SIG matches current dynamic state."
  (let ((props-p (and parse-sexp-lookup-properties t)))
    (and (eq (aref sig 0) org-element--object-regexp)
         (eq (aref sig 1) org-target-link-regexp)
         (eq (aref sig 2) org-target-link-regexps)
         (eq (aref sig 3) org-link-plain-re)
         (eq (aref sig 4) org-link-angle-re)
         (eq (aref sig 5) org-link-bracket-re)
         (eq (aref sig 6) org-link-types-re)
         (eq (aref sig 7) org-entities-user)
         (eq (aref sig 8) org-match-substring-regexp)
         (eq (aref sig 9) case-fold-search)
         (eq (aref sig 10) (syntax-table))
         (eq (aref sig 11) props-p)
         (eq (aref sig 12) (when props-p (buffer-modified-tick)))
         (eql (aref sig 13) (romacs--char-table-writes))
         (eql (aref sig 14) (romacs--syntax-cons-writes props-p)))))

(defun org-element--context-entry-match-p (entry beg end restriction)
  "Return non-nil when cache ENTRY matches BEG, END, and RESTRICTION."
  (and (= beg (aref entry 0))
       (= end (aref entry 1))
       (or (eq restriction (aref entry 2))
           (equal restriction (aref entry 2)))))

(defun org-element--context-get-entry (beg end restriction)
  "Return or create span-cache entry for [BEG, END] with RESTRICTION."
  (let ((cache org-element--context-span-cache)
        (tick (buffer-chars-modified-tick)))
    (unless (and cache
                 (eq tick (aref cache 0))
                 (org-element--context-sig-match-p (aref cache 1)))
      (setq cache (vector tick
                          (org-element--context-make-sig)
                          nil
                          (make-hash-table :test #'equal :size 16))
            org-element--context-span-cache cache))
    (let ((mru (aref cache 2)))
      (if (and mru (org-element--context-entry-match-p mru beg end restriction))
          mru
        (let* ((table (aref cache 3))
               (key (cons beg end))
               (entry (gethash key table)))
          (unless (and entry
                       (org-element--context-entry-match-p
                        entry beg end restriction))
            (when (>= (hash-table-count table) 32)
              (clrhash table))
            (setq entry (vector beg end restriction beg nil 0
                                (make-vector 16 0) (make-vector 16 0)))
            (puthash key entry table))
          (aset cache 2 entry)
          entry)))))

(defun org-element--context-append-span (entry obeg oend)
  "Append object span [OBEG, OEND] to span-cache ENTRY."
  (let* ((count (aref entry 5))
         (begs (aref entry 6))
         (ends (aref entry 7))
         (cap (length begs)))
    (when (= count cap)
      (let* ((new-cap (* cap 2))
             (new-begs (make-vector new-cap 0))
             (new-ends (make-vector new-cap 0))
             (i 0))
        (while (< i count)
          (aset new-begs i (aref begs i))
          (aset new-ends i (aref ends i))
          (setq i (1+ i)))
        (setq begs new-begs
              ends new-ends)
        (aset entry 6 begs)
        (aset entry 7 ends)))
    (aset begs count obeg)
    (aset ends count oend)
    (aset entry 5 (1+ count))))

(defun org-element--context-extend (entry pos reg-end restriction)
  "Extend span-cache ENTRY up to POS within REG-END using RESTRICTION.
Return the freshly parsed object if one directly covers POS, else nil."
  (let (hit)
    (while (and (not hit)
                (not (aref entry 4))
                (<= (aref entry 3) pos))
      (goto-char (aref entry 3))
      (let ((obj (org-element--object-lex restriction)))
        (if (null obj)
            (progn
              (aset entry 4 t)
              (aset entry 3 reg-end))
          (let ((obeg (org-element-property :begin obj))
                (oend (org-element-property :end obj)))
            (org-element--context-append-span entry obeg oend)
            (aset entry 3 oend)
            (when (= oend reg-end)
              (aset entry 4 t))
            (when (and (<= obeg pos)
                       (or (> oend pos) (= oend reg-end)))
              (setq hit obj))))))
    hit))

(defun org-element--context-bsearch (begs count pos)
  "Return largest index in [0, COUNT) with BEGS[idx] <= POS, or -1."
  (let ((lo 0) (hi (1- count)) (ans -1))
    (while (<= lo hi)
      (let ((mid (ash (+ lo hi) -1)))
        (if (<= (aref begs mid) pos)
            (setq ans mid lo (1+ mid))
          (setq hi (1- mid)))))
    ans))

(defun org-element--context-step (pos reg-beg reg-end restriction parent)
  "Find top-level object at POS in narrowed [REG-BEG, REG-END].
Return (object . OBJ) to descend/return OBJ, or (exit . RESULT) to stop."
  (let* ((entry (org-element--context-get-entry reg-beg reg-end restriction))
         (hit (org-element--context-extend entry pos reg-end restriction)))
    (if hit
        (progn
          (org-element-put-property hit :parent parent)
          (cons 'object hit))
      (let ((idx (org-element--context-bsearch
                  (aref entry 6) (aref entry 5) pos)))
        (if (< idx 0)
            (cons 'exit parent)
          (let ((e (aref (aref entry 7) idx))
                (lex-start (if org-target-link-regexp
                               (if (> idx 0) (aref (aref entry 7) (1- idx)) reg-beg)
                             (aref (aref entry 6) idx))))
            (cond
             ((or (> e pos) (= e reg-end))
              (goto-char lex-start)
              (let ((obj (org-element--object-lex restriction)))
                (if (not obj)
                    (cons 'exit parent)
                  (org-element-put-property obj :parent parent)
                  (cons 'object obj))))
             ((and (= e pos)
                   (not (memq (char-before pos) '(?\s ?\t))))
              (goto-char lex-start)
              (let ((obj (org-element--object-lex restriction)))
                (when obj (org-element-put-property obj :parent parent))
                (cons 'exit (or obj parent))))
             (t (cons 'exit parent)))))))))

(defun org-element--context-step-direct (pos reg-beg reg-end restriction parent)
  "Direct uncached object scan at POS in narrowed [REG-BEG, REG-END]."
  (goto-char reg-beg)
  (let (last res)
    (while (not res)
      (let ((next (org-element--object-lex restriction)))
        (if (or (not next) (> (org-element-property :begin next) pos))
            (setq res (cons 'exit (or last parent)))
          (let ((end (org-element-property :end next)))
            (if (and (<= end pos) (/= reg-end end))
                (progn
                  (goto-char end)
                  (when (and (= end pos)
                             (not (memq (char-before) '(?\s ?\t))))
                    (org-element-put-property next :parent parent)
                    (setq last next)))
              (org-element-put-property next :parent parent)
              (setq res (cons 'object next)))))))
    res))

(defun org-element--context-search (pos element type)
  "Locate innermost object around POS inside narrowed container ELEMENT of TYPE."
  (let ((restriction (org-element-restriction type))
        (parent element))
    (catch 'exit
      (while t
        (let* ((res (if (and org-element--context-span-cache-p
                             (or enable-multibyte-characters
                                 (not parse-sexp-lookup-properties)))
                        (org-element--context-step
                         pos (point-min) (point-max) restriction parent)
                      (org-element--context-step-direct
                       pos (point-min) (point-max) restriction parent)))
               (next (cdr res)))
          (when (eq (car res) 'exit)
            (throw 'exit next))
          (let ((cbeg (org-element-property :contents-begin next))
                (cend (org-element-property :contents-end next)))
            (if (and cbeg cend
                     (>= pos cbeg)
                     (or (< pos cend)
                         (and (= pos cend)
                              (or (= (point-max) pos)
                                  (not (memq (char-before pos) '(?\s ?\t)))))))
                (progn
                  (goto-char cbeg)
                  (narrow-to-region cbeg cend)
                  (setq parent next
                        restriction (org-element-restriction next)))
              (throw 'exit next))))))))

;;;; Fast Standard-Property Shifting for Element Cache

(defun org-element--cache-shift-parray (parray offset props)
  "Shift standard buffer-position slots in PARRAY by OFFSET.
When PROPS is non-nil, only shift properties listed in PROPS."
  (let ((i-beg (org-element--property-idx :begin))
        (i-end (org-element--property-idx :end))
        (i-post (org-element--property-idx :post-affiliated))
        (i-cbeg (org-element--property-idx :contents-begin))
        (i-cend (org-element--property-idx :contents-end))
        (i-rbeg (org-element--property-idx :robust-begin))
        (i-rend (org-element--property-idx :robust-end)))
    (if (not props)
        (progn
          (aset parray i-beg (+ (aref parray i-beg) offset))
          (aset parray i-end (+ (aref parray i-end) offset))
          (aset parray i-post (+ (aref parray i-post) offset))
          (when-let* ((v (aref parray i-cbeg))) (aset parray i-cbeg (+ v offset)))
          (when-let* ((v (aref parray i-cend))) (aset parray i-cend (+ v offset)))
          (when-let* ((v (aref parray i-rbeg))) (aset parray i-rbeg (+ v offset)))
          (when-let* ((v (aref parray i-rend))) (aset parray i-rend (+ v offset))))
      (when (memq :begin props)
        (aset parray i-beg (+ (aref parray i-beg) offset)))
      (when (memq :end props)
        (aset parray i-end (+ (aref parray i-end) offset)))
      (when (memq :post-affiliated props)
        (aset parray i-post (+ (aref parray i-post) offset)))
      (when (and (memq :contents-begin props) (aref parray i-cbeg))
        (aset parray i-cbeg (+ (aref parray i-cbeg) offset)))
      (when (and (memq :contents-end props) (aref parray i-cend))
        (aset parray i-cend (+ (aref parray i-cend) offset)))
      (when (and (memq :robust-begin props) (aref parray i-rbeg))
        (aset parray i-rbeg (+ (aref parray i-rbeg) offset)))
      (when (and (memq :robust-end props) (aref parray i-rend))
        (aset parray i-rend (+ (aref parray i-rend) offset))))))

(provide 'org-element-context-cache)
;;; org-element-context-cache.el ends here
