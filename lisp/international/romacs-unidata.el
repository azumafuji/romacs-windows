;;; romacs-unidata.el --- Unicode property table functions in source -*- lexical-binding: t; -*-
;; Copyright (C) 2008-2026 Free Software Foundation, Inc.
;; Copyright (C) 2005, 2006, 2007, 2008, 2009, 2010, 2011
;;   National Institute of Advanced Industrial Science and Technology (AIST)
;;   Registration Number H13PRO009
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Adapted from GNU admin/unidata/unidata-gen.el at the pin.  GNU's
;; generated uni-*.el tables carry these functions as byte code in their
;; extra slots.  Romacs runs Lisp from source, so its copies of those tables
;; name the functions below instead (ledger/divergences VM2-UNIDATA1).

;;; Code:

(defun romacs-unidata--join-name (words)
  "Join WORDS with spaces except around embedded hyphens."
  (if (member "-" words)
      (let ((parts (list (pop words))))
        (while words
          (push (if (string= (car words) "-") (pop words) " ") parts)
          (when words (push (pop words) parts)))
        (apply #'concat (nreverse parts)))
    (mapconcat #'identity words " ")))

(defun romacs-unidata--decode-block (block data)
  "Decode BLOCK into 128 property values using slot 4's DATA.
An entry starts with 0 for a full list, 1 for a new difference byte
or 2 to reuse it.  Its nibbles give the prefix length and suffix
offset in the last nonempty list."
  (let* ((names (and (> (length data) 0) (vectorp (aref data 0))))
         (words (if names (aref data 0) data))
         (limit (+ 3 (length words)))
         (entries (make-vector 128 nil))
         (pos 1) (end (length block)) (index 0)
         head tail previous diff)
    (while (<= pos end)
      (let ((code (if (= pos end) 0 (aref block pos))))
        (setq pos (1+ pos))
        (if (>= code 3)
            (let ((word (and (< code limit) (aref words (- code 3)))))
              (push (if names (symbol-name word) (or word code)) head))
          (when (or head tail)
            (setq previous (if (cdr head) (nreverse head) head))
            (when tail (setq previous (nconc previous tail)))
            (aset entries index (if names (romacs-unidata--join-name previous) previous))
            (setq head nil tail nil))
          (setq index (1+ index))
          (when (> code 0)
            (when (= code 1)
              (setq diff (aref block pos) pos (1+ pos)))
            (setq tail (nthcdr (% diff 16) previous))
            (let ((prefix previous))
              (dotimes (_ (/ diff 16))
                (push (pop prefix) head)))))))
    entries))

(defun romacs-unidata--expand-block (char block table)
  "Expand BLOCK into TABLE and return the property value for CHAR."
  (let* ((start (logand char (lognot 127)))
         (data (char-table-extra-slot table 4))
         (case-fold-search nil)
         (entries (romacs-unidata--decode-block block data)))
    (dotimes (i 128)
      (aset table (+ start i) (aref entries i)))
    (aref entries (- char start))))

(defun romacs-unidata--hangul-name (char jamo)
  "Return the Hangul syllable name for CHAR using the JAMO names."
  (let* ((index (- char #xAC00))
         (initial (/ index 588))
         (vowel (/ (% index 588) 28))
         (final (% index 28)))
    (format "HANGUL SYLLABLE %s%s%s"
            (or (aref (aref jamo 0) initial) "")
            (aref (aref jamo 1) vowel)
            (if (zerop final) "" (aref (aref jamo 2) (1- final))))))

(defun romacs-unidata-get-name (char val table)
  "Return the name of CHAR; VAL is (aref TABLE CHAR).
A word-list block is expanded into TABLE on first use."
  (cond
   ((stringp val)
    (if (> (aref val 0) 0)
        val
      (romacs-unidata--expand-block char val table)))
   ((and (integerp val) (> val 0))
    (let* ((data (char-table-extra-slot table 4))
           (kind (aref (aref data 1) (1- val))))
      (cond ((eq kind 'HANGUL\ SYLLABLE)
             (romacs-unidata--hangul-name char (aref data 2)))
            ((memq kind '(CJK\ IDEOGRAPH TANGUT\ IDEOGRAPH CJK\ COMPATIBILITY\ IDEOGRAPH
                          HIGH\ SURROGATE LOW\ SURROGATE))
             (format "%s-%04X" kind char))
            ((eq kind 'VARIATION\ SELECTOR)
             (format "%s-%d" kind (+ (- char #xe0100) 17))))))))

(defun romacs-unidata--split-name (name)
  "NAME's words as admin/unidata/unidata-gen.el's `unidata-split-name'
splits a name it encodes: at each space, and around a hyphen inside a
word that a space does not follow."
  (let ((len (length name)) (words nil) (idx 0))
    (dotimes (i len)
      (let ((c (aref name i)))
        (cond ((= c ?\s) (push (substring name idx i) words) (setq idx (1+ i)))
              ((and (= c ?-) (< idx i) (< (1+ i) len) (/= (aref name (1+ i)) ?\s))
               (push (substring name idx i) words) (push "-" words) (setq idx (1+ i))))))
    (nreverse (cons (substring name idx) words))))

(defvar romacs-unidata--words nil
  "(TABLE . WORDS) for the name table last searched: its words, interned
symbols, as a list in their order.")

(defun romacs-unidata--word-code (table word)
  "The one-character string that stands for WORD in TABLE's blocks, or
nil when WORD is none of its words."
  (let* ((words (if (eq (car romacs-unidata--words) table)
                    (cdr romacs-unidata--words)
                  (cdr (setq romacs-unidata--words
                             (cons table (append (aref (char-table-extra-slot table 4) 0) nil))))))
         (symbol (intern-soft word))
         (tail (and symbol (memq symbol words))))
    (and tail (string (+ (- (length words) (length tail)) 3)))))

(defun romacs-unidata--holds-p (block codes)
  "Whether BLOCK, a block of names not yet expanded, holds each of CODES."
  (while (and codes (string-search (car codes) block 1))
    (setq codes (cdr codes)))
  (null codes))

(defun romacs-unidata-find-name (table name ranges)
  "The first character of RANGES, a list of (FROM . TO), whose name in
TABLE, a name table, is NAME, or nil.  A block's names still encoded are
expanded only when the block holds the code of every word of NAME, as a
block holds the words of all its names; a name kept whole is compared
as it is.  Names computed from the character (Hangul syllables,
ideographs) are not searched."
  (let ((needed (catch 'none
                  (mapcar (lambda (word) (or (romacs-unidata--word-code table word) (throw 'none 'none)))
                          (romacs-unidata--split-name name)))))
    (catch 'found
      (dolist (range ranges)
        (let ((block (logand (car range) (lognot 127))))
          (while (<= block (cdr range))
            ;; A block's encoded names share one string, after any
            ;; character whose name is computed or that has none.
            (let ((c (max block (car range))) (end (min (+ block 127) (cdr range))))
              (while (<= c end)
                (let ((val (aref table c)))
                  (cond ((not (stringp val)) (setq c (1+ c)))
                        ((/= (aref val 0) 0)
                         (when (string= val name) (throw 'found c))
                         (setq c (1+ c)))
                        ((and (not (eq needed 'none)) (romacs-unidata--holds-p val needed))
                         (funcall (char-table-extra-slot table 1) c val table)
                         (when (eq (aref table c) val) (setq c (1+ end))))
                        (t (setq c (1+ end)))))))
            (setq block (+ block 128)))))
      nil)))

(defun romacs-unidata--expand-before-write (char table)
  "Use TABLE's reader to expand any compressed block containing CHAR."
  (let ((block (aref table char)))
    (when (and (stringp block) (zerop (aref block 0)))
      (funcall (char-table-extra-slot table 1) char block table))))

(defun romacs-unidata-put-name (char val table)
  "Store VAL as the name of CHAR in TABLE."
  (romacs-unidata--expand-before-write char table)
  (aset table char val))

(defun romacs-unidata-get-decomposition (char val table)
  "Return the decomposition of CHAR; VAL is (aref TABLE CHAR)."
  (cond
   ((not val) (list char))
   ((consp val) val)
   ((stringp val)
    (if (> (aref val 0) 0)
        val
      (or (romacs-unidata--expand-block char val table) (list char))))
   ((and (eq val 0) (>= char #xAC00) (<= char #xD7A3))
    (let* ((index (- char #xAC00))
           (final (% index 28)))
      (if (zerop final)
          (list (+ #x1100 (/ index 588)) (+ #x1161 (/ (% index 588) 28)))
        (list (- char final) (+ #x11A7 final)))))))

(defun romacs-unidata-put-decomposition (char val table)
  "Store VAL as the decomposition of CHAR in TABLE."
  (romacs-unidata--expand-before-write char table)
  (aset table char val))

(defun romacs-unidata-describe-general-category (val)
  "Describe general category VAL."
  (cdr (assq val
	     '((nil . "Unknown")
	       (Lu . "Letter, Uppercase")
	       (Ll . "Letter, Lowercase")
	       (Lt . "Letter, Titlecase")
	       (Lm . "Letter, Modifier")
	       (Lo . "Letter, Other")
	       (Mn . "Mark, Nonspacing")
	       (Mc . "Mark, Spacing Combining")
	       (Me . "Mark, Enclosing")
	       (Nd . "Number, Decimal Digit")
	       (Nl . "Number, Letter")
	       (No . "Number, Other")
	       (Pc . "Punctuation, Connector")
	       (Pd . "Punctuation, Dash")
	       (Ps . "Punctuation, Open")
	       (Pe . "Punctuation, Close")
	       (Pi . "Punctuation, Initial quote")
	       (Pf . "Punctuation, Final quote")
	       (Po . "Punctuation, Other")
	       (Sm . "Symbol, Math")
	       (Sc . "Symbol, Currency")
	       (Sk . "Symbol, Modifier")
	       (So . "Symbol, Other")
	       (Zs . "Separator, Space")
	       (Zl . "Separator, Line")
	       (Zp . "Separator, Paragraph")
	       (Cc . "Other, Control")
	       (Cf . "Other, Format")
	       (Cs . "Other, Surrogate")
	       (Co . "Other, Private Use")
	       (Cn . "Other, Not Assigned")))))

(defun romacs-unidata-describe-canonical-combining-class (val)
  "Describe canonical combining class VAL."
  (cdr (assq val
	     '((0 . "Spacing, split, enclosing, reordrant, and Tibetan subjoined")
	       (1 . "Overlays and interior")
	       (7 . "Nuktas")
	       (8 . "Hiragana/Katakana voicing marks")
	       (9 . "Viramas")
	       (10 . "Start of fixed position classes")
	       (199 . "End of fixed position classes")
	       (200 . "Below left attached")
	       (202 . "Below attached")
	       (204 . "Below right attached")
	       (208 . "Left attached (reordrant around single base character)")
	       (210 . "Right attached")
	       (212 . "Above left attached")
	       (214 . "Above attached")
	       (216 . "Above right attached")
	       (218 . "Below left")
	       (220 . "Below")
	       (222 . "Below right")
	       (224 . "Left (reordrant around single base character)")
	       (226 . "Right")
	       (228 . "Above left")
	       (230 . "Above")
	       (232 . "Above right")
	       (233 . "Double below")
	       (234 . "Double above")
	       (240 . "Below (iota subscript)")))))

(defun romacs-unidata-describe-bidi-class (val)
  "Describe bidi class VAL."
  (cdr (assq val
	     '((L . "Left-to-Right")
	       (LRE . "Left-to-Right Embedding")
	       (LRO . "Left-to-Right Override")
	       (R . "Right-to-Left")
	       (AL . "Right-to-Left Arabic")
	       (RLE . "Right-to-Left Embedding")
	       (RLO . "Right-to-Left Override")
	       (PDF . "Pop Directional Format")
	       (LRI . "Left-to-Right Isolate")
	       (RLI . "Right-to-Left Isolate")
	       (FSI . "First Strong Isolate")
	       (PDI . "Pop Directional Isolate")
	       (EN . "European Number")
	       (ES . "European Number Separator")
	       (ET . "European Number Terminator")
	       (AN . "Arabic Number")
	       (CS . "Common Number Separator")
	       (NSM . "Non-Spacing Mark")
	       (BN . "Boundary Neutral")
	       (B . "Paragraph Separator")
	       (S . "Segment Separator")
	       (WS . "Whitespace")
	       (ON . "Other Neutrals")))))

(defun romacs-unidata-describe-decomposition (val)
  "Describe decomposition VAL."
  (mapconcat
   #'(lambda (x)
       (if (symbolp x) (symbol-name x)
	 (concat (string ?')
		 (compose-string (string x) 0 1 (string ?\t x ?\t))
		 (string ?'))))
   val " "))

(defun romacs-unidata-describe-bidi-bracket-type (val)
  "Describe bidi bracket type VAL."
  (cdr (assq val
	     '((n . "Not a paired bracket character.")
	       (o . "Opening paired bracket character.")
	       (c . "Closing paired bracket character.")))))

(provide 'romacs-unidata)
;;; romacs-unidata.el ends here
