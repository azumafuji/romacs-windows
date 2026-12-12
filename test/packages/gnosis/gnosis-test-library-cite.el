;;; gnosis-test-library-cite.el --- Durable library page citations  -*- lexical-binding: t; -*-

;; Copyright (C) 2026 Free Software Foundation, Inc.

;;; Commentary:
;; Page citations of catalogued library sources: the link and its text,
;; relocation, the node and thema link indexes, backlinks, lecture
;; attachments, the review's source view and Org export.

;;; Code:

(require 'ert)
(require 'gnosis-test-helpers)
(require 'gnosis-nodes)
(require 'gnosis-journal)
(require 'gnosis-links)
(require 'gnosis-export-import)
(require 'gnosis-lecture)
(require 'gnosis-inbox)
(require 'gnosis-review)
(require 'gnosis-library)
(require 'gnosis-library-cite)
(require 'ox-ascii)
(require 'ox-html)

(defmacro gnosis-test-cite--with-vault (&rest body)
  "Run BODY in a fresh vault with a directory of documents."
  (declare (indent 0) (debug t))
  `(gnosis-test-with-db
     (let* ((gnosis-nodes-dir (expand-file-name "nodes/" gnosis-dir))
            (gnosis-journal-dir (expand-file-name "journal/" gnosis-nodes-dir))
            (gnosis-journal-file nil)
            (org-id-track-globally nil)
            (make-backup-files nil)
            (create-lockfiles nil))
       (make-directory (gnosis-test-cite--docs) t)
       (make-directory gnosis-journal-dir t)
       (unwind-protect
           (save-window-excursion ,@body)
         (dolist (buffer (buffer-list))
           (with-current-buffer buffer
             (when (and buffer-file-name
                        (file-in-directory-p buffer-file-name gnosis-dir))
               (set-buffer-modified-p nil)
               (let ((kill-buffer-query-functions nil))
                 (kill-buffer buffer)))))))))

(defun gnosis-test-cite--docs ()
  "Return the vault's directory of documents."
  (expand-file-name "docs/" gnosis-dir))

(defun gnosis-test-cite--doc (name)
  "Create document NAME among the vault's documents and return its path."
  (let ((file (expand-file-name name (gnosis-test-cite--docs))))
    (with-temp-file file (insert "document " name "\n"))
    file))

(defun gnosis-test-cite--source (&optional name metadata)
  "Catalog new document NAME (default atlas.pdf) with METADATA; return its ID."
  (plist-get (gnosis-library-add
              (gnosis-test-cite--doc (or name "atlas.pdf"))
              (or metadata '(:title "Atlas" :author "Netter" :year 2019 :edition "7")))
             :id))

(defmacro gnosis-test-cite--recording-open (opened &rest body)
  "Run BODY recording each `gnosis-library-open' call's (ID PAGE) in OPENED."
  (declare (indent 1) (debug t))
  `(cl-letf (((symbol-function 'gnosis-library-open)
              (lambda (id &optional page) (push (list id page) ,opened))))
     ,@body))

;;; The link

(ert-deftest gnosis-test-cite-citation-names-source-and-page ()
  "A citation links the source ID and page and reads as its catalogue entry."
  (gnosis-test-cite--with-vault
    (let ((id (gnosis-test-cite--source)))
      (should (equal (gnosis-library-citation id 12)
                     (format "[[gnosis-cite:%s::12][Netter (2019), Atlas, 7 ed., physical page 12]]"
                             id)))
      (should (equal (gnosis-library-citation id nil)
                     (format "[[gnosis-cite:%s][Netter (2019), Atlas, 7 ed.]]" id)))
      (should-error (gnosis-library-citation id 0) :type 'user-error)
      (should-error (gnosis-library-citation id "12") :type 'user-error)
      (should-error (gnosis-library-citation "no-such-source" 1)
                    :type 'gnosis-library-cite-error))))

(ert-deftest gnosis-test-cite-description-leaves-out-absent-fields ()
  "Missing author, year or edition drop out; the file name stands in for a title."
  (should (equal (gnosis-library-cite-description '(:id "x" :title "Gray" :edition "41st") 3)
                 "Gray, 41st, physical page 3"))
  (should (equal (gnosis-library-cite-description '(:id "x" :file "/d/b.pdf" :year "1858"))
                 "(1858), b.pdf"))
  (should (equal (gnosis-library-cite-description '(:id "x")) "x")))

(ert-deftest gnosis-test-cite-target-decodes-path ()
  "A link path decodes to its source ID and page, refusing a malformed one."
  (should (equal (gnosis-library-cite-target "abc-1::7") '("abc-1" 7)))
  (should (equal (gnosis-library-cite-target "abc-1") '("abc-1" nil)))
  (should-error (gnosis-library-cite-target "abc::0") :type 'user-error)
  (should-error (gnosis-library-cite-target "abc::x") :type 'user-error)
  (should-error (gnosis-library-cite-target "") :type 'user-error))

(ert-deftest gnosis-test-cite-survives-relocation ()
  "Relocating the document leaves the citation unchanged and opening follows it."
  (gnosis-test-cite--with-vault
    (let* ((id (gnosis-test-cite--source))
           (before (gnosis-library-citation id 5))
           (moved (gnosis-test-cite--doc "moved.pdf"))
           opened)
      (gnosis-library-relocate id moved)
      (should (equal (gnosis-library-citation id 5) before))
      (should (equal (gnosis-library-cite-source-for-file moved) id))
      (gnosis-test-cite--recording-open opened
        (with-temp-buffer
          (org-mode)
          (insert before)
          (goto-char (point-min))
          (org-open-at-point)))
      (should (equal opened (list (list id 5)))))))

(ert-deftest gnosis-test-cite-open-reports-unknown-source ()
  "Following a citation of an unknown source signals before navigating."
  (gnosis-test-cite--with-vault
    (let (opened)
      (gnosis-test-cite--recording-open opened
        (should-error (gnosis-library-cite-open "gone::3") :type 'gnosis-library-cite-error))
      (should-not opened))))

(ert-deftest gnosis-test-cite-open-validates-around-navigation ()
  "VALIDATE runs before and after opening the cited page."
  (gnosis-test-cite--with-vault
    (let ((id (gnosis-test-cite--source)) (calls 0) opened)
      (gnosis-test-cite--recording-open opened
        (gnosis-library-cite-open (format "%s::2" id) nil (lambda () (cl-incf calls))))
      (should (= calls 2))
      (should (equal opened (list (list id 2)))))))

(ert-deftest gnosis-test-cite-insert-command ()
  "The insert command reads a source and page and inserts its citation."
  (gnosis-test-cite--with-vault
    (let ((id (gnosis-test-cite--source)))
      (gnosis-test-cite--source "atlas2.pdf" '(:title "Atlas" :author "Netter" :year 2019 :edition "7"))
      (with-temp-buffer
        (org-mode)
        (cl-letf (((symbol-function 'completing-read)
                   (lambda (_prompt candidates &rest _)
                     ;; Two sources with the same text are told apart by ID.
                     (should (= 2 (length candidates)))
                     (car (rassoc id candidates))))
                  ((symbol-function 'read-number) (lambda (&rest _) 9)))
          (call-interactively #'gnosis-library-cite-insert))
        (should (equal (buffer-string) (gnosis-library-citation id 9)))))))

;;; Refusals

(ert-deftest gnosis-test-cite-read-refuses-empty-selection ()
  "Empty input at the source prompt refuses before asking for a page."
  (gnosis-test-cite--with-vault
    (gnosis-test-cite--source)
    (with-temp-buffer
      (org-mode)
      (cl-letf (((symbol-function 'completing-read) (lambda (&rest _) ""))
                ((symbol-function 'read-number)
                 (lambda (&rest _) (error "Page asked after an empty selection"))))
        (should-error (call-interactively #'gnosis-library-cite-insert) :type 'user-error))
      (should (equal (buffer-string) "")))))

(ert-deftest gnosis-test-cite-citation-refuses-bad-id ()
  "A citation needs a source ID a link path can hold."
  (gnosis-test-cite--with-vault
    (gnosis-test-cite--source)
    (should-error (gnosis-library-citation nil 1) :type 'user-error)
    (should-error (gnosis-library-citation "a:b" 1) :type 'user-error)
    (should-error (gnosis-library-citation "" 1) :type 'user-error)))

(ert-deftest gnosis-test-cite-org-skips-malformed-citation ()
  "A citation path with a single colon is not indexed as a source link."
  (dolist (link '((:type "fuzzy" :path "gnosis-cite:foo:bar")
                  (:type "gnosis-cite" :path "foo:bar")))
    (should-not (gnosis-org--link-target-id (org-element-create 'link link))))
  (should (equal (gnosis-org--link-target-id
                  (org-element-create 'link '(:type "gnosis-cite" :path "foo")))
                 "foo")))

;;; Inbox approval

(defun gnosis-test-cite--inbox-entry (source page parathema)
  "Return a lecture inbox entry for SOURCE at PAGE whose draft has PARATHEMA."
  (list :kind "lecture" :source source :page page
        :thema (list "NEW" "basic" "Question" '("") '("Answer") parathema '("t"))))

(ert-deftest gnosis-test-cite-inbox-cites-catalogued-source-once ()
  "Approval cites a catalogued source by ID, unless the draft already cites it."
  (gnosis-test-cite--with-vault
    (let* ((id (gnosis-test-cite--source))
           (file (plist-get (gnosis-library-source id) :file))
           (citation (gnosis-library-citation id 4))
           (other (gnosis-test-cite--doc "notes.pdf")))
      (should (equal (nth 5 (gnosis-inbox--effective-thema
                             (gnosis-test-cite--inbox-entry file 4 "Why.")))
                     (concat "Why.\n\n- Source: " citation)))
      ;; A draft citing the source, at any page, gains no second link.
      (dolist (cited (list citation (gnosis-library-citation id 9)
                           (format "[[gnosis-cite:%s]]" id)))
        (should (equal (nth 5 (gnosis-inbox--effective-thema
                               (gnosis-test-cite--inbox-entry file 4 cited)))
                       cited)))
      ;; An uncatalogued source keeps its path citation.
      (should (equal (nth 5 (gnosis-inbox--effective-thema
                             (gnosis-test-cite--inbox-entry other 2 "")))
                     (concat "- Source: " (gnosis-lecture--citation other 2)))))))

;;; Registration before the library loads

(ert-deftest gnosis-test-cite-autoloads-register-link-lazily ()
  "The autoloads register the link type once `ol' loads, its functions autoloaded.
A note opened in a fresh session thus follows a citation before anything
loads this library, which loads only when the link is followed."
  (require 'loaddefs-gen)
  (let* ((file (locate-library "gnosis-library-cite.el"))
         (forms (mapcar (lambda (entry) (nth 2 entry))
                        (loaddefs-generate--parse-file
                         file (expand-file-name "x-autoloads.el" (file-name-directory file)))))
         (registration (seq-find (lambda (form) (eq (car-safe form) 'with-eval-after-load))
                                 forms))
         (autoloaded (cl-loop for form in forms
                              when (eq (car-safe form) 'autoload)
                              collect (cadr (cadr form)))))
    (should (equal (cadr registration) ''ol))
    (let ((org-link-parameters (copy-sequence org-link-parameters)))
      (setq org-link-parameters (assoc-delete-all "gnosis-cite" org-link-parameters))
      (eval registration t)
      (dolist (key '(:follow :export :complete))
        (should (memq (org-link-get-parameter "gnosis-cite" key) autoloaded))))))

;;; Link indexes and backlinks

(ert-deftest gnosis-test-cite-extract-id-links-yields-source ()
  "Thema link extraction counts a citation as a link to its source ID."
  (should (equal (gnosis-extract-id-links
                  "[[id:a][A]] [[gnosis-cite:src-1::12][p]] [[gnosis-cite:src-2]] [[id:b]]")
                 '("a" "src-1" "src-2" "b")))
  (should (equal (gnosis-extract-id-links "[[gnosis-lecture:3:%2Fx.pdf][x]]") nil)))

(ert-deftest gnosis-test-cite-org-collect-counts-citations ()
  "Node link collection counts registered and fuzzy citations as source links."
  (with-temp-buffer
    (insert ":PROPERTIES:\n:ID: node-1\n:END:\n#+title: N\n\n"
            "See [[gnosis-cite:src-1::4][Atlas]] and [[id:other][O]].\n")
    (org-mode)
    (should (equal (gnosis-org-collect-id-links)
                   '(("src-1" . "node-1") ("other" . "node-1")))))
  (should (equal (gnosis-org--link-target-id
                  (org-element-create 'link '(:type "fuzzy" :path "gnosis-cite:src-2::8")))
                 "src-2")))

(ert-deftest gnosis-test-cite-backlinks-from-nodes-and-themata ()
  "Backlinks list the nodes and themata citing a source, from the link indexes."
  (gnosis-test-cite--with-vault
    (let* ((id (gnosis-test-cite--source))
           (citation (gnosis-library-citation id 4))
           (node-file (expand-file-name "heart.org" gnosis-nodes-dir))
           (thema (gnosis-add-thema-fields
                   "basic" (concat "Where is the SA node? " citation) '("") '("RA")
                   "" '("cardio") 0 (gnosis-extract-id-links citation))))
      (with-temp-file node-file
        (insert ":PROPERTIES:\n:ID: heart-node\n:END:\n#+title: Heart\n\n" citation "\n"))
      (gnosis-nodes-update-file node-file)
      (should (equal (gnosis-library-backlinks id)
                     (list :nodes '("heart-node") :themata (list thema))))
      (should (equal (gnosis-library-backlinks "unknown") '(:nodes nil :themata nil)))
      ;; The link audit sees the citation as an indexed, live link.
      (should-not (gnosis--stale-links))
      (should-not (gnosis--missing-links))
      (should-not (gnosis--orphaned-link-dests)))))

;;; Lecture, review and export

(defun gnosis-test-cite--png ()
  "Write a tiny PNG among the vault's documents and return its path."
  (let ((file (expand-file-name "slide.png" (gnosis-test-cite--docs)))
        (coding-system-for-write 'no-conversion))
    (with-temp-file file
      (set-buffer-multibyte nil)
      (insert (base64-decode-string
               "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAGCAIAAABxZ0isAAAAEUlEQVR4nGP4UKGBFTEMpAQAIGBLAbAg65EAAAAASUVORK5CYII=")))
    file))

(defun gnosis-test-cite--attach (file)
  "Attach image FILE to a fresh draft and return the draft's text."
  (with-temp-buffer
    (gnosis-edit-mode)
    (setq gnosis--draft-db gnosis-db)
    (gnosis-export--insert-thema "NEW" "basic" "Question" "Hint" "Answer" "Explanation")
    (gnosis-lecture-attach file)
    (buffer-string)))

(ert-deftest gnosis-test-cite-lecture-attach-cites-catalogued-source ()
  "Attaching a catalogued document cites it by ID; any other keeps its path link."
  (gnosis-test-cite--with-vault
    (let* ((png (gnosis-test-cite--png))
           (legacy (gnosis-test-cite--attach png))
           (id (plist-get (gnosis-library-add png '(:title "Slides")) :id))
           (durable (gnosis-test-cite--attach png)))
      (should (string-search (gnosis-lecture--citation png nil) legacy))
      (should-not (string-search "gnosis-cite:" legacy))
      (should (string-search (gnosis-library-citation id nil) durable))
      (should-not (string-search "gnosis-lecture:" durable)))))

(ert-deftest gnosis-test-cite-lecture-sources-keep-legacy-links ()
  "Source candidates offer citations beside legacy lecture and docview links."
  (gnosis-test-cite--with-vault
    (let* ((id (gnosis-test-cite--source))
           (pdf (gnosis-test-cite--doc "old.pdf"))
           (text (concat (gnosis-library-citation id 3) "\n"
                         (gnosis-lecture--citation pdf 2) "\n"
                         "[[docview:" pdf "::5]]\n")))
      (should (equal (gnosis-lecture-sources text)
                     (list (cons "Source: Netter (2019), Atlas, 7 ed., physical page 3"
                                 (cons 'cite (format "%s::3" id)))
                           (cons (format "Lecture: %s (page 2)" pdf)
                                 (cons 'lecture (gnosis-lecture--path pdf 2)))
                           (cons (format "Lecture: %s (page 5)" pdf)
                                 (cons 'lecture (gnosis-lecture--path pdf 5)))))))))

(ert-deftest gnosis-test-cite-review-view-source-opens-cited-page ()
  "View source opens a cited page directly, not the source node as well."
  (gnosis-test-cite--with-vault
    (let* ((id (gnosis-test-cite--source))
           (citation (gnosis-library-citation id 6))
           (thema (gnosis-add-thema-fields
                   "basic" "Question" '("") '("Answer") citation '("t") 0
                   (gnosis-extract-id-links citation)))
           opened)
      (should (gnosis-get-linked-nodes thema))
      (gnosis-test-cite--recording-open opened
        (cl-letf (((symbol-function 'completing-read)
                   (lambda (&rest _) (error "Unexpected prompt"))))
          (let ((entry (gnosis-view-linked-node thema)))
            (gnosis-link-view--cleanup entry))))
      (should (equal opened (list (list id 6)))))))

(ert-deftest gnosis-test-cite-review-view-source-offers-legacy-beside-citation ()
  "A legacy lecture link and a citation are both offered, each opening its own way."
  (gnosis-test-cite--with-vault
    (let* ((id (gnosis-test-cite--source))
           (pdf (gnosis-test-cite--doc "old.pdf"))
           (parathema (concat (gnosis-library-citation id 6) "\n"
                              (gnosis-lecture--citation pdf nil)))
           (thema (gnosis-add-thema-fields
                   "basic" "Question" '("") '("Answer") parathema '("t") 0
                   (gnosis-extract-id-links parathema)))
           labels opened lectures)
      (gnosis-test-cite--recording-open opened
        (cl-letf (((symbol-function 'completing-read)
                   (lambda (_prompt candidates &rest _)
                     (setq labels (mapcar #'car candidates))
                     (car (last labels))))
                  ((symbol-function 'gnosis-lecture-open)
                   (lambda (path &rest _) (push path lectures))))
          (gnosis-link-view--cleanup (gnosis-view-linked-node thema))))
      (should (equal labels (list "Source: Netter (2019), Atlas, 7 ed., physical page 6"
                                  (format "Lecture: %s" pdf))))
      (should-not opened)
      (should (equal lectures (list (gnosis-lecture--path pdf nil)))))))

(ert-deftest gnosis-test-cite-export-renders-citation-text ()
  "Org export renders a citation as its text, escaped and marked up for HTML."
  (gnosis-test-cite--with-vault
    (let* ((id (gnosis-test-cite--source "a.pdf" '(:title "A & B")))
           (citation (gnosis-library-citation id 2))
           (bare (format "[[gnosis-cite:%s::2]]" id))
           (org-export-with-toc nil)
           (org-export-with-author nil)
           (org-export-with-title nil))
      (should (string-search "A & B, physical page 2"
                             (org-export-string-as citation 'ascii t)))
      (should (string-search "A & B, physical page 2"
                             (org-export-string-as bare 'ascii t)))
      (should (string-search "<cite>A &amp; B, physical page 2</cite>"
                             (org-export-string-as citation 'html t)))
      (should (string-search "<cite>A &amp; B, physical page 2</cite>"
                             (org-export-string-as bare 'html t))))))

(provide 'gnosis-test-library-cite)
;;; gnosis-test-library-cite.el ends here
