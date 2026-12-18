;;; org-romacs.el --- Org's file links opened inside Romacs  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Org's file links open documents and web pages in Romacs's own viewers
;; rather than in another program: a PDF or EPUB in the document viewer
;; (lisp/romacs/documents/documents.el), at the page a `::42' or `::p42' search
;; names, and an HTML file in the browser
;; (lisp/romacs/browser/romacs-browser-mode.el).  `org-romacs-file-apps' routes
;; them; it is `org-file-apps' while `romacs-defaults-mode' is on
;; (lisp/romacs/session/romacs-defaults.el).  Loading this file loads neither Org
;; nor a viewer.

;;; Code:

(declare-function browse-url-file-url "browse-url" (file))
(declare-function documents-goto-page "documents" (page &optional y center))
(declare-function org-link-frame-setup-function "ol" (link-type))
(declare-function romacs-browser-browse-url "romacs-browser-mode" (url &rest args))

(defconst org-romacs-file-apps
  '((auto-mode . emacs)
    (directory . emacs)
    ("\\.mm\\'" . default)
    ("\\.pdf\\'" . org-romacs-open-document)
    ("\\.epub\\'" . org-romacs-open-document)
    ("\\.x?html?\\'" . org-romacs-open-html))
  "`org-file-apps' in Romacs: GNU's, with documents and web pages opened inside.
The file name regexps have no groups, so a link's `::' search does not
keep them from matching.")

(defun org-romacs-parse-page (link)
  "Return the page LINK's `::N' or `::pN' search names, or nil if none.
LINK is an Org file link's path, with its search if any:
\"book.pdf::42\" and \"book.pdf::p42\" name page 42."
  (save-match-data
    (and link (string-match "::p?\\([0-9]+\\)\\'" link)
         (string-to-number (match-string 1 link)))))

(defun org-romacs--visit (file)
  "Visit FILE as Org visits a file link's (`org-link-frame-setup')."
  (funcall (if (fboundp 'org-link-frame-setup-function)
               (org-link-frame-setup-function 'file)
             #'find-file)
           file))

(defun org-romacs-open-document (file link)
  "Open document FILE in the viewer, at the page LINK names, if it names one.
An `org-file-apps' command: LINK is FILE with the link's `::' search."
  (org-romacs--visit file)
  (let ((page (org-romacs-parse-page link)))
    (when (and page (derived-mode-p 'documents-mode))
      ;; A document still opening goes to PAGE once it is open.
      (documents-goto-page page))))

(defun org-romacs-open-html (file _link)
  "Open HTML FILE in Romacs's browser, or visit it where there is none.
An `org-file-apps' command.  Without the browser's runtime, the browser
hands the page to `browse-url-secondary-browser-function'."
  (if (fboundp 'romacs-browser-browse-url)
      (progn (require 'browse-url)
             (romacs-browser-browse-url (browse-url-file-url (expand-file-name file))))
    (org-romacs--visit file)))

(provide 'org-romacs)
;;; org-romacs.el ends here
