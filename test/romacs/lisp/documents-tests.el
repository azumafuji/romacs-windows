;;; documents-tests.el --- Documents viewed a page at a time  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'documents)
(require 'romacs-agent-documents)
(require 'documents-study)
(defvar org-id-locations-file)
(defvar org-id-track-globally)
(defvar org-id-locations)
(defvar org-id-files)

;;;; A PDF of our own

(defun documents-tests--objects ()
  "The objects of a PDF of three pages, each saying which, with an outline.
The second page's text goes on to a second line."
  (let ((page (lambda (text &optional more)
                (let ((content (format "BT /F1 24 Tf 72 700 Td (%s) Tj %sET" text
                                       (if more (format "0 -30 Td (%s) Tj " more) ""))))
                  (format "<< /Length %d >>\nstream\n%s\nendstream" (length content) content)))))
    (list "<< /Type /Catalog /Pages 2 0 R /Outlines 9 0 R /PageLabels << /Nums [0 << /S /r >> 1 << /S /D /St 1 >>] >> >>"
          "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>"
          "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 6 0 R /Resources << /Font << /F1 11 0 R >> >> /Annots [<< /Type /Annot /Subtype /Link /Rect [72 690 300 730] /Dest [5 0 R /Fit] >>] >>"
          "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 7 0 R /Resources << /Font << /F1 11 0 R >> >> >>"
          "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 8 0 R /Resources << /Font << /F1 11 0 R >> >> >>"
          (funcall page "First page") (funcall page "Second kidney page" "renal artery here") (funcall page "Third page")
          "<< /Type /Outlines /First 10 0 R /Last 10 0 R /Count 1 >>"
          "<< /Title (Renal) /Parent 9 0 R /Dest [4 0 R /Fit] >>"
          "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")))

(defun documents-tests--pdf (file)
  "Write FILE, a PDF of three pages."
  (let ((offsets nil) (coding-system-for-write 'binary))
    (with-temp-file file
      (set-buffer-multibyte nil)
      (insert "%PDF-1.4\n")
      (cl-loop for object in (documents-tests--objects) for n from 1
               do (push (1- (point)) offsets)
               (insert (format "%d 0 obj\n%s\nendobj\n" n object)))
      (let ((xref (1- (point))))
        (insert (format "xref\n0 %d\n0000000000 65535 f \n" (1+ (length offsets))))
        (dolist (offset (reverse offsets)) (insert (format "%010d 00000 n \n" offset)))
        (insert (format "trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" (1+ (length offsets)) xref))))
    file))

(defmacro documents-tests--with-pdf (file &rest body)
  "Evaluate BODY with FILE the name of a PDF of three pages."
  (declare (indent 1))
  `(let* ((directory (make-temp-file "documents-tests-" t))
          (,file (expand-file-name "book.pdf" directory))
          (documents-database (expand-file-name "documents.sqlite" directory)))
     (documents-tests--pdf ,file)
     (unwind-protect (progn ,@body)
       (documents-store--close)
       (delete-directory directory t))))

(defun documents-tests--query (file query)
  "QUERY of the document FILE."
  (romacs-document-query file nil query))

;;;; Pure parts

(ert-deftest documents-parse-pages-reads-a-page-or-a-range ()
  (should (equal '(3 . 3) (documents-parse-pages "3" 10)))
  (should (equal '(3 . 5) (documents-parse-pages " 3 - 5 " 10)))
  (should (equal '(9 . 10) (documents-parse-pages "9-40" 10)))
  (should-error (documents-parse-pages "three" 10) :type 'user-error))

(ert-deftest documents-snippet-crosses-lines ()
  (should (string-search "Kidney disease" (romacs-agent-documents--snippet "the Kidney\n disease is" "kidney disease")))
  (should-not (romacs-agent-documents--snippet "the liver" "kidney")))

(ert-deftest documents-imenu-index-nests-by-level ()
  (should (equal '(("Preface" . 2) ("Kidney" ("Kidney" . 5) ("Tubule" . 7) ("Glomerulus" ("Podocyte" . 9))) ("Index" . 99))
                 (documents-imenu-index '((:level 1 :title "Preface" :page 2) (:level 1 :title "Kidney" :page 5)
                                          (:level 2 :title "Tubule" :page 7) (:level 2 :title "Glomerulus")
                                          (:level 3 :title "Podocyte" :page 9) (:level 1 :title "Index" :page 99))))))

(ert-deftest documents-viewable-goes-by-the-name ()
  (documents-tests--with-pdf file
    (should (documents-viewable-p file))
    (should-not (documents-viewable-p (concat file ".txt")))
    (should-not (documents-viewable-p (file-name-directory file)))))

;;;; The engine

(ert-deftest documents-engine-reads-a-book ()
  (documents-tests--with-pdf file
    (should (= 3 (plist-get (documents-tests--query file '(info)) :pages)))
    (should (string-search "Second kidney page" (documents-tests--query file '(text 2))))
    (should (equal '("i" "1" "2") (documents-tests--query file '(labels))))
    (should (equal '((:level 1 :title "Renal" :page 2)) (documents-tests--query file '(outline))))
    (should-error (documents-tests--query file '(text 4)) :type 'document-error)))

(ert-deftest documents-engine-places-text-and-links-from-the-top ()
  (documents-tests--with-pdf file
    (pcase-let ((`((2 (,x1 ,y1 ,x2 ,y2) 0)) (documents-tests--query file '(search 1 3 "KIDNEY"))))
      (should (< 72 x1 x2 600))
      (should (< 70 y1 y2 120))
      (should (string-search "kidney" (plist-get (documents-tests--query file (list 'select 2 x1 (+ y1 2) x2 (- y2 2))) :text))))
    (pcase-let ((`((,rect . ,target)) (documents-tests--query file '(links 1))))
      (should (equal 3 (plist-get target :page)))
      (should (< 60 (nth 1 rect) (nth 3 rect) 120)))))

(ert-deftest documents-engine-makes-a-picture ()
  (documents-tests--with-pdf file
    (let ((png (concat file ".png")))
      (should (equal '(:width 300 :height 400 :area (0.0 0.0 600.0 800.0))
                     (documents-tests--query file (list 'picture 1 300 png))))
      (should (equal "\x89PNG" (with-temp-buffer (set-buffer-multibyte nil) (insert-file-contents-literally png nil 0 4) (buffer-string)))))))

(ert-deftest documents-engine-tells-a-bad-file ()
  (documents-tests--with-pdf file
    (write-region "not a pdf" nil file nil 'silent)
    (should-error (documents-tests--query file '(info)) :type 'document-error)))

(ert-deftest documents-engine-crops-a-picture-to-an-area ()
  (documents-tests--with-pdf file
    (let ((png (concat file ".png")))
      (should (equal '(:width 1000 :height 500 :area (100.0 50.0 300.0 150.0))
                     (documents-tests--query file (list 'picture 1 1000 png '(100 50 300 150)))))
      (should-error (documents-tests--query file (list 'picture 1 1000 png '(700 0 800 10))) :type 'document-error))))

(ert-deftest documents-engine-boxes-words-and-lines ()
  (documents-tests--with-pdf file
    (let ((answer (documents-tests--query file '(words 2))))
      (should (equal '("Second" "kidney" "page" "renal" "artery" "here") (mapcar #'car (plist-get answer :words))))
      (should (equal '("Second kidney page" "renal artery here") (mapcar #'car (plist-get answer :lines))))
      (let ((second (cadr (nth 1 (plist-get answer :lines)))))
        (should (equal '("renal artery here")
                       (mapcar #'car (plist-get (documents-tests--query file (list 'words 2 second)) :lines))))))))

(ert-deftest documents-engine-search-keeps-a-hit-across-lines-whole ()
  (documents-tests--with-pdf file
    (let ((hits (documents-tests--query file '(search 2 2 "page renal"))))
      (should (equal '(0 0) (mapcar (lambda (hit) (nth 2 hit)) hits)))
      (should (< (nth 1 (nth 1 (car hits))) (nth 1 (nth 1 (cadr hits))))))
    (should (equal '((r1) (r2))
                   (list (romacs-agent-documents--first-hit '((2 r1 0)))
                         (romacs-agent-documents--first-hit '((2 r2 3) (2 r9 4))))))
    (should (equal '(a b) (romacs-agent-documents--first-hit '((1 a 0) (1 b 0) (1 c 1)))))))

;;;; Links and topics

(ert-deftest documents-link-target-reads-file-page-and-y ()
  (should (equal '("/a/b.pdf" nil nil) (documents-link-target "/a/b.pdf")))
  (should (equal '("/a/b.pdf" 12 nil) (documents-link-target "/a/b.pdf::12")))
  (should (equal '("/a/b.pdf" 12 340) (documents-link-target "/a/b.pdf::12++340")))
  (should (equal '("~/b.pdf" 3 0.5) (documents-link-target "~/b.pdf::3++0.50")))
  (should (equal '("/a/b.pdf" 3 nil) (documents-link-target "/a/b.pdf::3++junk"))))

(ert-deftest documents-study-reads-sources-and-pages ()
  (should (equal '(4 7 11 13 14 15 16) (documents-study-pages "PDF pp. 4, 7, 11, 13\u201316")))
  (should (equal '(2 3) (documents-study-pages "p. 2 - 3, 3")))
  (should-not (documents-study-pages "no pages"))
  (should (equal '(("id:abc" "L006" (4 7)) ("file:/x/atlas.pdf" "Atlas" (412 413)))
                 (documents-study-sources "[[id:abc][L006]] PDF pp. 4, 7; [[file:/x/atlas.pdf][Atlas]] p. 412-413")))
  (should (equal '(12 4 7) (documents-study-pages "pp. 12, 4, 7")))
  (should (equal 1 (documents-study-step '(12 4 7) 0 1)))
  (should (equal 2 (documents-study-step '(12 4 7) 0 2)))
  (should (equal 0 (documents-study-step '(12 4 7) 1 -1)))
  (should-not (documents-study-step '(12 4 7) 2 1))
  (should-not (documents-study-step '(12 4 7) 0 -1)))

(ert-deftest documents-study-steps-in-the-order-its-source-lists ()
  (documents-tests--with-pdf file
    (let ((buffer nil))
      (unwind-protect
          (progn
            (documents-study-open file (documents-study-pages "pp. 3, 1, 2") "Atlas")
            (setq buffer (current-buffer))
            (should (equal '(3 . 0) documents--pending))
            (documents-page-set-next)
            (should (= 1 (documents-current-page)))
            (should (equal " Topic 2/3" (documents-study--lighter)))
            (documents-page-set-next)
            (should (= 2 (documents-current-page)))
            (documents-page-set-previous 2)
            (should (= 3 (documents-current-page))))
        (when buffer (kill-buffer buffer))))))

(ert-deftest documents-study-opens-a-source-without-pages-where-its-link-points ()
  (require 'org)
  (documents-tests--with-pdf file
    (let ((opened nil))
      (cl-letf (((symbol-function 'documents-study-open) (lambda (&rest args) (setq opened args))))
        (with-temp-buffer
          (org-mode)
          (insert (format "* Hand\n:PROPERTIES:\n:STUDY_SOURCES: [[docview:%s::2++80][Atlas]]\n:END:\n" file))
          (goto-char (point-min))
          (documents-open-study-sources)
          (should (equal (list file nil "Atlas" 2 80) opened)))))
    (let ((buffer nil))
      (unwind-protect
          (progn
            (documents-study-open file nil "Atlas" 2 80)
            (setq buffer (current-buffer))
            (should (equal '(2 . 80) documents--pending))
            (should-not documents-study-mode))
        (when buffer (kill-buffer buffer))))))

(ert-deftest documents-study-finds-a-source-through-its-heading ()
  (require 'org-id)
  (documents-tests--with-pdf file
    (let* ((notes (expand-file-name "sources.org" (file-name-directory file)))
           (org-id-locations-file (expand-file-name "ids" (file-name-directory file)))
           (org-id-track-globally t) (org-id-locations nil) (org-id-files nil))
      (with-temp-file notes
        (insert "* L1 -- a lecture\n:PROPERTIES:\n:ID: tests-source-1\n:END:\n- [[file:book.pdf][Open PDF]]\n"))
      (org-id-update-id-locations (list notes) t)
      (unwind-protect
          (progn
            (should (equal file (documents-study-link-file "id:tests-source-1")))
            (should (equal file (documents-study-link-file (concat "docview:" file "::2++40")))))
        (when-let* ((buffer (find-buffer-visiting notes))) (kill-buffer buffer))))))

(ert-deftest documents-study-opens-the-source-clicked-on-its-property-line ()
  (require 'org)
  (documents-tests--with-pdf file
    (let ((opened nil))
      (cl-letf (((symbol-function 'documents-study-open) (lambda (&rest args) (setq opened args))))
        (with-temp-buffer
          (org-mode)
          (insert "* Femoral triangle\n:PROPERTIES:\n:STUDY_SOURCES: [[file:/nowhere/a.pdf][A]] p. 9; "
                  (format "[[file:%s][Atlas]] pp. 2, 4-5\n:END:\nBody\n" file))
          (goto-char (point-min))
          (search-forward "Atlas")
          (let ((org-open-at-point-functions '(documents-study-open-at-point)))
            (org-open-at-point))
          (should (equal (list file '(2 4 5) "Atlas" nil nil) opened))
          (search-forward "Body")
          (should-not (documents-study-open-at-point)))))))

(ert-deftest documents-link-finds-a-moved-document ()
  (documents-tests--with-pdf file
    (let ((id (documents-store-identity file)) (moved (concat file "-moved.pdf")))
      (documents-store-visit id file "Book" 1)
      (rename-file file moved)
      (should-error (documents-link-file file) :type 'user-error)
      (documents-store-visit id moved "Book" 2)
      (should (equal moved (documents-link-file file)))
      (should (equal moved (documents-link-file moved)))
      ;; Another edition put where the book was moved is not the book.
      (with-temp-file moved (insert "%PDF-1.4 another edition"))
      (should-error (documents-link-file file) :type 'user-error))))

(ert-deftest documents-link-finds-a-document-moved-before-paths-were-kept ()
  (documents-tests--with-pdf file
    (let ((id (documents-store-identity file)) (moved (concat file "-moved.pdf")))
      ;; A database from before the paths table: the documents table alone.
      (let ((database (sqlite-open documents-database)))
        (sqlite-execute database "CREATE TABLE documents (id TEXT PRIMARY KEY, file TEXT NOT NULL, title TEXT,
                                    page INTEGER NOT NULL DEFAULT 1, opened REAL NOT NULL)")
        (sqlite-execute database "INSERT INTO documents VALUES (?, ?, 'Book', 1, 0)" (list id file))
        (sqlite-close database))
      (rename-file file moved)
      (documents-store-visit id moved "Book" 2)
      (should (equal moved (documents-link-file file))))))

(ert-deftest documents-identity-of-a-link-is-its-target-s ()
  (skip-unless (fboundp 'make-symbolic-link))
  (documents-tests--with-pdf file
    (let ((link (concat file "-link.pdf")))
      (make-symbolic-link file link)
      (should (equal (documents-store-identity file) (documents-store-identity link))))))

(ert-deftest documents-citation-points-down-the-page ()
  (documents-tests--with-pdf file
    (let ((buffer (find-file-noselect file)))
      (unwind-protect
          (with-current-buffer buffer
            (setq documents--page 2 documents--top 0 documents--pending nil
                  documents--selection '(:page 2 :text "kidney" :rects ((80.5 120.25 200 140))))
            (should (string-suffix-p "::2++120" (car (documents-citation))))
            (setq documents--selection nil documents--top 333.3)
            (should (string-suffix-p "::2++333" (car (documents-citation))))
            (should (string-suffix-p "::3" (car (documents-citation 3)))))
        (kill-buffer buffer)))))

;;;; Places and notes

(ert-deftest documents-store-keeps-places-and-notes ()
  (documents-tests--with-pdf file
    (let ((id (documents-store-identity file)))
      (should-not (documents-store-page id))
      (documents-store-visit id file "Book" 2)
      (should (= 2 (documents-store-page id)))
      (let ((note (documents-store-add-note id 2 :quote "kidney" :note "Learn" :areas '((1 2 3 4)))))
        (should (equal '((1 2 3 4)) (plist-get (car (documents-store-notes id)) :areas)))
        (documents-store-delete-note note)
        (should-not (documents-store-notes id)))
      (copy-file file (concat file "-moved.pdf"))
      (should (equal id (documents-store-identity (concat file "-moved.pdf")))))))

;;;; Visiting

(ert-deftest documents-find-file-reads-none-of-the-file ()
  (documents-tests--with-pdf file
    (let ((buffer (find-file-noselect file)))
      (unwind-protect
          (with-current-buffer buffer
            (should (eq major-mode 'documents-mode))
            (should (equal file buffer-file-name))
            (should (< (buffer-size) 200)))
        (kill-buffer buffer)))
    (let ((buffer (find-file-noselect file nil t)))
      (unwind-protect
          (with-current-buffer buffer
            (should-not (eq major-mode 'documents-mode))
            (should (> (buffer-size) 500)))
        (kill-buffer buffer)))))

(ert-deftest documents-buffer-is-guarded-in-any-mode ()
  (documents-tests--with-pdf file
    (let ((buffer (find-file-noselect file)) (size (file-attribute-size (file-attributes file))))
      (unwind-protect
          (with-current-buffer buffer
            (set-buffer-modified-p t)
            (should-error (basic-save-buffer) :type 'user-error)
            (text-mode)
            (let ((inhibit-read-only t)) (insert "x"))
            (should-error (basic-save-buffer) :type 'user-error)
            (should (= size (file-attribute-size (file-attributes file))))
            (normal-mode t)
            (should (eq major-mode 'documents-mode)))
        (with-current-buffer buffer (set-buffer-modified-p nil))
        (kill-buffer buffer)))))

(ert-deftest documents-buffer-follows-a-rename ()
  (documents-tests--with-pdf file
    (let ((buffer (find-file-noselect file)) (new (concat file "-new.pdf")))
      (unwind-protect
          (with-current-buffer buffer
            (rename-file file new)
            (set-visited-file-name new t t)
            (should (eq revert-buffer-function #'documents--revert))
            (should buffer-read-only)
            (should (string-search "Second" (documents-query '(text 2))))
            (set-buffer-modified-p t)
            (should-error (basic-save-buffer) :type 'user-error))
        (with-current-buffer buffer (set-buffer-modified-p nil))
        (kill-buffer buffer)))))

;;;; Agents reading a file nobody visits

(defun documents-tests--arguments (&rest pairs)
  "PAIRS, NAME VALUE ..., as a tool's arguments."
  (let ((arguments (make-hash-table :test #'equal)))
    (cl-loop for (name value) on pairs by #'cddr do (puthash name value arguments))
    arguments))

(defmacro documents-tests--untouched (file &rest body)
  "Evaluate BODY, and fail if it visits FILE or otherwise changes the editor.
No buffer visits FILE, no view opens, no `find-file-hook' runs, the notes'
database is not made, and the selected window and current buffer stay."
  (declare (indent 1))
  `(let ((buffers (buffer-list)) (views documents--views) (window (selected-window)) (current (current-buffer))
         (hooked nil))
     (let ((find-file-hook (list (lambda () (setq hooked t)))))
       (prog1 (progn ,@body)
         (should-not (find-buffer-visiting ,file))
         (should-not (cl-set-difference (cl-remove-if (lambda (buffer) (string-prefix-p " *document ocr" (buffer-name buffer)))
                                                      (buffer-list))
                                        buffers))
         (should (equal views documents--views))
         (should-not hooked)
         (should-not (file-exists-p documents-database))
         (should (eq window (selected-window)))
         (should (eq current (current-buffer)))))))

(ert-deftest documents-agent-picture-quit-removes-file ()
  (let (path)
    (cl-letf (((symbol-function 'romacs-agent-documents--query)
               (lambda (_ query)
                 (setq path (nth 3 query))
                 (signal 'quit nil))))
      (should (eq 'quit (condition-case nil (romacs-agent-documents--picture nil 1 200)
                          (quit 'quit))))
      (should (stringp path))
      (should-not (file-exists-p path)))))

(ert-deftest documents-agent-tools-read-a-file-without-visiting-it ()
  (documents-tests--with-pdf file
    (documents-tests--untouched file
      (let ((read (aref (gethash "pages" (romacs-agent-documents--read (documents-tests--arguments "file" file "pages" "1-2"))) 1)))
        (should (= 2 (gethash "page" read)))
        (should (equal "1" (gethash "label" read)))
        (should (string-search "kidney" (gethash "text" read))))
      (let ((first (aref (gethash "pages" (romacs-agent-documents--read (documents-tests--arguments "file" file))) 0)))
        (should (= 1 (gethash "page" first)))
        (should (equal "i" (gethash "label" first))))
      (let* ((found (romacs-agent-documents--search (documents-tests--arguments "file" file "text" "kidney")))
             (hit (aref (gethash "hits" found) 0)))
        (should (= 2 (gethash "page" hit)))
        (should (equal "1" (gethash "label" hit)))
        (should (string-search "kidney" (gethash "snippet" hit)))
        (should (eq :null (gethash "next" found)))
        (should (= 3 (gethash "pages" found))))
      (let ((heading (aref (gethash "headings" (romacs-agent-documents--outline (documents-tests--arguments "file" file))) 0)))
        (should (equal "Renal" (gethash "title" heading)))
        (should (= 2 (gethash "page" heading))))
      (let ((answer (romacs-agent-documents--page-image (documents-tests--arguments "file" file "label" "2" "width" 200))))
        (unwind-protect
            (progn (should (= 3 (gethash "page" answer)))
                   (should (equal "2" (gethash "label" answer)))
                   (should (= 200 (gethash "width" answer))))
          (delete-file (gethash "path" answer))))
      (should-error (romacs-agent-documents--read (documents-tests--arguments "file" (concat file ".txt")))
                    :type 'user-error))))

(ert-deftest documents-agent-file-default-page-is-where-it-was-left ()
  (documents-tests--with-pdf file
    (documents-store-visit (documents-store-identity file) file "Book" 3)
    (let ((documents-database (make-temp-file "documents-tests-none-")))
      (delete-file documents-database)
      (documents-tests--untouched file
        (should (= 1 (gethash "page" (aref (gethash "pages" (romacs-agent-documents--read (documents-tests--arguments "file" file))) 0))))))
    (should (= 3 (gethash "page" (aref (gethash "pages" (romacs-agent-documents--read (documents-tests--arguments "file" file))) 0))))
    (should-not (find-buffer-visiting file))
    (let ((buffer (find-file-noselect file)))
      (unwind-protect
          (progn (with-current-buffer buffer (setq documents--pending '(2 . 0)))
                 (should (= 2 (gethash "page" (aref (gethash "pages" (romacs-agent-documents--read (documents-tests--arguments "file" file))) 0))))
                 (save-window-excursion
                   (switch-to-buffer buffer)
                   (let ((read (aref (gethash "pages" (romacs-agent-documents--read (documents-tests--arguments))) 0)))
                     (should (= 2 (gethash "page" read)))
                     (should (equal "1" (gethash "label" read))))))
        (kill-buffer buffer)))))

(ert-deftest documents-agent-file-reads-take-only-a-password-the-user-gave ()
  (documents-tests--with-pdf file
    (let ((real-query (symbol-function 'romacs-document-query)) passwords)
      (cl-letf (((symbol-function 'romacs-document-query)
                 (lambda (path password query) (push password passwords) (funcall real-query path nil query))))
        (documents-tests--untouched file
          (romacs-agent-documents--read (documents-tests--arguments "file" file "pages" "2")))
        (should passwords)
        (should-not (delq nil passwords))
        (setq passwords nil)
        (let ((buffer (find-file-noselect file)))
          (unwind-protect
              (progn (with-current-buffer buffer (setq documents--password "top-secret"))
                     (romacs-agent-documents--search (documents-tests--arguments "file" file "text" "kidney"))
                     (should passwords)
                     (should (equal '("top-secret") (delete-dups passwords))))
            (kill-buffer buffer)))))))

(ert-deftest documents-agent-ocr-reads-a-file-without-visiting-it ()
  (documents-tests--with-pdf file
    (let* ((bin (file-name-directory file))
           (tesseract (expand-file-name "tesseract" bin))
           (exec-path (cons bin exec-path)))
      (with-temp-file tesseract (insert "#!/bin/sh\necho \"scanned kidney\"\n"))
      (set-file-modes tesseract #o755)
      (documents-tests--untouched file
        (pcase-let* ((`(romacs-mcp--deferred ,poll ,_deadline ,cleanup)
                      (romacs-agent-documents--read (documents-tests--arguments "file" file "pages" "3" "ocr" t)))
                     (until (+ (float-time) 20)) (result nil))
          (unwind-protect
              (while (and (not (setq result (funcall poll))) (< (float-time) until))
                (accept-process-output nil 0.05))
            (funcall cleanup))
          (let ((page (aref (gethash "pages" (car result)) 0)))
            (should (eq t (gethash "ocr" (car result))))
            (should (= 3 (gethash "page" page)))
            (should (equal "2" (gethash "label" page)))
            (should (string-search "scanned kidney" (gethash "text" page)))))))))

(ert-deftest documents-agent-context-reports-the-document-shown ()
  (require 'romacs-agent-context)
  (documents-tests--with-pdf file
    (let ((buffer (find-file-noselect file)))
      (unwind-protect
          (save-window-excursion
            (switch-to-buffer (get-buffer-create " *no document*"))
            (should-not (romacs-agent-context-collect "documents"))
            (switch-to-buffer buffer)
            (setq documents--pending '(2 . 0))
            (let ((context (cdr (assoc "documents" (romacs-agent-context-collect "documents")))))
              (should (equal file (plist-get context :file)))
              (should (= 2 (plist-get context :page)))))
        (kill-buffer buffer)))))

(ert-deftest documents-agent-context-reads-nothing ()
  (require 'romacs-agent-context)
  (documents-tests--with-pdf file
    (let ((buffer (find-file-noselect file)) (documents-store--connection nil) (read nil))
      (unwind-protect
          (save-window-excursion
            (switch-to-buffer buffer)
            (should-not (file-exists-p documents-database))
            (cl-letf (((symbol-function 'documents-query) (lambda (&rest _) (setq read t) (error "No engine")))
                      ((symbol-function 'documents-store--database) (lambda () (setq read t) (error "No database"))))
              (let ((context (cdr (assoc "documents" (romacs-agent-context-collect "documents")))))
                (should (equal file (plist-get context :file)))
                (should-not (plist-get context :notes))))
            (should-not read)
            (should-not (file-exists-p documents-database)))
        (kill-buffer buffer)))))

(ert-deftest documents-adopts-what-a-link-was-kept-under-before ()
  (skip-unless (fboundp 'make-symbolic-link))
  (documents-tests--with-pdf file
    (let* ((link (expand-file-name "linked.pdf" (file-name-directory file)))
           (old (progn (make-symbolic-link (file-name-nondirectory file) link)
                       (documents-store--digest link (file-attribute-size (file-attributes link)))))
           (buffer nil))
      (should-not (equal old (documents-store-identity link)))
      (documents-store-visit old link "Book" 3)
      (documents-store-add-note old 2 :note "kept")
      (unwind-protect
          (with-current-buffer (setq buffer (find-file-noselect link))
            (should (equal '("kept") (mapcar (lambda (note) (plist-get note :note)) (documents-kept-notes))))
            (should (= 3 (documents-store-page (documents-store-identity link))))
            (should-not (documents-store-page old)))
        (when buffer (kill-buffer buffer))))))

(ert-deftest documents-context-says-what-a-buffer-shows ()
  (documents-tests--with-pdf file
    (let ((buffer (find-file-noselect file)))
      (unwind-protect
          (with-current-buffer buffer
            (setq documents--pending '(2 . 0))
            (let ((context (documents-context)))
              (should (equal file (plist-get context :file)))
              (should (= 2 (plist-get context :page)))
              (should (equal "1" (plist-get context :label)))
              (should (= 3 (plist-get context :pages)))
              (should (= 0 (plist-get context :notes)))
              (should-not (plist-get context :selection))))
        (kill-buffer buffer)))))

(ert-deftest documents-agent-notes-a-quote-across-lines-and-crops-pictures ()
  (documents-tests--with-pdf file
    (let ((arguments (make-hash-table :test #'equal)))
      (puthash "file" file arguments)
      (puthash "page" 2 arguments)
      (puthash "quote" "kidney page renal artery" arguments)
      (puthash "note" "Both lines" arguments)
      (should (eq t (gethash "found" (romacs-agent-documents--note arguments))))
      (let ((areas (with-current-buffer (find-buffer-visiting file)
                     (plist-get (car (documents-kept-notes)) :areas))))
        (should (= 2 (length areas))))
      (puthash "rect" [72 90 400 160] arguments)
      (puthash "words" t arguments)
      (let ((answer (romacs-agent-documents--page-image arguments)))
        (unwind-protect
            (progn
              (should (equal [72.0 90.0 400.0 160.0] (gethash "area" answer)))
              (should (member "renal artery here"
                              (mapcar (lambda (line) (gethash "text" line)) (gethash "lines" answer)))))
          (delete-file (gethash "path" answer))))
      (puthash "rect" [1 2 3] arguments)
      (should-error (romacs-agent-documents--page-image arguments) :type 'user-error)
      (kill-buffer (find-buffer-visiting file)))))

(ert-deftest documents-agent-rows-say-what-a-call-does ()
  (require 'romacs-agent-documents-rows)
  (let ((input (make-hash-table :test #'equal))
        (renderer (romacs-agent-rows-get "document_page_image")))
    (puthash "file" "/books/atlas.pdf" input)
    (puthash "page" 412 input)
    (puthash "rect" [10 20 30 40] input)
    (should (equal "picture an area of p. 412 of atlas.pdf" (funcall (plist-get renderer :row) input)))
    (should (equal "1000x500 picture, 2 lines"
                   (funcall (plist-get renderer :ended) input
                            "{\"width\":1000,\"height\":500,\"lines\":[{\"text\":\"a\"},{\"text\":\"b\"}]}")))
    (should (equal "note kept on its quote"
                   (funcall (plist-get (romacs-agent-rows-get "document_note") :ended) input "{\"found\":true}")))))

(ert-deftest documents-query-file-reuses-open-buffer-password ()
  (documents-tests--with-pdf file
    (let ((buffer (find-file-noselect file))
          (real-query (symbol-function 'romacs-document-query))
          seen)
      (unwind-protect
          (progn
            (with-current-buffer buffer
              (setq documents--password "top-secret"))
            (cl-letf (((symbol-function 'romacs-document-query)
                       (lambda (path password query)
                         (setq seen (list path password query))
                         (funcall real-query path nil query))))
              (should (= 3 (plist-get (documents-query-file file '(info)) :pages)))
              (should (equal (nth 1 seen) "top-secret"))))
        (when (buffer-live-p buffer) (kill-buffer buffer))))))

;;; documents-tests.el ends here
