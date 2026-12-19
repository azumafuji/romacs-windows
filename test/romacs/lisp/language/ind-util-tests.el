;;; ind-util-tests.el --- Indian conversions on Unicode text -*- lexical-binding: t; -*-

;; GNU's map from old Emacs Devanagari glyph characters to UCS keyed
;; characters above #x10FFFF, which no buffer here holds; it is empty
;; (ledger/divergences/VM2-INDIAN-2-COLUMN.md), and its converter, like
;; `indian-compose-region', runs on Unicode text and changes nothing.

(require 'ert)
(require 'ind-util)

(defconst ind-util-tests--text "क्षत्रिय हिन्दी"
  "Devanagari, every character of which has a `composition-function-table' entry.")

(ert-deftest ind-util-2-column-conversion-leaves-unicode-alone ()
  (should-not indian-2-colum-to-ucs)
  (with-temp-buffer
    (insert ind-util-tests--text)
    (indian-2-column-to-ucs-region (point-min) (point-max))
    (should (equal (buffer-string) ind-util-tests--text))))

(ert-deftest ind-util-compose-skips-rule-entries ()
  ;; A `composition-function-table' entry is a list of rule vectors, not
  ;; a function: GNU's `fboundp' on it signalled, for any Devanagari.
  (should (consp (aref composition-function-table ?क)))
  (should (equal (indian-compose-string ind-util-tests--text) ind-util-tests--text)))

;; IS 13194 (ISCII): Romacs's conversions go through raw bytes
;; (ledger/divergences/VM2-ISCII-RAW-BYTES.md).  ind-util-gnu.eld is
;; pinned GNU's recording (ind-util-gnu-record.el beside it): each
;; character of the table with its `in-is13194-devanagari' bytes and
;; GNU's decoding of them, and a mixed Latin and Devanagari line.

(defconst ind-util-tests--gnu
  (with-temp-buffer
    (insert-file-contents
     (expand-file-name "ind-util-gnu.eld"
                       (file-name-directory (or load-file-name buffer-file-name))))
    (read (current-buffer)))
  "Pinned GNU's ISCII coding.
Its (CHAR BYTES DECODED) entries, then (:mixed TEXT BYTES DECODED).")

(defconst ind-util-tests--to-original
  '(#x090c #x093d #x0944 #x0950 #x0960 #x0961 #x0962 #x0963 #x0965 #x0951 #x0952 #x0911)
  "Characters whose ISCII bytes GNU decodes to another text, and Romacs to them.
Vocalic L, avagraha, vowel sign vocalic RR, OM, vocalic RR and LL,
vowel signs vocalic L and LL (a letter or sign followed by nukta),
double danda (two dandas), the stress signs udatta and anudatta
(GNU leaves their ATR byte as a charset character above #x10FFFF), and
candra O (#xb2, which GNU decodes as candra E, whose byte is #xae).
The Unicode Standard 15.0, section 12.1, has ISCII-1991 text convert
to Unicode and back without loss; the pairs are GNU's own encoding
table's, none checked against IS 13194:1991 itself.")

(defun ind-util-tests--encode (codes)
  "The ISCII bytes of the text of CODES, as a list."
  (with-temp-buffer
    (insert (apply #'string codes))
    (indian-ucs-to-iscii-region (point-min) (point-max))
    (append (encode-coding-string (buffer-string) 'raw-text) nil)))

(defun ind-util-tests--decode (bytes)
  "The text the ISCII BYTES decode to, as a list of code points."
  (with-temp-buffer
    (insert (string-to-multibyte (apply #'unibyte-string bytes)))
    (indian-iscii-to-ucs-region (point-min) (point-max))
    (append (buffer-string) nil)))

(ert-deftest ind-util-iscii-encodes-every-entry-as-gnu-does ()
  (let ((entries (butlast ind-util-tests--gnu)))
    (should (= (length entries) 128))
    (dolist (entry entries)
      (should (equal (list (car entry) (ind-util-tests--encode (list (car entry))))
                     (list (car entry) (nth 1 entry)))))))

(ert-deftest ind-util-iscii-decodes-every-entry ()
  ;; As GNU does, but for the twelve GNU decodes to another text.
  (let ((differing nil))
    (dolist (entry (butlast ind-util-tests--gnu))
      (pcase-let ((`(,char ,bytes ,gnu) entry))
        (if (memq char ind-util-tests--to-original)
            (progn
              (push char differing)
              (should-not (equal gnu (list char)))
              (should (equal (list char gnu (ind-util-tests--decode bytes)) (list char gnu (list char)))))
          (should (equal (list char (ind-util-tests--decode bytes)) (list char gnu))))))
    (should (equal (sort differing #'<) (sort (copy-sequence ind-util-tests--to-original) #'<)))))

(ert-deftest ind-util-iscii-round-trips-a-mixed-line ()
  ;; Latin, Devanagari, a consonant with nukta (decomposed, as NFC has
  ;; it), vocalic L and OM: GNU's bytes, and back to the line itself.
  (pcase-let ((`(:mixed ,text ,bytes ,_gnu) (car (last ind-util-tests--gnu))))
    (should (equal (ind-util-tests--encode text) bytes))
    (should (equal (ind-util-tests--decode bytes) text))))

(ert-deftest ind-util-iscii-coding-converts-through-the-table ()
  (should (eq (coding-system-get 'in-is13194-devanagari :post-read-conversion)
              'in-is13194-post-read-conversion)))

(ert-deftest ind-util-iscii-decoding-refuses-a-unibyte-buffer ()
  ;; Its bytes would be lost: the Devanagari they decode to needs a
  ;; multibyte buffer.
  (with-temp-buffer
    (set-buffer-multibyte nil)
    (insert "\xb3\xe8\xd1")
    (should-error (indian-iscii-to-ucs-region (point-min) (point-max)))
    (should (equal (buffer-string) "\xb3\xe8\xd1"))))

(ert-deftest ind-util-iscii-decoding-keeps-a-byte-it-cannot-map ()
  ;; #xff is no ISCII byte, and #xf0 begins only #xf0 #xb5 and #xf0 #xb8:
  ;; both stay raw bytes between the letters decoded around them.
  (with-temp-buffer
    (insert (string-to-multibyte "\xb3\xff\xd1\xf0\xd1"))
    (indian-iscii-to-ucs-region (point-min) (point-max))
    (should (equal (buffer-string)
                   (concat "\u0915" (string-to-multibyte "\xff") "\u0932"
                           (string-to-multibyte "\xf0") "\u0932")))))

(ert-deftest ind-util-itrans-matches-as-gnu-does ()
  ;; Transliteration keeps `regexp-opt' over its keys, case folding as
  ;; GNU's does: pinned GNU's answers.
  (dolist (case '(("chh" . "\u091a\u094d\u0939\u094d")
                  ("Chh" . "\u091b\u094d\u0939\u094d")
                  ("kSh" . "\u0915\u094d\u0937\u094d")
                  ("shrI" . "\u0936\u094d\u0930\u0940")))
    (with-temp-buffer
      (insert (car case))
      (indian-dev-itrans-v5-decode-region (point-min) (point-max))
      (should (equal (list (car case) (buffer-substring-no-properties (point-min) (point-max)))
                     (list (car case) (cdr case)))))))

;; Explicit and soft halant (romacs#339): virama and ZWNJ, virama and
;; ZWJ, matched before a single virama or nukta in either direction.

(defun ind-util-tests--round-trips (cases)
  "Check each (TEXT BYTES) of CASES encodes to BYTES and decodes back."
  (pcase-dolist (`(,text ,bytes) cases)
    (should (equal (list text (ind-util-tests--encode text)) (list text bytes)))
    (should (equal (list bytes (ind-util-tests--decode bytes)) (list bytes text)))))

(ert-deftest ind-util-iscii-codes-explicit-and-soft-halant ()
  (ind-util-tests--round-trips '(((#x094d #x200c) (#xe8 #xe8))
                                 ((#x094d #x200d) (#xe8 #xe9)))))

(ert-deftest ind-util-iscii-codes-halant-forms-between-consonants ()
  (ind-util-tests--round-trips '(((#x0915 #x094d #x200c #x0932) (#xb3 #xe8 #xe8 #xd1))
                                 ((#x0915 #x094d #x200d #x0932) (#xb3 #xe8 #xe9 #xd1))
                                 ((#x0915 #x094d #x0932) (#xb3 #xe8 #xd1))
                                 ((#x0915 #x093c) (#xb3 #xe9)))))

(ert-deftest ind-util-iscii-keeps-single-halant-and-nukta ()
  ;; One #xe8 or #xe9 is still virama or nukta, and a ZWJ after no
  ;; virama is no ISCII: it stays as it is.
  (ind-util-tests--round-trips '(((#x094d) (#xe8))
                                 ((#x093c) (#xe9))))
  (should (equal (ind-util-tests--encode '(#x0915 #x200d #x0932))
                 '(#xb3 #xe2 #x80 #x8d #xd1))))

;;; ind-util-tests.el ends here
