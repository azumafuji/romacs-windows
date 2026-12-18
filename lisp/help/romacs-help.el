;;; romacs-help.el --- GNU's help primitives in Lisp -*- lexical-binding: t; -*-
;; Copyright (C) 1985-1988, 1993-1995, 1998-2026 Free Software
;; Foundation, Inc.
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; The primitives help.el and help-fns.el call to describe keymaps,
;; char-tables and syntax: `describe-buffer-bindings' (C-h b, C-h m),
;; `describe-vector', `help--describe-vector' (a keymap's vectors and
;; char-tables), `text-char-description' and
;; `internal-describe-syntax-value' (describe-syntax).  GNU writes them in
;; C; Romacs in Lisp, over the keymap primitives, keeping
;; GNU's output byte for byte.
;;
;; Adapted from GNU src/keymap.c (`describe-buffer-bindings',
;; `describe_vector', `describe-vector', `help--describe-vector',
;; `text-char-description') and src/syntax.c
;; (`internal-describe-syntax-value').

;;; Code:

(defvar describe-bindings-check-shadowing-in-ranges nil
  "If non-nil, consider command shadowing when describing ranges of keys.
If the value is t, describing bindings of consecutive keys will not
report them as a single range if they are shadowed by different
minor-mode commands.
If the value is `ignore-self-insert', assume that consecutive keys
bound to `self-insert-command' are not all shadowed; this speeds up
commands such as \\[describe-bindings] and \\[describe-mode], but could
miss some shadowing.  Any other non-nil value is treated as t.

Beware: setting this non-nil could potentially slow down commands
that describe key bindings.  That is why the default is nil.")

(defconst romacs-help--8-bit-start #x3FFF80
  "The first raw 8-bit character: a char-table's ranges stop before it
\(keymap.c describe_vector, MAX_5_BYTE_CHAR + 1).")

;;;; Keys and characters

(defun text-char-description (character)
  "Return the description of CHARACTER in standard Emacs notation.
CHARACTER must be a valid character code that passes the `characterp' test.
Control characters turn into \"^char\", and characters with Meta and other
modifiers signal an error, as they are not valid character codes.
This differs from `single-key-description' which accepts character events,
and thus doesn't enforce the `characterp' condition, turns control
characters into \"C-char\", and uses the 2**27 bit for Meta.
See Info node `(elisp)Describing Characters' for examples."
  (unless (characterp character) (signal 'wrong-type-argument (list 'characterp character)))
  (cond ((> character 127) (string character))
        ((< character 32) (string ?^ (+ character 64)))
        ((= character 127) (string ?^ ??))
        (t (string character))))

(defun romacs-help--insertable (string)
  "STRING with each character above #x10FFFF that is not a raw byte as
U+FFFD, one column as GNU counts it, so a section aligns as GNU's: a
Romacs buffer cannot hold one (ledger/divergences VM2-HELP-EXTENDED)."
  (if (not (seq-some (lambda (c) (< #x10FFFF c #x3FFF80)) string))
      string
    (mapconcat (lambda (c) (string (if (< #x10FFFF c #x3FFF80) #xFFFD c))) string "")))

(defun romacs-help--key (key prefix keymap-p)
  "KEY's description after PREFIX, in the key-binding face in a keymap
\(describe_key_maybe_fontify)."
  (let ((description (romacs-help--insertable (key-description key prefix))))
    (when keymap-p
      (add-text-properties 0 (length description) '(font-lock-face help-key-binding) description))
    description))

(defun romacs-help--shadow-lookup (shadow key)
  "KEY's binding in the SHADOW keymaps, defaults included; nil when KEY
is too long for them (keymap.c shadow_lookup)."
  (let ((value (lookup-key shadow key t)))
    (unless (natnump value) value)))

;;;; Vectors and char-tables

(defun romacs-help--check-vector (vector)
  (unless (or (vectorp vector) (char-table-p vector))
    (signal 'wrong-type-argument (list 'vector-or-char-table-p vector))))

(defun romacs-help--char-table-ranges (table)
  "TABLE's values as ascending (FROM TO VALUE), each the widest run of
`eq' values, TABLE's own slots only (no parent), a slot holding nil
taking the default, and no run crossing into the raw 8-bit characters
\(chartab.c char_table_ref_and_range)."
  (let ((parent (char-table-parent table)) (default (char-table-range table nil)) (runs nil) (merged nil))
    (unwind-protect
        (progn
          (set-char-table-parent table nil)
          (map-char-table (lambda (key value)
                            (push (if (consp key) (list (car key) (cdr key) value) (list key key value)) runs))
                          table))
      (set-char-table-parent table parent))
    (setq runs (sort runs (lambda (a b) (< (car a) (car b)))))
    ;; A gap holds nil, which reads as the default.
    (let ((next 0))
      (dolist (run (append runs (list (list (1+ (max-char)) (1+ (max-char)) nil))))
        (when (and default (< next (car run)))
          (push (list next (1- (car run)) default) merged))
        (when (<= (car run) (max-char)) (push run merged))
        (setq next (1+ (nth 1 run)))))
    (setq merged (nreverse merged))
    ;; Widest runs of one value, split before the raw 8-bit characters.
    (let ((result nil))
      (dolist (run merged)
        (let ((last (car result)))
          (if (and last (eq (nth 2 last) (nth 2 run)) (= (1+ (nth 1 last)) (car run))
                   (not (= (car run) romacs-help--8-bit-start)))
              (setcar (cdr last) (nth 1 run))
            (push (copy-sequence run) result))))
      (let ((split nil))
        (dolist (run (nreverse result))
          (if (and (< (car run) romacs-help--8-bit-start) (>= (nth 1 run) romacs-help--8-bit-start))
              (progn (push (list (car run) (1- romacs-help--8-bit-start) (nth 2 run)) split)
                     (push (list romacs-help--8-bit-start (nth 1 run) (nth 2 run)) split))
            (push run split)))
        (nreverse split)))))

(defun romacs-help--describe-entry (state from definition last)
  "Describe DEFINITION, bound from FROM in the vector STATE describes, as
one entry; return the last index it covers, LAST at most
\(describe_vector's loop body)."
  (pcase-let* ((`(,vector ,prefix ,describer ,element ,partial ,shadow ,entire-map ,keymap-p ,mention-shadow ,elt-prefix ,first) state)
              ;; A char-table's run is one entry up to its end; a vector's
              ;; slots join below.
              (i (if (char-table-p vector) (1- last) from)) (shadowed-by nil) (this-shadowed nil))
    (catch 'skip
      (when (and partial (symbolp definition) (get definition 'suppress-keymap)) (throw 'skip nil))
      (let ((key (vector from)))
        (when shadow
          (setq shadowed-by (romacs-help--shadow-lookup shadow key))
          (when (and shadowed-by (not (eq shadowed-by definition)))
            (if mention-shadow (setq this-shadowed t) (throw 'skip nil))))
        (when (and entire-map (not (eq (lookup-key entire-map key t) definition))) (throw 'skip nil))
        (when (car first) (insert "\n") (setcar first nil))
        (when elt-prefix (insert elt-prefix))
        (insert (romacs-help--key key prefix keymap-p))
        ;; Consecutive vector slots with an `equal' definition are one range.
        (unless (char-table-p vector)
          (let (next)
            (while (and (< (1+ i) last)
                        (setq next (keymap--get-keyelt (aref vector (1+ i)) nil))
                        (equal next definition))
              (setq i (1+ i)))))
        (when (and describe-bindings-check-shadowing-in-ranges (char-table-p vector) (/= i from)
                   (or (not (eq describe-bindings-check-shadowing-in-ranges 'ignore-self-insert))
                       (not (eq definition 'self-insert-command))))
          ;; The range ends before its first key shadowed otherwise.
          (let ((j (1+ from)))
            (while (<= j i)
              (unless (equal (romacs-help--shadow-lookup shadow (vector j)) shadowed-by)
                (setq i (1- j)))
              (setq j (1+ j)))))
        (when (/= i from)
          (insert " .. ")
          (when elt-prefix (insert elt-prefix))
          (insert (romacs-help--key (vector i) prefix keymap-p)))
        (funcall element definition describer)
        (when this-shadowed
          (backward-char 1)
          (insert (if (symbolp shadowed-by)
                      (format-message "  (currently shadowed by `%s')" shadowed-by)
                    "  (currently shadowed)"))
          (forward-char 1))))
    i))

(defun romacs-help--describe-vector (vector prefix describer element partial shadow entire-map keymap-p mention-shadow)
  "Insert a description of VECTOR's contents, calling ELEMENT with each
definition and DESCRIBER (keymap.c describe_vector)."
  (let* ((elt-prefix (and (not keymap-p) prefix (> (length prefix) 0)
                          (concat (key-description prefix) " ")))
         (prefix (and keymap-p prefix))
         (state (list vector prefix describer element partial shadow entire-map keymap-p mention-shadow
                      elt-prefix (list t))))
    (if (char-table-p vector)
        (dolist (run (romacs-help--char-table-ranges vector))
          (let ((from (car run)) (to (nth 1 run)) (definition (keymap--get-keyelt (nth 2 run) nil)))
            (when definition
              (while (<= from to)
                (setq from (1+ (romacs-help--describe-entry state from definition (1+ to))))))))
      (let ((i 0) (size (length vector)))
        (while (< i size)
          (let ((definition (keymap--get-keyelt (aref vector i) nil)))
            (setq i (1+ (if definition (romacs-help--describe-entry state i definition size) i)))))))
    (when (and (char-table-p vector) (char-table-range vector nil))
      (when elt-prefix (insert elt-prefix))
      (insert "default")
      (funcall element (char-table-range vector nil) describer))))

(defun describe-vector (vector &optional describer)
  "Insert a description of contents of VECTOR.
This is text showing the elements of vector matched against indices.
DESCRIBER is the output function used; nil means use `princ'."
  (let ((standard-output (current-buffer)))
    (romacs-help--check-vector vector)
    (romacs-help--describe-vector vector nil (or describer #'princ)
                                  (lambda (definition describer)
                                    (indent-to 16 1)
                                    (funcall describer definition)
                                    (terpri))
                                  nil nil nil nil nil)
    nil))

(defun help--describe-vector (vector prefix describer partial shadow entire-map mention-shadow)
  "Insert in the current buffer a description of the contents of VECTOR.
Call DESCRIBER to insert the description of one value found in VECTOR.

PREFIX is a string describing the key which leads to the keymap that
this vector is in.

If PARTIAL, it means do not mention suppressed commands.

SHADOW is a list of keymaps that shadow this map.
If it is non-nil, look up the key in those maps and don't mention it
if it is defined by any of them.

ENTIRE-MAP is the keymap in which this vector appears.
If the definition in effect in the whole map does not match
the one in this keymap, we ignore this one."
  (let ((standard-output (current-buffer)))
    (romacs-help--check-vector vector)
    (romacs-help--describe-vector vector prefix describer
                                  (lambda (definition describer) (funcall describer definition))
                                  partial shadow entire-map t mention-shadow)
    nil))

;;;; All of a buffer's bindings

(defun romacs-help--insert-keyboard-translations ()
  (let ((heading "Keyboard translations:\n\nYou type        Translation\n--------        -----------\n"))
    (dotimes (c (length keyboard-translate-table))
      (unless (= (aref keyboard-translate-table c) c)
        (when heading (insert heading) (setq heading nil))
        (insert (single-key-description (aref keyboard-translate-table c)))
        (indent-to 16 1)
        (insert (single-key-description c) "\n")))
    (insert "\n")))

(defun romacs-help--local-maps (buffer)
  "Return BUFFER's (TITLE . MAP) pairs at point, highest precedence first."
  (with-current-buffer buffer
    (let ((minor (romacs--minor-mode-maps))
          (keymap (romacs--keymap-at-point 'keymap))
          (local (romacs--keymap-at-point 'local-map))
          (own (current-local-map)))
      (append
       (when keymap (list (cons "\f\n`keymap' Property Bindings" keymap)))
       (mapcar (lambda (entry)
                 (cons (format "\f\n`%s' Minor Mode Bindings" (car entry)) (cdr entry)))
               minor)
       (when local
         (list (cons (if (eq local own)
                         (format "\f\n`%s' Major Mode Bindings" major-mode)
                       "\f\n`local-map' Property Bindings")
                     local)))))))

(defun describe-buffer-bindings (buffer &optional prefix menus)
  "Insert the list of all defined keys and their definitions.
The list is inserted in the current buffer, while the bindings are
looked up in BUFFER.
The optional argument PREFIX, if non-nil, should be a key sequence;
then we display only bindings that start with that prefix.
The optional argument MENUS, if non-nil, says to mention menu bindings.
\(Ordinarily these are omitted from the output.)"
  (unless (bufferp buffer) (signal 'wrong-type-argument (list 'bufferp buffer)))
  (let* ((nomenu (not menus))
         (shadow nil)
         (bindings (lambda (map title &optional global)
                     (help--describe-map-tree map t shadow prefix title nomenu nil global nil buffer)
                     (unless global (push map shadow))))
         (translations (lambda (map title)
                         (when map
                           (help--describe-map-tree map nil nil prefix title nomenu t nil nil buffer)))))
    (when (and (stringp keyboard-translate-table) prefix)
      (romacs-help--insert-keyboard-translations))
    (funcall translations key-translation-map "Key translations")
    (let* ((terminal overriding-terminal-local-map)
           (override (or terminal overriding-local-map)))
      (when override (funcall bindings override "\f\nOverriding Bindings"))
      (when (or terminal (not override))
        (dolist (entry (romacs-help--local-maps buffer))
          (funcall bindings (cdr entry) (car entry)))))
    (funcall bindings (current-global-map) "\f\nGlobal Bindings" t)
    (funcall translations local-function-key-map "\f\nFunction key map translations")
    (funcall translations input-decode-map "\f\nInput decoding map translations")
    nil))

;;;; Syntax

(defconst romacs-help--syntax-classes
  ["whitespace" "punctuation" "word" "symbol" "open" "close" "prefix" "string"
   "math" "escape" "charquote" "comment" "endcomment" "inherit" "comment fence" "string fence"]
  "Each syntax class's name, by class code (syntax.c).")

(defconst romacs-help--syntax-flags
  '(("1" #x010000 ",\n\t  is the first character of a comment-start sequence")
    ("2" #x020000 ",\n\t  is the second character of a comment-start sequence")
    ("3" #x040000 ",\n\t  is the first character of a comment-end sequence")
    ("4" #x080000 ",\n\t  is the second character of a comment-end sequence")
    ("p" #x100000)
    ("b" #x200000 " (comment style b)")
    ("c" #x800000 " (comment style c)")
    ("n" #x400000 " (nestable)"))
  "Syntax flags in display order, each (LETTER MASK [EXPLANATION]).
The prefix explanation follows the others and uses the current keymaps.")

(defun romacs-help--active-syntax-flags (bits)
  (unless (zerop (logand bits #xff0000))
    (let (flags)
      (dolist (flag romacs-help--syntax-flags (nreverse flags))
        (unless (zerop (logand bits (cadr flag))) (push flag flags))))))

(defun internal-describe-syntax-value (syntax)
  "Insert a description of the internal syntax description SYNTAX at point."
  (let* ((bits (car-safe syntax))
         (code (and (fixnump bits) (logand bits #xff)))
         (match (cdr-safe syntax)))
    (cond
     ((null syntax) (insert "default"))
     ((char-table-p syntax) (insert "deeper char-table ..."))
     ((or (not code) (>= code (length romacs-help--syntax-classes))
          (and match (not (characterp match))))
      (insert "invalid"))
     (t
      (let ((flags (romacs-help--active-syntax-flags bits)))
        (insert (aref " .w_()'\"$\\/<>@!|" code))
        (insert (or match " "))
        (dolist (flag flags) (insert (car flag)))
        (insert "\twhich means: " (aref romacs-help--syntax-classes code))
        (when match (insert ", matches " match))
        (dolist (flag flags)
          (when-let* ((explanation (nth 2 flag))) (insert explanation)))
        (when (assoc "p" flags)
          (insert (substitute-command-keys
                   ",\n\t  is a prefix character for `backward-prefix-chars'")))))))
  syntax)

;;;; Where Rust defines a primitive or a variable

;; GNU's help and xref find a DEFUN or DEFVAR through the DOC file
;; (`help-C-file-name') and search its C file (`find-function-C-source').
;; Romacs's primitives and the variables its Rust declares answer from the
;; primitive registry instead (`romacs--rust-definition'): their file,
;; relative to the Romacs source tree `source-directory' names, and the line
;; of their registration.  What Lisp defines still goes where GNU's goes.

(defun romacs-help--primitive (definition)
  "The primitive DEFINITION is, under any advice, else nil."
  (when (advice--p definition) (setq definition (advice--cd*r definition)))
  (and (subrp definition) definition))

(defun romacs-help--rust-definition (object kind)
  "Where Rust defines OBJECT: (FILE LINE TEXT), or nil.
KIND `defvar' means OBJECT is a variable; else OBJECT is a function, or
a symbol naming one, which is a primitive when Rust defines it."
  (if (eq kind 'defvar)
      (and (symbolp object) (romacs--rust-definition object 'defvar))
    (let ((primitive (romacs-help--primitive (if (symbolp object) (indirect-function object) object))))
      (and primitive (romacs--rust-definition primitive nil)))))

(defvar romacs-help--gnu-wording nil
  "Non-nil while a batch session words a help header as GNU's does.")

(defun romacs-help--batch-header (header &rest args)
  "Run HEADER on ARGS, `help-fns-function-description-header', keeping
GNU's \"C source code\" in batch, as GNU's tests pin it (VM2-HELP-SOURCE)."
  (let ((romacs-help--gnu-wording noninteractive))
    (apply header args)))

(defun romacs-help--rust-site-file (object type)
  "The Rust file defining OBJECT, whether or not a Lisp file does, else nil.
OBJECT and TYPE are as `romacs-help--rust-file' takes them."
  (if (eq type 'defvar)
      (car (romacs-help--rust-definition object 'defvar))
    (let ((definition (cond ((not (symbolp type)) type)
                            ((and (eq type 'defun) (symbolp object)) (indirect-function object)))))
      (and definition (car (romacs-help--rust-definition definition 'defun))))))

(defun romacs-help--rust-file (object type &optional _also-c-source)
  "The Rust file defining OBJECT where no Lisp file does, else nil.
As `find-lisp-object-file-name' takes OBJECT and TYPE: a variable for
TYPE `defvar'; else a function, TYPE its definition or `defun' for
OBJECT's own, when that is a primitive, advised or not.  Only a Rust
file asks `symbol-file', which walks all of `load-history': without
one, the advised function searches it anyway."
  (let ((file (and (not romacs-help--gnu-wording) (romacs-help--rust-site-file object type))))
    (and file
         (not (and (symbolp object)
                   (symbol-file object (if (eq type 'defvar) 'defvar 'defun))))
         file)))

(defun romacs-help--C-file-name (subr-or-var kind)
  "`help-C-file-name' of a primitive or a variable Rust defines: its file."
  (car (romacs-help--rust-definition subr-or-var (if (eq kind 'var) 'defvar 'defun))))

(defun romacs-help--rust-source (symbol type file)
  "Where Rust defines SYMBOL in FILE, as `find-function-C-source' finds
a DEFUN: (BUFFER . POSITION).  TYPE `defvar' means a variable.  FILE is
relative to the Romacs source tree `source-directory' names; without
it, a `user-error' names the file."
  (let ((site (romacs-help--rust-definition symbol (if (eq type 'defvar) 'defvar 'defun)))
        (path (and (stringp source-directory) (expand-file-name file source-directory))))
    (unless (and path (file-readable-p path))
      (user-error "The Rust source file %s is not available%s" file
                  (if (stringp source-directory) (format " under %s" source-directory)
                    ": no Romacs source tree (`source-directory' is nil)")))
    (with-current-buffer (find-file-noselect path)
      (without-restriction
        (goto-char (point-min))
        (let ((line (nth 1 site)) (text (nth 2 site)))
          ;; The registered line, while it still holds the registration;
          ;; else the registration wherever the file now has it.
          (cond ((and line text (zerop (forward-line (1- line)))
                      (search-forward text (line-end-position) t))
                 (cons (current-buffer) (line-beginning-position)))
                ((and text (progn (goto-char (point-min)) (search-forward text nil t)))
                 (cons (current-buffer) (line-beginning-position)))
                (t (error "Can't find source for %s" symbol))))))))

(defun romacs-help--search-rust (symbol type library)
  "`find-function-search-for-symbol' for a LIBRARY in Romacs's Rust."
  (and (stringp library) (string-match-p "\\`crates/.*\\.rs\\'" library)
       (romacs-help--rust-source symbol type library)))

;;;; A build without its source tree

;; `source-directory' is nil when no Romacs source tree is there, where
;; GNU's is always the build's source directory, present or not.

(defun romacs-help--repository-git (function dir)
  "FUNCTION (version.el's git query) on DIR; nil, its answer for sources
not under version control, when there is no DIR."
  (and dir (funcall function dir)))

(defun romacs-help--info-default-dirs (dirs)
  "`Info-default-dirs' DIRS without the source tree's info/ when there is
no source tree: it would be the working directory's."
  (if (or (stringp source-directory) (not (equal (car dirs) (expand-file-name "info/" nil))))
      dirs
    (cdr dirs)))

(with-eval-after-load "version"
  (advice-add 'emacs-repository-version-git :around #'romacs-help--repository-git)
  (advice-add 'emacs-repository-branch-git :around #'romacs-help--repository-git))
(with-eval-after-load 'info
  (advice-add 'Info-default-dirs :filter-return #'romacs-help--info-default-dirs))

(with-eval-after-load 'help-fns
  (advice-add 'find-lisp-object-file-name :before-until #'romacs-help--rust-file)
  (advice-add 'help-fns-function-description-header :around #'romacs-help--batch-header)
  (advice-add 'help-C-file-name :before-until #'romacs-help--C-file-name))
(with-eval-after-load 'find-func
  (advice-add 'find-function-search-for-symbol :before-until #'romacs-help--search-rust))

(provide 'romacs-help)
;;; romacs-help.el ends here
