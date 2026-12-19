;;; gnosis-library.el --- Library of study sources as Gnosis nodes  -*- lexical-binding: t; -*-

;; Copyright (C) 2026 Free Software Foundation, Inc.
;; Author: Thanos Apollo <public@thanosapollo.org>
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:

;; The library catalogs documents (books, papers, lecture slides) as
;; ordinary Gnosis nodes: one Org file per source under
;; `gnosis-library-subdirectory' of `gnosis-nodes-dir', its root ID the
;; source's stable ID, tagged `gnosis-library-tag'.  Its metadata is
;; plain Org the user edits: the title in #+title, tags (courses, exams)
;; in #+filetags, the rest in the root property drawer:
;;
;;   :PROPERTIES:
;;   :ID:           UUID
;;   :LIBRARY_FILE: ~/Books/anatomy.pdf
;;   :AUTHOR:       ...
;;   :YEAR:         2019
;;   :EDITION:      ...
;;   :IDENTIFIER:   ISBN or DOI
;;   :END:
;;   #+title: Anatomy
;;   #+filetags: :library:anatomy:
;;
;; Notes go below, and links to the node are ordinary Gnosis backlinks.
;; A node is a source only when it names its document; a relative path
;; is read from the node file's directory.
;; The node index (nodes, node_tag) finds the sources, so the catalog
;; needs no table of its own; the drawer is read from disk, cached by
;; the node file's modification time.  The documents stay where they
;; are: the catalog keeps only their paths.
;;
;; A source is a plist: :id :file (the document's absolute path) :title
;; :author :year (an integer when the Org value is one) :edition
;; :identifier :tags (strings, without the library tag) :node-file.

;;; Code:

(require 'cl-lib)
(require 'seq)
(require 'org-id)
(require 'gnosis-db)
(require 'gnosis-sqlite)
(require 'gnosis-nodes)

(declare-function gnosis-lecture--check-page "gnosis-lecture" (file page))
(declare-function documents-goto-page "documents" (page &optional y center))

(defgroup gnosis-library nil
  "Study sources catalogued as Gnosis nodes."
  :group 'gnosis)

(defcustom gnosis-library-subdirectory "library"
  "Directory of library source nodes, relative to `gnosis-nodes-dir'."
  :type 'string)

(defconst gnosis-library-tag "library"
  "File tag that marks a Gnosis node as a library source.")

(defconst gnosis-library--properties
  '((:file . "LIBRARY_FILE") (:author . "AUTHOR") (:year . "YEAR")
    (:edition . "EDITION") (:identifier . "IDENTIFIER"))
  "Source keys kept in the node's root property drawer, and their names.")

(defconst gnosis-library--metadata-keys
  '(:title :author :year :edition :identifier :tags)
  "Keys a caller may give in a new source's metadata.")

(defvar gnosis-library--cache (make-hash-table :test #'equal)
  "Map of node file to (MODTIME SIZE . PROPERTIES), its parsed root drawer.")

;;;; Pure parts

(defun gnosis-library--dir ()
  "Return the absolute directory holding library source nodes."
  (file-name-as-directory
   (expand-file-name gnosis-library-subdirectory gnosis-nodes-dir)))

(defun gnosis-library--clean (key value)
  "Return VALUE of metadata KEY trimmed, or nil when empty.
Signal a `user-error' for a value Org cannot hold on one line."
  (let ((text (string-trim (cond ((null value) "")
                                 ((integerp value) (number-to-string value))
                                 ((stringp value) value)
                                 (t (user-error "Library %s must be a string: %S"
                                                key value))))))
    (when (string-match-p "\n" text)
      (user-error "Library %s must be one line: %S" key text))
    (unless (string-empty-p text) text)))

(defun gnosis-library--clean-tags (tags)
  "Return TAGS, a list of Org tag strings, deduplicated, without the library tag."
  (unless (listp tags) (user-error "Library tags must be a list of strings: %S" tags))
  (dolist (tag tags)
    (unless (and (stringp tag) (string-match-p "\\`[[:alnum:]_@#%]+\\'" tag))
      (user-error "Not an Org tag: %S" tag)))
  (remove gnosis-library-tag (delete-dups (copy-sequence tags))))

(defun gnosis-library--clean-metadata (metadata file)
  "Return METADATA validated, its title defaulting to FILE's base name."
  (let ((unknown (cl-loop for (key _) on metadata by #'cddr
                          unless (memq key gnosis-library--metadata-keys)
                          collect key)))
    (when unknown (user-error "Unknown library metadata: %S" unknown)))
  (append
   (list :title (or (gnosis-library--clean :title (plist-get metadata :title))
                    (file-name-base file))
         :tags (gnosis-library--clean-tags (plist-get metadata :tags)))
   (cl-loop for key in '(:author :year :edition :identifier)
            nconc (list key (gnosis-library--clean key (plist-get metadata key))))))

(defun gnosis-library--node-text (id file metadata)
  "Return the Org text of a new source node ID for document FILE with METADATA."
  (concat ":PROPERTIES:\n"
          (format ":ID:       %s\n" id)
          (format ":LIBRARY_FILE: %s\n" (abbreviate-file-name file))
          (cl-loop for (key . name) in (cdr gnosis-library--properties)
                   for value = (plist-get metadata key)
                   when value concat (format ":%s: %s\n" name value))
          ":END:\n"
          (format "#+title: %s\n" (plist-get metadata :title))
          (format "#+filetags: :%s:\n\n"
                  (mapconcat #'identity
                             (cons gnosis-library-tag (plist-get metadata :tags))
                             ":"))))

(defun gnosis-library--slug (title)
  "Return TITLE as a file name part: runs of other characters become `_'."
  (let ((slug (replace-regexp-in-string "[^[:alnum:]-]+" "_" title)))
    (if (string-match-p "[[:alnum:]]" slug) (string-trim slug "_" "_") "source")))

;;;; The root property drawer

(defconst gnosis-library--property-re
  "^[ \t]*:\\([^ \t\n:]+\\):\\(?:[ \t]+\\(.*?\\)\\)?[ \t]*$"
  "Regexp matching a node property line: its name and value.")

(defun gnosis-library--drawer-bounds ()
  "Return (BEGIN . END) of the buffer's root property drawer lines, or nil.
BEGIN is the line after :PROPERTIES:, END the start of the :END: line.
As in Org, only blank and comment lines may come before the drawer."
  (save-excursion
    (goto-char (point-min))
    (let ((case-fold-search t))
      (while (and (not (eobp)) (looking-at-p "[ \t]*\\(?:#\\(?:[ \t].*\\)?\\)?$"))
        (forward-line))
      (when (looking-at-p "[ \t]*:PROPERTIES:[ \t]*$")
        (forward-line)
        (let ((begin (point)))
          (when (re-search-forward "^[ \t]*:END:[ \t]*$" nil t)
            (cons begin (match-beginning 0))))))))

(defun gnosis-library--read-drawer ()
  "Return the buffer's root drawer properties as an alist of (NAME . VALUE).
Names are upper case; empty values are left out."
  (when-let* ((bounds (gnosis-library--drawer-bounds)))
    (save-excursion
      (goto-char (car bounds))
      (let (properties)
        (while (re-search-forward gnosis-library--property-re (cdr bounds) t)
          (when-let* ((value (match-string-no-properties 2))
                      ((not (string-blank-p value))))
            (push (cons (upcase (match-string-no-properties 1)) value) properties)))
        (nreverse properties)))))

(defun gnosis-library--set-property (name value)
  "Set property NAME to VALUE in the buffer's root drawer, keeping the rest."
  (let ((bounds (or (gnosis-library--drawer-bounds)
                    (user-error "Library node has no root property drawer")))
        (line (format ":%s: %s" name value))
        (case-fold-search t))
    (goto-char (car bounds))
    (if (re-search-forward (format "^[ \t]*:%s:.*$" (regexp-quote name)) (cdr bounds) t)
        (replace-match line t t)
      (goto-char (cdr bounds))
      (insert line "\n"))))

(defun gnosis-library--file-properties (node-file)
  "Return NODE-FILE's root drawer properties, reading it only when it changed.
Return nil when NODE-FILE is unreadable."
  (when-let* ((file (file-truename node-file))
              ((file-regular-p file))
              ((file-readable-p file))
              (attributes (file-attributes file)))
    (let ((stamp (list file (file-attribute-modification-time attributes)
                       (file-attribute-size attributes)))
          (cached (gethash node-file gnosis-library--cache)))
      (if (equal stamp (car cached))
          (cdr cached)
        (let ((properties (with-temp-buffer
                            (insert-file-contents node-file)
                            (gnosis-library--read-drawer))))
          (puthash node-file (cons stamp properties) gnosis-library--cache)
          properties)))))

;;;; Sources

(defun gnosis-library--tags (value)
  "Return the tag list of a node index tags VALUE.
The index keeps a node's tags as their printed list."
  (let ((tags (if (stringp value) (car (read-from-string value)) value)))
    (and (listp tags) (seq-filter #'stringp tags))))

(defun gnosis-library--source-plist (row properties)
  "Return the source plist for node index ROW and its drawer PROPERTIES.
ROW is (ID NODE-FILE TITLE TAGS)."
  (pcase-let ((`(,id ,node-file ,title ,tags) row))
    (append
     (list :id id
           :file (expand-file-name (cdr (assoc "LIBRARY_FILE" properties))
                                   (file-name-directory node-file))
           :title title)
     (cl-loop for (key . name) in (cdr gnosis-library--properties)
              for value = (cdr (assoc name properties))
              nconc (list key (if (and (eq key :year) value
                                       (string-match-p "\\`[0-9]+\\'" value))
                                  (string-to-number value)
                                value)))
     (list :tags (remove gnosis-library-tag (gnosis-library--tags tags))
           :node-file node-file))))

(defun gnosis-library--rows (&optional id)
  "Return index rows (ID NODE-FILE TITLE TAGS) of library sources.
With ID, only that source's.  A source is a root node with the library tag."
  (let ((rows (gnosis-sqlite-select
               (gnosis--ensure-db)
               (concat "SELECT n.id, n.file, n.title, n.tags, n.level FROM nodes n"
                       " JOIN node_tag t ON t.node_id = n.id WHERE t.tag = ?"
                       (if id " AND n.id = ?" ""))
               (if id (list gnosis-library-tag id) (list gnosis-library-tag)))))
    (cl-loop for (id file title tags level) in rows
             when (member level '(0 "0"))
             collect (list id (expand-file-name file gnosis-nodes-dir) title tags))))

(defun gnosis-library--sources-of (rows)
  "Return the source plists of index ROWS whose nodes name a document.
A library-tagged node without a LIBRARY_FILE property is an ordinary note."
  (cl-loop for row in rows
           for properties = (gnosis-library--file-properties (nth 1 row))
           when (assoc "LIBRARY_FILE" properties)
           collect (gnosis-library--source-plist row properties)))

(defun gnosis-library-sources ()
  "Return every library source as a plist, sorted by title.
Each has :id :file :title :author :year :edition :identifier :tags
:node-file; see the library's commentary."
  (sort (gnosis-library--sources-of (gnosis-library--rows))
        (lambda (a b) (string< (plist-get a :title) (plist-get b :title)))))

(defun gnosis-library-source (id)
  "Return the library source with node ID as a plist, or nil if there is none."
  (when (and (stringp id) (not (string-empty-p id)))
    (car (gnosis-library--sources-of (gnosis-library--rows id)))))

(defun gnosis-library--require-source (id)
  "Return the library source ID, or signal a `user-error'."
  (or (gnosis-library-source id) (user-error "No library source %s" id)))

;;;; Checks

(defun gnosis-library--check-document (file)
  "Signal a `user-error' unless FILE is a readable regular file."
  (unless (and (file-regular-p file) (file-readable-p file))
    (user-error "No document at %s" file)))

(defun gnosis-library--check-unique (file identifier &optional except)
  "Signal a `user-error' if a source other than EXCEPT holds FILE or IDENTIFIER.
FILE matches the same physical file under any name."
  (dolist (source (gnosis-library-sources))
    (unless (equal (plist-get source :id) except)
      (let ((other (plist-get source :file)))
        (when (and other (or (equal other file) (file-equal-p other file)))
          (user-error "%s is already in the library as %s"
                      file (plist-get source :title))))
      (when (and identifier (equal identifier (plist-get source :identifier)))
        (user-error "Identifier %s is already in the library as %s"
                    identifier (plist-get source :title))))))

;;;; Changes

(defun gnosis-library--new-node-file (title id)
  "Return a new node file name for TITLE, using ID when the name is taken."
  (let* ((base (concat (if gnosis-nodes-timestring
                           (concat (format-time-string gnosis-nodes-timestring) "--")
                         "")
                       (gnosis-library--slug title)))
         (file (expand-file-name (concat base ".org") (gnosis-library--dir))))
    (if (file-exists-p file)
        (expand-file-name (format "%s-%s.org" base (substring id 0 8))
                          (gnosis-library--dir))
      file)))

(defun gnosis-library--edit-node (node-file edit)
  "Call EDIT in a buffer of NODE-FILE's text, save it and reindex the node.
Refuse while a buffer visiting NODE-FILE has unsaved changes; revert an
unmodified one, so it shows the saved text."
  (let ((buffer (find-buffer-visiting node-file)))
    (when (and buffer (buffer-modified-p buffer))
      (user-error "Save or revert %s first" (buffer-name buffer)))
    (with-temp-buffer
      (insert-file-contents node-file)
      (let ((coding-system-for-write last-coding-system-used))
        (funcall edit)
        (write-region nil nil node-file nil 'silent)))
    (when buffer
      (with-current-buffer buffer (revert-buffer t t t)))
    (remhash node-file gnosis-library--cache)
    (gnosis-nodes-update-file node-file)))

;;;###autoload
(defun gnosis-library-add (file &optional metadata)
  "Catalog document FILE as a new library source node and return its plist.
METADATA is a plist of :title (by default FILE's base name) :author :year
:edition :identifier and :tags.  Refuse a missing FILE, or one, or an
identifier, already in the library.  FILE itself is never copied."
  (interactive (gnosis-library--read-add))
  (let* ((file (expand-file-name file))
         (metadata (gnosis-library--clean-metadata metadata file))
         (id (org-id-uuid)))
    (gnosis-library--check-document file)
    (gnosis-library--check-unique file (plist-get metadata :identifier))
    (gnosis-nodes-ensure-directories)
    (make-directory (gnosis-library--dir) t)
    (let ((node-file (gnosis-library--new-node-file (plist-get metadata :title) id)))
      (write-region (gnosis-library--node-text id file metadata) nil node-file
                    nil 'silent nil 'excl)
      (gnosis-nodes-update-file node-file)
      (prog1 (gnosis-library--require-source id)
        (when (called-interactively-p 'interactive)
          (message "Added %s to the library" (plist-get metadata :title)))))))

;;;###autoload
(defun gnosis-library-relocate (id file)
  "Point library source ID at document FILE, its new place, and return its plist.
Refuse a missing FILE or one another source holds.  Notes and other
metadata in the node stay as they are."
  (interactive
   (let ((source (gnosis-library--read-source "Relocate source: ")))
     (list (plist-get source :id)
           (read-file-name (format "New place of %s: " (plist-get source :title))
                           (when-let* ((old (plist-get source :file)))
                             (file-name-directory old))
                           nil t))))
  (let ((file (expand-file-name file))
        (source (gnosis-library--require-source id)))
    (gnosis-library--check-document file)
    (gnosis-library--check-unique file nil id)
    (gnosis-library--edit-node
     (plist-get source :node-file)
     (lambda ()
       (gnosis-library--set-property "LIBRARY_FILE" (abbreviate-file-name file))))
    (prog1 (gnosis-library--require-source id)
      (when (called-interactively-p 'interactive)
        (message "%s is now at %s" (plist-get source :title) file)))))

;;;###autoload
(defun gnosis-library-open (id &optional page)
  "Show library source ID's document at PAGE, if given; return its buffer.
PAGE is physical: it counts the file's pages from 1, whatever the
document labels them."
  (interactive
   (list (plist-get (gnosis-library--read-source "Open source: ") :id)
         (when current-prefix-arg (read-number "Page: "))))
  (let* ((source (gnosis-library--require-source id))
         (file (plist-get source :file)))
    (unless (and file (file-regular-p file) (file-readable-p file))
      (user-error "Document of %s is missing at %s; use `gnosis-library-relocate'"
                  (plist-get source :title) file))
    (when page
      (require 'gnosis-lecture)
      (gnosis-lecture--check-page file page))
    (require 'documents)
    (pop-to-buffer-same-window (find-file-noselect file))
    (when page
      (unless (and (derived-mode-p 'documents-mode) buffer-file-name
                   (file-equal-p buffer-file-name file))
        (user-error "Cannot show page %d of %s in this buffer" page file))
      (documents-goto-page page))
    (current-buffer)))

;;;; Reading arguments

(defun gnosis-library--read-source (prompt)
  "Read a library source with PROMPT and return its plist."
  (let* ((sources (or (gnosis-library-sources) (user-error "The library is empty")))
         (candidates (gnosis-nodes--completion-candidates
                      (mapcar (lambda (source)
                                (list (plist-get source :id) (plist-get source :title)
                                      (plist-get source :node-file)))
                              sources)))
         (choice (funcall gnosis-nodes-completing-read-func
                          prompt (mapcar #'car candidates) nil t))
         (id (cdr (assoc choice candidates))))
    (or (seq-find (lambda (source) (equal id (plist-get source :id))) sources)
        (user-error "No library source selected"))))

(defun gnosis-library--read-add ()
  "Read the arguments of `gnosis-library-add': a document and its metadata."
  (let* ((file (read-file-name "Add document: " nil nil t))
         (title (read-string "Title: " (file-name-base file)))
         (author (read-string "Author: "))
         (year (read-string "Year: "))
         (tags (completing-read-multiple "Tags (courses, exams): "
                                         (gnosis-nodes--all-tags))))
    (list file (list :title title :author author :year year :tags tags))))

(provide 'gnosis-library)
;;; gnosis-library.el ends here
