;;; gnosis-library-cite.el --- Durable page citations of library sources -*- lexical-binding: t; -*-

;; Copyright (C) 2026 Free Software Foundation, Inc.
;; Author: Thanos Apollo <public@thanosapollo.org>
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Cite a physical page of a `gnosis-library' source from a node or a
;; thema as the Org link [[gnosis-cite:ID::PAGE][DESCRIPTION]].  ID is the
;; source's Org node UUID, never its document path, so a citation survives
;; `gnosis-library-relocate'.  The node and thema link indexes record ID as
;; an ordinary link target (`gnosis-extract-id-links',
;; `gnosis-org-collect-id-links'), which is what `gnosis-library-backlinks'
;; reads.

;;; Code:

(require 'cl-lib)
(require 'documents)
(require 'gnosis-db)
(require 'gnosis-library)
(require 'ol)

(declare-function org-export-derived-backend-p "ox" (backend &rest backends))
(declare-function org-html-encode-plain-text "ox-html" (text))

(define-error 'gnosis-library-cite-error "Cited source unavailable" 'user-error)

(defconst gnosis-library-cite--path-regexp
  "\\`\\([^:\n]+\\)\\(?:::\\([0-9]+\\)\\)?\\'"
  "Regexp matching a citation link path: source ID, then an optional page.")

(defun gnosis-library-cite--path (id page)
  "Return the citation link path for source ID and optional physical PAGE."
  (if page (format "%s::%d" id page) id))

(defun gnosis-library-cite-target (path)
  "Decode citation link PATH as (ID PAGE), PAGE nil when absent."
  (unless (string-match gnosis-library-cite--path-regexp path)
    (user-error "Malformed source citation: %s" path))
  (let ((page (and (match-beginning 2) (string-to-number (match-string 2 path)))))
    (when (and page (<= page 0))
      (user-error "Physical page must be a positive integer"))
    (list (match-string 1 path) page)))

(defun gnosis-library-cite--check-page (page)
  "Signal unless PAGE is nil or a positive integer."
  (unless (or (null page) (and (integerp page) (> page 0)))
    (user-error "Physical page must be a positive integer")))

(defun gnosis-library-cite--edition (edition)
  "Return EDITION as citation text: a bare number gains \"ed.\"."
  (let ((text (format "%s" edition)))
    (if (string-match-p "\\`[0-9]+\\'" text) (concat text " ed.") text)))

(defun gnosis-library-cite-description (source &optional page)
  "Return the citation text for library SOURCE plist and optional PAGE.
Join author and year, title and edition, then the physical page, leaving
out absent fields; the title falls back to the document's file name."
  (let* ((author (plist-get source :author))
         (year (plist-get source :year))
         (edition (plist-get source :edition))
         (who (string-join (delq nil (list author (and year (format "(%s)" year)))) " "))
         (title (or (plist-get source :title)
                    (and (plist-get source :file)
                         (file-name-nondirectory (plist-get source :file)))
                    (plist-get source :id))))
    (string-join (delq nil (list (and (not (string-empty-p who)) who)
                                 title
                                 (and edition (gnosis-library-cite--edition edition))
                                 (and page (format "physical page %d" page))))
                 ", ")))

(defun gnosis-library-cite--source (id)
  "Return the catalogued source plist for ID, signalling when it is unknown."
  (or (gnosis-library-source id)
      (signal 'gnosis-library-cite-error (list (format "No library source %s" id)))))

(defun gnosis-library-cite--check-id (id)
  "Signal unless ID is a string a citation link path can hold."
  (unless (and (stringp id) (string-match-p "\\`[^:\n]+\\'" id))
    (user-error "Not a library source ID: %S" id)))

(defun gnosis-library-citation (id page)
  "Return an Org link citing physical PAGE of library source ID.
PAGE may be nil to cite the whole source.  The link names the source by
ID, so relocating its document keeps the citation valid."
  (gnosis-library-cite--check-id id)
  (gnosis-library-cite--check-page page)
  (org-link-make-string
   (concat "gnosis-cite:" (gnosis-library-cite--path id page))
   (gnosis-library-cite-description (gnosis-library-cite--source id) page)))

;;;###autoload
(defun gnosis-library-cite-open (path &optional _argument validate)
  "Open the source cited by link PATH at its physical page.
An unknown source or a failed open signals `gnosis-library-cite-error'.
Call optional VALIDATE before and after navigation."
  (pcase-let ((`(,id ,page) (gnosis-library-cite-target path)))
    (gnosis-library-cite--source id)
    (when validate (funcall validate))
    (condition-case err
        (gnosis-library-open id page)
      (error (signal 'gnosis-library-cite-error (list (error-message-string err)))))
    (when validate (funcall validate))))

;;;###autoload
(defun gnosis-library-cite--export (path description backend _info)
  "Export citation PATH for BACKEND as its DESCRIPTION, or the catalogue's.
DESCRIPTION arrives already exported; the catalogue's text is encoded here."
  (let ((html (org-export-derived-backend-p backend 'html))
        (text (or description
                  (pcase-let ((`(,id ,page) (gnosis-library-cite-target path)))
                    (if-let* ((source (gnosis-library-source id)))
                        (gnosis-library-cite-description source page)
                      path)))))
    (cond ((not html) text)
          (description (format "<cite>%s</cite>" text))
          (t (format "<cite>%s</cite>" (org-html-encode-plain-text text))))))

;;; Choosing a source

(defun gnosis-library-cite-source-for-file (file)
  "Return the ID of the library source whose document is FILE, or nil."
  (let ((file (expand-file-name file)))
    (cl-loop for source in (gnosis-library-sources)
             for document = (plist-get source :file)
             when (and document
                       (or (string= document file)
                           (and (file-exists-p document) (file-exists-p file)
                                (file-equal-p document file))))
             return (plist-get source :id))))

(defun gnosis-library-cite--visible-place ()
  "Return (ID . PAGE) for the first window showing a catalogued document."
  (cl-loop for window in (window-list nil 'no-minibuffer)
           for buffer = (window-buffer window)
           for id = (with-current-buffer buffer
                      (and (derived-mode-p 'documents-mode) buffer-file-name
                           (not (file-remote-p buffer-file-name))
                           (gnosis-library-cite-source-for-file buffer-file-name)))
           when id
           return (cons id (with-current-buffer buffer (documents-current-page)))))

(defun gnosis-library-cite--candidates ()
  "Return completion candidates (LABEL . ID) for every library source.
A label two sources share is told apart by the source's ID."
  (let* ((sources (gnosis-library-sources))
         (labels (mapcar #'gnosis-library-cite-description sources)))
    (cl-loop for source in sources
             for label in labels
             collect (cons (if (> (cl-count label labels :test #'string=) 1)
                               (format "%s [%s]" label (plist-get source :id))
                             label)
                           (plist-get source :id)))))

(defun gnosis-library-cite-read ()
  "Read a library source and a physical page; return (ID PAGE).
Default to the catalogued document shown in a window, at its current page."
  (let* ((candidates (or (gnosis-library-cite--candidates)
                         (user-error "The library has no sources")))
         (visible (gnosis-library-cite--visible-place))
         (default (car (rassoc (car visible) candidates)))
         (label (completing-read (if default (format "Source (default %s): " default)
                                   "Source: ")
                                 candidates nil t nil nil default))
         (id (or (cdr (assoc label candidates))
                 (user-error "No library source selected")))
         (page (read-number "Physical page (1-based): "
                            (if (equal id (car visible)) (cdr visible) 1))))
    (gnosis-library-cite--check-page page)
    (list id page)))

;;;###autoload
(defun gnosis-library-cite--complete (&optional _argument)
  "Return a citation link for `org-insert-link' completion."
  (concat "gnosis-cite:" (apply #'gnosis-library-cite--path (gnosis-library-cite-read))))

;;;###autoload
(defun gnosis-library-cite-insert (id page)
  "Insert at point a citation of physical PAGE of library source ID.
Interactively, read the source and page, defaulting to a catalogued
document shown in a window and its current page."
  (interactive (gnosis-library-cite-read) org-mode)
  (insert (gnosis-library-citation id page)))


;; The autoloads run this form too, so a citation in a note opened before
;; anything loads this library still follows; its functions autoload it.
;;;###autoload
(with-eval-after-load 'ol
  (org-link-set-parameters "gnosis-cite"
                           :follow #'gnosis-library-cite-open
                           :export #'gnosis-library-cite--export
                           :complete #'gnosis-library-cite--complete))

;;; Review sources and backlinks

(defun gnosis-library-cite-candidate (path)
  "Return a source-view candidate (LABEL cite . PATH) for citation PATH, or nil.
An uncatalogued source keeps its ID as the label, so viewing reports it."
  (when-let* ((target (ignore-errors (gnosis-library-cite-target path))))
    (pcase-let ((`(,id ,page) target))
      (cons (format "Source: %s"
                    (if-let* ((source (gnosis-library-source id)))
                        (gnosis-library-cite-description source page)
                      id))
            (cons 'cite (gnosis-library-cite--path id page))))))

(defun gnosis-library-cite-cites-p (text id)
  "Return non-nil when TEXT holds a citation link of library source ID."
  (string-match-p (concat "\\[\\[gnosis-cite:" (regexp-quote id) "\\(?:::[0-9]+\\)?\\]")
                  text))

(defun gnosis-library-backlinks (id)
  "Return the nodes and themata that link or cite library source ID.
The plist's :nodes holds node IDs from the node link index and its
:themata thema IDs from the thema link index."
  (list :nodes (delete-dups (gnosis-select 'source 'node-links `(= dest ,id) t))
        :themata (delete-dups (gnosis-select 'source 'thema-links `(= dest ,id) t))))

(provide 'gnosis-library-cite)
;;; gnosis-library-cite.el ends here
