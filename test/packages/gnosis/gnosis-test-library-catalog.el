;;; gnosis-test-library-catalog.el --- Library catalog as Gnosis nodes  -*- lexical-binding: t; -*-

;; Copyright (C) 2026 Free Software Foundation, Inc.

;;; Commentary:
;; Adding, listing, editing, relocating and opening library sources, each
;; an ordinary Gnosis node in a temporary vault.

;;; Code:

(require 'ert)
(require 'gnosis-test-helpers)
(require 'gnosis-nodes)
(require 'gnosis-journal)
(require 'gnosis-library)

(defmacro gnosis-test-library--with-vault (&rest body)
  "Run BODY in a fresh vault, with a directory of documents DOCS."
  (declare (indent 0) (debug t))
  `(gnosis-test-with-db
     (let* ((gnosis-nodes-dir (expand-file-name "nodes/" gnosis-dir))
            (gnosis-journal-dir (expand-file-name "journal/" gnosis-nodes-dir))
            (gnosis-journal-file nil)
            (org-id-track-globally nil)
            (make-backup-files nil)
            (create-lockfiles nil)
            (docs (expand-file-name "docs/" gnosis-dir)))
       (make-directory docs t)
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

(defun gnosis-test-library--doc (docs name)
  "Create document NAME in DOCS and return its absolute path."
  (let ((file (expand-file-name name docs)))
    (make-directory (file-name-directory file) t)
    (with-temp-file file (insert "document " name "\n"))
    file))

(defun gnosis-test-library--text (file)
  "Return FILE's text."
  (with-temp-buffer (insert-file-contents file) (buffer-string)))

(defun gnosis-test-library--replace (file from to)
  "Replace the text FROM with TO in FILE on disk."
  (let ((text (gnosis-test-library--text file)))
    (should (string-search from text))
    (with-temp-file file (insert (string-replace from to text)))))

(ert-deftest gnosis-test-library-add-returns-indexed-node ()
  "Adding a document writes one tagged node, indexes it and returns its plist."
  (gnosis-test-library--with-vault
    (let* ((doc (gnosis-test-library--doc docs "anatomy.pdf"))
           (source (gnosis-library-add
                    doc '(:title "Gray's Anatomy" :author "Henry Gray" :year 1858
                          :edition "41st" :identifier "isbn-1" :tags ("anatomy" "usmle"))))
           (id (plist-get source :id))
           (node-file (plist-get source :node-file)))
      (should (string-match-p "\\`[0-9a-f-]\\{36\\}\\'" id))
      (should (equal (cl-loop for (key value) on source by #'cddr
                              unless (memq key '(:id :node-file)) nconc (list key value))
                     (list :file doc :title "Gray's Anatomy" :author "Henry Gray"
                           :year 1858 :edition "41st" :identifier "isbn-1"
                           :tags '("anatomy" "usmle"))))
      (should (file-in-directory-p node-file (expand-file-name "library" gnosis-nodes-dir)))
      (should (string-match-p ":LIBRARY_FILE: " (gnosis-test-library--text node-file)))
      (should (equal (gnosis-select 'title 'nodes `(= id ,id) t) '("Gray's Anatomy")))
      (should (member "library" (gnosis-select 'tag 'node-tag `(= node-id ,id) t)))
      (should-not (gnosis-library-source nil))
      (should-not (gnosis-library-source ""))
      (should (equal (gnosis-library-source id) source))
      ;; Only the node is written: the document is not copied.
      (should (equal (directory-files docs nil "\\`[^.]") '("anatomy.pdf")))
      (should (equal (directory-files (file-name-directory node-file) nil "\\`[^.]")
                     (list (file-name-nondirectory node-file)))))))

(ert-deftest gnosis-test-library-add-defaults-and-validation ()
  "The title defaults to the file name; bad metadata, tags and files are refused."
  (gnosis-test-library--with-vault
    (let ((doc (gnosis-test-library--doc docs "Robbins Pathology.pdf")))
      (should-error (gnosis-library-add (expand-file-name "absent.pdf" docs)) :type 'user-error)
      (should-error (gnosis-library-add docs) :type 'user-error)
      (should-error (gnosis-library-add doc '(:titel "x")) :type 'user-error)
      (should-error (gnosis-library-add doc '(:tags ("two words"))) :type 'user-error)
      (should-error (gnosis-library-add doc '(:author "a\nb")) :type 'user-error)
      (should (null (gnosis-library-sources)))
      (let ((source (gnosis-library-add doc '(:tags ("library" "path")))))
        (should (equal (plist-get source :title) "Robbins Pathology"))
        (should (equal (plist-get source :tags) '("path")))
        (should (null (plist-get source :author)))))))

(ert-deftest gnosis-test-library-rejects-duplicates ()
  "A file already catalogued, under any name, or a known identifier is refused."
  (gnosis-test-library--with-vault
    (let ((doc (gnosis-test-library--doc docs "a.pdf"))
          (other (gnosis-test-library--doc docs "b.pdf"))
          (alias (expand-file-name "alias.pdf" docs)))
      (make-symbolic-link doc alias)
      (gnosis-library-add doc '(:identifier "doi:1"))
      (should-error (gnosis-library-add doc) :type 'user-error)
      (should-error (gnosis-library-add alias) :type 'user-error)
      (should-error (gnosis-library-add other '(:identifier "doi:1")) :type 'user-error)
      (should (= 1 (length (gnosis-library-sources)))))))

(ert-deftest gnosis-test-library-sources-are-tagged-root-nodes ()
  "Only root nodes tagged library are sources, sorted by title."
  (gnosis-test-library--with-vault
    (let* ((b (gnosis-library-add (gnosis-test-library--doc docs "b.pdf") '(:title "Beta")))
           (a (gnosis-library-add (gnosis-test-library--doc docs "a.pdf") '(:title "Alpha")))
           (plain (expand-file-name "plain.org" gnosis-nodes-dir)))
      (with-temp-file plain
        (insert ":PROPERTIES:\n:ID: plain-id\n:END:\n#+title: Plain\n#+filetags: :library:\n"))
      (gnosis-nodes-update-file plain)
      ;; A heading with an ID inherits the library file tag but is a note, not a source.
      (with-temp-buffer
        (insert-file-contents (plist-get b :node-file))
        (goto-char (point-max))
        (insert "* Chapter one\n:PROPERTIES:\n:ID: chapter-id\n:END:\n")
        (write-region nil nil (plist-get b :node-file)))
      (gnosis-nodes-update-file (plist-get b :node-file))
      (should (member "library" (gnosis-select 'tag 'node-tag '(= node-id "chapter-id") t)))
      (should (equal (mapcar (lambda (s) (plist-get s :id)) (gnosis-library-sources))
                     (list (plist-get a :id) (plist-get b :id))))
      (should (null (gnosis-library-source "plain-id")))
      (should (null (gnosis-library-source "chapter-id")))
      (should (null (gnosis-library-source "no-such-id"))))))

(ert-deftest gnosis-test-library-relative-path-and-rebuild ()
  "A relative path is the node's; a forced index rebuild keeps the catalog."
  (gnosis-test-library--with-vault
    (let* ((doc (gnosis-test-library--doc docs "a.pdf"))
           (source (gnosis-library-add doc '(:title "A" :tags ("anatomy"))))
           (node-file (plist-get source :node-file))
           (default-directory temporary-file-directory))
      (gnosis-test-library--replace
       node-file (concat ":LIBRARY_FILE: " (abbreviate-file-name doc))
       (concat ":LIBRARY_FILE: "
               (file-relative-name doc (file-name-directory node-file))))
      (should (equal (plist-get (gnosis-library-source (plist-get source :id)) :file) doc))
      (let ((before (gnosis-library-sources)))
        (gnosis-nodes-db-sync 'force)
        (should (equal (gnosis-library-sources) before))
        (should (equal (plist-get (car before) :tags) '("anatomy")))))))

(ert-deftest gnosis-test-library-metadata-edited-in-org ()
  "Metadata edited in the node's Org text is what the catalog returns."
  (gnosis-test-library--with-vault
    (let* ((source (gnosis-library-add (gnosis-test-library--doc docs "a.pdf")
                                       '(:title "Old" :author "Ann" :year "2001")))
           (id (plist-get source :id))
           (node-file (plist-get source :node-file)))
      (should (eql (plist-get source :year) 2001))
      (gnosis-test-library--replace node-file ":AUTHOR: Ann" ":AUTHOR: Bob\n:EDITION: 2nd")
      (gnosis-test-library--replace node-file ":YEAR: 2001" ":YEAR: c. 1900")
      (gnosis-test-library--replace node-file "#+title: Old" "#+title: New")
      (gnosis-test-library--replace node-file ":library:" ":library:exam_step1:")
      (gnosis-nodes-update-file node-file)
      (let ((edited (gnosis-library-source id)))
        (should (equal (plist-get edited :title) "New"))
        (should (equal (plist-get edited :author) "Bob"))
        (should (equal (plist-get edited :edition) "2nd"))
        (should (equal (plist-get edited :year) "c. 1900"))
        (should (equal (plist-get edited :tags) '("exam_step1")))))))

(ert-deftest gnosis-test-library-source-note-through-link ()
  (gnosis-test-library--with-vault
    (let* ((source (gnosis-library-add (gnosis-test-library--doc docs "a.pdf") '(:author "Ann")))
           (file (plist-get source :node-file))
           (link (expand-file-name "note.org" docs)))
      (make-symbolic-link file link)
      (should (equal "Ann" (cdr (assoc "AUTHOR" (gnosis-library--file-properties link)))))
      (gnosis-test-library--replace file ":AUTHOR: Ann" ":AUTHOR: Maria")
      (should (equal "Maria" (cdr (assoc "AUTHOR" (gnosis-library--file-properties link)))))
      (should-not (gnosis-library--file-properties docs)))))

(ert-deftest gnosis-test-library-relocate-keeps-notes ()
  "Relocating changes only the document path; the ID, metadata and notes stay."
  (gnosis-test-library--with-vault
    (let* ((source (gnosis-library-add (gnosis-test-library--doc docs "a.pdf")
                                       '(:author "Ann" :tags ("anatomy"))))
           (id (plist-get source :id))
           (node-file (plist-get source :node-file))
           (moved (gnosis-test-library--doc docs "moved/a.pdf")))
      (with-temp-buffer
        (insert-file-contents node-file)
        (goto-char (point-max))
        (insert "* Notes\nSee [[id:" id "][itself]].\n")
        (write-region nil nil node-file))
      (gnosis-nodes-update-file node-file)
      (let ((before (gnosis-test-library--text node-file))
            (relocated (gnosis-library-relocate id moved)))
        (should (equal (plist-get relocated :file) moved))
        (should (equal (plist-put (copy-sequence relocated) :file nil)
                       (plist-put (copy-sequence source) :file nil)))
        (should (equal (plist-get relocated :author) "Ann"))
        (should (equal (plist-get relocated :tags) '("anatomy")))
        (should (equal (string-replace (abbreviate-file-name moved)
                                       (abbreviate-file-name (plist-get source :file))
                                       (gnosis-test-library--text node-file))
                       before))))))

(ert-deftest gnosis-test-library-relocate-refusals ()
  "Relocation refuses missing targets, held files, unknown IDs and unsaved buffers."
  (gnosis-test-library--with-vault
    (let* ((a (gnosis-library-add (gnosis-test-library--doc docs "a.pdf")))
           (b (gnosis-library-add (gnosis-test-library--doc docs "b.pdf")))
           (moved (gnosis-test-library--doc docs "c.pdf"))
           (node-file (plist-get a :node-file)))
      (should-error (gnosis-library-relocate (plist-get a :id) (expand-file-name "x.pdf" docs))
                    :type 'user-error)
      (should-error (gnosis-library-relocate (plist-get a :id) (plist-get b :file))
                    :type 'user-error)
      (should-error (gnosis-library-relocate "no-such-id" moved) :type 'user-error)
      (with-current-buffer (find-file-noselect node-file)
        (goto-char (point-max))
        (insert "unsaved note\n")
        (should-error (gnosis-library-relocate (plist-get a :id) moved) :type 'user-error)
        (should (string-search "unsaved note" (buffer-string)))
        (should-not (string-search "unsaved note" (gnosis-test-library--text node-file)))
        ;; Once saved, the visiting buffer follows the relocation.
        (save-buffer)
        (gnosis-library-relocate (plist-get a :id) moved)
        (should-not (buffer-modified-p))
        (should (string-search (abbreviate-file-name moved) (buffer-string)))
        (should (string-search "unsaved note" (buffer-string))))
      (should (equal (plist-get (gnosis-library-source (plist-get a :id)) :file) moved)))))

(defun gnosis-test-library--pdf (file pages)
  "Write a minimal PDF of PAGES blank pages to FILE and return FILE."
  (let* ((kids (mapconcat (lambda (n) (format "%d 0 R" (+ n 3))) (number-sequence 0 (1- pages)) " "))
         (objects (append (list "<< /Type /Catalog /Pages 2 0 R >>"
                                (format "<< /Type /Pages /Kids [%s] /Count %d >>" kids pages))
                          (make-list pages "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>")))
         (out "%PDF-1.4\n") offsets)
    (cl-loop for object in objects for n from 1
             do (push (length out) offsets)
             (setq out (concat out (format "%d 0 obj\n%s\nendobj\n" n object))))
    (let ((xref (length out)))
      (setq out (concat out (format "xref\n0 %d\n0000000000 65535 f \n" (+ pages 3))
                        (mapconcat (lambda (o) (format "%010d 00000 n \n" o)) (reverse offsets) "")
                        (format "trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n"
                                (+ pages 3) xref))))
    (let ((coding-system-for-write 'binary)) (write-region out nil file nil 'silent))
    file))

(ert-deftest gnosis-test-library-open ()
  "Opening shows the document, and refuses a missing one or a bad page."
  (gnosis-test-library--with-vault
    (let* ((doc (gnosis-test-library--doc docs "notes.txt"))
           (id (plist-get (gnosis-library-add doc) :id))
           (buffer (gnosis-library-open id)))
      (should (equal (buffer-file-name buffer) doc))
      (should-error (gnosis-library-open id 0) :type 'user-error)
      (should-error (gnosis-library-open "no-such-id") :type 'user-error)
      (kill-buffer buffer)
      (delete-file doc)
      (should-error (gnosis-library-open id) :type 'user-error))))

(defvar documents--pending)
(defvar documents--page)

(ert-deftest gnosis-test-library-open-physical-page ()
  "Opening a PDF source at a page shows it in the viewer at that file page."
  (gnosis-test-library--with-vault
    (let* ((pdf (gnosis-test-library--pdf (expand-file-name "three.pdf" docs) 3))
           (id (plist-get (gnosis-library-add pdf) :id)))
      (should-error (gnosis-library-open id 4) :type 'user-error)
      (should-not (get-file-buffer pdf))
      (with-current-buffer (gnosis-library-open id 3)
        (should (derived-mode-p 'documents-mode))
        (should (equal buffer-file-name pdf))
        ;; The page is shown once the view opens, or queued until it does.
        (should (or (eql documents--page 3) (equal documents--pending '(3 . 0))))))))

(ert-deftest gnosis-test-library-backlinks-are-native ()
  "A note linking to a source is an ordinary Gnosis backlink of its node."
  (gnosis-test-library--with-vault
    (let* ((id (plist-get (gnosis-library-add (gnosis-test-library--doc docs "a.pdf")) :id))
           (note (expand-file-name "lecture.org" gnosis-nodes-dir)))
      (with-temp-file note
        (insert ":PROPERTIES:\n:ID: lecture-id\n:END:\n#+title: Lecture\n\nRead [[id:"
                id "][Anatomy]].\n"))
      (gnosis-nodes-update-file note)
      (should (equal (gnosis-select 'source 'node-links `(= dest ,id) t) '("lecture-id"))))))

(ert-deftest gnosis-test-library-empty-properties ()
  (with-temp-buffer
    (insert ":PROPERTIES:\n:LIBRARY_FILE:   \n:AUTHOR:  \n:YEAR: 2026\n:END:\n")
    (should (equal '(("YEAR" . "2026")) (gnosis-library--read-drawer)))))

(provide 'gnosis-test-library-catalog)
;;; gnosis-test-library-catalog.el ends here
