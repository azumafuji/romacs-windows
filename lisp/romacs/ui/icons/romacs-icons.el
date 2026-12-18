;;; romacs-icons.el --- Icons for files, directories, modes and buffers  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; romacs-icons-roles.el defines `romacs-icon', the settings and the
;; faces.  `romacs-icons-for-file' and `romacs-icons-for-directory' use
;; the names in romacs-icons-files.el.
;; `romacs-icons-for-mode' uses romacs-icons-tables.el.
;; `romacs-icons-for-buffer' and `romacs-icons-for-completion' use both.
;; romacs-icons-surfaces.el shows icons in Dired and Ibuffer,
;; romacs-complete.el in completion.  nerd-icons.el provides the nerd-icons API.

;;; Code:

(require 'cl-lib)
(require 'romacs-icons-roles)
(require 'romacs-icons-tables)

(defcustom romacs-icons-kinds
  '((file "nf-md-file_outline" romacs-icons-dim)
    (dotfile "nf-oct-gear" romacs-icons-dim)
    (directory "nf-custom-folder_oct" romacs-icons-blue)
    (symlink "nf-cod-file_symlink_file" romacs-icons-cyan))
  "Icons for what no table names: (KIND GLYPH FACE), a file, a file whose
name begins with a dot, a directory and a symbolic link."
  :type '(repeat (list symbol string (choice (const nil) face)))
  :group 'romacs-icons)

(defvar romacs-icons--index nil
  "The tables' icons, indexed: (TABLES . INDEX), TABLES the values of the
tables INDEX was built from (`romacs-icons--tables').")

(defun romacs-icons--tables ()
  "The tables icons are picked from, in `romacs-icons--index' order."
  (list romacs-icons-file-names romacs-icons-file-prefixes romacs-icons-file-suffixes
        romacs-icons-file-extensions romacs-icons-directories romacs-icons-modes romacs-icons-kinds))

(defun romacs-icons--string (row)
  "ROW's icon, (KEY GLYPH FACE) as a string, or nil for a glyph Romacs Icons lacks."
  (when-let* ((code (romacs-icons--codepoint (nth 1 row))))
    (propertize (string code) 'face (if (nth 2 row) (list (nth 2 row) 'romacs-icon) 'romacs-icon))))

(defun romacs-icons--hash (rows test)
  "ROWS' icons by key, compared with TEST; the first row for a key wins."
  (let ((table (make-hash-table :test test :size (length rows))))
    (dolist (row rows table)
      (let ((key (if (stringp (car row)) (downcase (car row)) (car row))))
        (unless (gethash key table)
          (puthash key (romacs-icons--string row) table))))))

(defun romacs-icons--affixes (rows last)
  "ROWS' (KEY . ICON) by KEY's first character, or with LAST its last,
the longest KEY first."
  (let ((table (make-hash-table)))
    (dolist (row (reverse rows))
      (let ((key (downcase (car row))))
        (when (> (length key) 0)
          (push (cons key (romacs-icons--string row))
                (gethash (aref key (if last (1- (length key)) 0)) table)))))
    (maphash (lambda (char entries)
               (puthash char (sort entries (lambda (a b) (> (length (car a)) (length (car b))))) table))
             table)
    table))

(defun romacs-icons--index ()
  "The tables' icons, indexed as a plist, built again once a table changed."
  (let ((tables (romacs-icons--tables)))
    (unless (and romacs-icons--index (cl-every #'eq tables (car romacs-icons--index)))
      (setq romacs-icons--index
            (cons tables
                  (list :names (romacs-icons--hash romacs-icons-file-names 'equal)
                        :prefixes (romacs-icons--affixes romacs-icons-file-prefixes nil)
                        :suffixes (romacs-icons--affixes romacs-icons-file-suffixes t)
                        :extensions (romacs-icons--hash romacs-icons-file-extensions 'equal)
                        :directories (romacs-icons--hash romacs-icons-directories 'equal)
                        :modes (romacs-icons--hash romacs-icons-modes 'eq)
                        :kinds (romacs-icons--hash romacs-icons-kinds 'eq)
                        :by-mode (make-hash-table :test 'eq)
                        :dired-props (make-hash-table :test 'eq)))))
    (cdr romacs-icons--index)))

(defun romacs-icons--affix (key entries test)
  "The icon of the first of ENTRIES, (AFFIX . ICON), whose AFFIX KEY has by TEST."
  (let (found)
    (while (and entries (not found))
      (when (funcall test (caar entries) key)
        (setq found (cdar entries)))
      (setq entries (cdr entries)))
    found))

(defun romacs-icons--extension (name)
  "Bare file NAME's extension after its last dot (ignoring a leading dot), or nil."
  (let ((i (1- (length name))) found)
    (while (and (> i 0) (not found))
      (if (= (aref name i) ?.)
          (setq found (substring name (1+ i)))
        (setq i (1- i))))
    found))

(defun romacs-icons--file (name index)
  "The icon INDEX's tables give the file NAME, without its directory, or nil."
  (let* ((key (downcase name)) (length (length key)))
    (and (> length 0)
         (or (gethash key (plist-get index :names))
             (when-let* ((entries (gethash (aref key 0) (plist-get index :prefixes))))
               (romacs-icons--affix key entries #'string-prefix-p))
             (when-let* ((entries (gethash (aref key (1- length)) (plist-get index :suffixes))))
               (romacs-icons--affix key entries #'string-suffix-p))
             (when-let* ((extension (romacs-icons--extension key)))
               (gethash extension (plist-get index :extensions)))))))

(defun romacs-icons--mode (mode index)
  "The icon of MODE or of its nearest parent INDEX names, or nil."
  (let* ((cache (plist-get index :by-mode))
         (found (gethash mode cache 'unknown)))
    (when (eq found 'unknown)
      (let ((modes (plist-get index :modes)))
        (setq found (cl-some (lambda (m) (gethash m modes)) (derived-mode-all-parents mode))))
      ;; A mode not loaded yet has no parents to know.
      (when (or found (not (autoloadp (symbol-function mode))))
        (puthash mode found cache)))
    found))

(defun romacs-icons-for-kind (kind)
  "The icon of KIND, `file', `dotfile', `directory' or `symlink'
\(`romacs-icons-kinds'), or nil when Romacs Icons does not show
\(`romacs-icons-p')."
  (when (romacs-icons-p)
    (gethash kind (plist-get (romacs-icons--index) :kinds))))

(defun romacs-icons--file-or-kind (name index)
  "The icon INDEX gives the bare file NAME, else a dotfile's or file's."
  (or (romacs-icons--file name index)
      (gethash (if (string-prefix-p "." name) 'dotfile 'file) (plist-get index :kinds))))

(defun romacs-icons--directory (name index)
  "The icon INDEX gives the bare directory NAME, else a directory's."
  (or (gethash (downcase name) (plist-get index :directories))
      (gethash 'directory (plist-get index :kinds))))

(defun romacs-icons-for-file (file)
  "FILE's icon, by its name (`romacs-icons-file-names' and the tables after
it), or nil when Romacs Icons does not show (`romacs-icons-p')."
  (when (romacs-icons-p)
    (romacs-icons--file-or-kind (file-name-nondirectory file) (romacs-icons--index))))

(defun romacs-icons-for-directory (directory)
  "DIRECTORY's icon, by its name (`romacs-icons-directories'), or nil when
Romacs Icons does not show (`romacs-icons-p')."
  (when (romacs-icons-p)
    (romacs-icons--directory (file-name-nondirectory (directory-file-name directory))
                             (romacs-icons--index))))

(defun romacs-icons-for-mode (mode)
  "MODE's icon, or its nearest parent's (`romacs-icons-modes'); nil where
none has one or when Romacs Icons does not show (`romacs-icons-p')."
  (when (romacs-icons-p)
    (romacs-icons--mode mode (romacs-icons--index))))

(defun romacs-icons-for-buffer (&optional buffer)
  "BUFFER's icon: its file's where a table names the file, else its major
mode's, else a file's; nil when Romacs Icons does not show (`romacs-icons-p')."
  (when (romacs-icons-p)
    (let ((index (romacs-icons--index))
          (file (buffer-file-name buffer)))
      (or (and file (romacs-icons--file (file-name-nondirectory file) index))
          (romacs-icons--mode (buffer-local-value 'major-mode (or buffer (current-buffer))) index)
          (gethash 'file (plist-get index :kinds))))))

(defun romacs-icons-for-completion (category candidate)
  "What goes before CANDIDATE, of completion CATEGORY: its icon and a space,
two spaces for a candidate of a category with icons that has none, nil
for a category without icons.  A file's, a directory's, a buffer's, a
major mode command's."
  (when (eq category 'multi-category)
    (when-let* ((real (get-text-property 0 'multi-category candidate)))
      (setq category (car real) candidate (cdr real))))
  (when-let* ((icon (and (romacs-icons-p)
                         (pcase category
                           ((or 'file 'project-file 'recentf)
                            (if (string-suffix-p "/" candidate)
                                (romacs-icons-for-directory candidate)
                              (romacs-icons-for-file candidate)))
                           ((or 'buffer 'project-buffer)
                            (if-let* ((buffer (get-buffer candidate))) (romacs-icons-for-buffer buffer) ""))
                           ('command
                            (let ((symbol (intern-soft candidate)))
                              (or (and symbol (romacs-icons-for-mode symbol)) "")))))))
    (if (equal icon "") "  " (concat icon " "))))

;; nerd-icons' API is built in (lisp/romacs/ui/icons/nerd-icons.el): a package that
;; requires nerd-icons finds it, and package.el installs no copy.
(add-to-list 'package--builtin-versions '(nerd-icons 0 1 0))

(provide 'romacs-icons)
;;; romacs-icons.el ends here
