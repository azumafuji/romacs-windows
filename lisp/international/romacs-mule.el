;;; romacs-mule.el --- mule.el's table builders, written for Romacs's engine -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Loaded after GNU's international/mule.el, and after every later load
;; of it (`romacs-follow-gnu-file'), whose definitions these replace (ledger/divergences/LISP-TRANSLATION-TABLE.md).

;;; Code:

(defun romacs-mule--append-mapping (table tails key char from to)
  "Append the mapping from FROM to TO at KEY in TABLE and return its last cons.
CHAR says FROM is a character.  Start at the saved tail in TAILS if
present.  Use `nconc' because a shared list can have grown via another key."
  (let ((value (aref table key))
        (new (list (cons (if char (vector from) from) to))))
    (cond ((null value) (aset table key new))
          ((consp value) (nconc (or (gethash key tails) value) new))
          (t (aset table key (cons (cons (vector key) value) new))))
    new))

(defun romacs-mule--translation-map (alist reverse)
  "Build one direction of ALIST, swapping each pair when REVERSE is non-nil.
A scalar key outside LOW..HIGH is new.  For sequence mappings and
repeated keys, keep the last list cell for the current key in TAIL
and save it in TAILS when another list takes its place."
  (let ((table (make-char-table 'translation-table))
        (tails (make-hash-table :test #'eq))
        (limit (max-char)) (low (1+ (max-char))) (high -1)
        (prev nil) (tail nil) (max-lookup 1))
    (dolist (mapping alist)
      (let* ((from (if reverse (cdr mapping) (car mapping)))
             (to (if reverse (car mapping) (cdr mapping)))
             (char (and (integerp from) (>= from 0) (<= from limit)))
             (key (if char from
                    (let ((n (length from)))
                      (when (> n max-lookup) (setq max-lookup n))
                      (when (> n 0) (aref from 0))))))
        (cond
         ((null key))
         ((eq key prev)
          (let ((next (list (cons (if char (vector from) from) to))))
            (nconc tail next)
            (setq tail next)))
         ((and char (or (< key low) (> key high) (not (aref table key))))
          (when (< key low) (setq low key))
          (when (> key high) (setq high key))
          (aset table key to))
         (t
          (when tail (puthash prev tail tails))
          (setq tail (romacs-mule--append-mapping table tails key char from to)
                prev key
                low (min key low) high (max key high))))))
    (set-char-table-extra-slot table 1 max-lookup)
    table))

(defun make-translation-table-from-alist (alist)
  "Return a translation table for the mappings of ALIST.
Each element of ALIST is (FROM . TO), FROM and TO each a character or a
vector of characters: FROM, one character or a sequence of them,
translates to TO.  The table's first extra slot holds the table of the
reverse mappings, TO to FROM.

A FROM or TO that is nil or an empty vector stands for nothing.  With
such a TO, FROM translates to nothing and the reverse table has no
mapping for the element; with such a FROM, the element is in the reverse
table alone."
  (let ((table (romacs-mule--translation-map alist nil)))
    (set-char-table-extra-slot table 0 (romacs-mule--translation-map alist t))
    table))

(provide 'romacs-mule)
;;; romacs-mule.el ends here
