;;; gnosis-test-library-ui.el --- Library and search view -*- lexical-binding: t; -*-

;; Copyright (C) 2026 Free Software Foundation, Inc.

;;; Commentary:

;; The library view over a fake catalog, index and citations: every peer
;; function is let-bound per test, so the suite is the same whether the
;; real libraries load or, absent, stand-in features do.

;;; Code:

(require 'ert)
(require 'cl-lib)

(dolist (feature '(gnosis-library gnosis-library-index gnosis-library-cite))
  (unless (or (featurep feature) (locate-library (symbol-name feature)))
    (provide feature)))

(require 'gnosis-library-ui)
(require 'gnosis-dashboard)
(require 'gnosis-test-helpers)

(defvar gnosis-test-library-ui--sources nil "The fake catalog.")
(defvar gnosis-test-library-ui--statuses nil "Alist of source ID to index status.")
(defvar gnosis-test-library-ui--hits nil "What the fake search finds.")
(defvar gnosis-test-library-ui--calls nil "Calls made to the fakes, latest first.")
(defvar gnosis-test-library-ui--dir nil "Where the fake documents are.")

(defun gnosis-test-library-ui--src (id title &rest props)
  "A source ID titled TITLE with PROPS, its document made on disk."
  (let ((file (expand-file-name (concat id ".pdf") gnosis-test-library-ui--dir)))
    (with-temp-file file (insert "%PDF"))
    (append (list :id id :title title :file file
                  :node-file (expand-file-name (concat id ".org") gnosis-test-library-ui--dir))
            props)))

(defun gnosis-test-library-ui--find (id)
  "The fake source ID."
  (seq-find (lambda (s) (equal (plist-get s :id) id)) gnosis-test-library-ui--sources))

(defun gnosis-test-library-ui--statuses-table (sources)
  "SOURCES' fake statuses as the batch API returns them."
  (push (list 'statuses (length sources)) gnosis-test-library-ui--calls)
  (let ((table (make-hash-table :test #'equal)))
    (dolist (s sources table)
      (puthash (plist-get s :id)
               (alist-get (plist-get s :id) gnosis-test-library-ui--statuses 'ready nil #'equal)
               table))))

(defun gnosis-test-library-ui--search (text &optional ids limit)
  "The fake search of TEXT in IDS, up to LIMIT."
  (push (list 'search text ids limit) gnosis-test-library-ui--calls)
  (seq-filter (lambda (hit) (or (null ids) (member (plist-get hit :id) ids)))
              gnosis-test-library-ui--hits))

(defun gnosis-test-library-ui--add (file &optional metadata)
  "Catalog FILE with METADATA in the fake."
  (push (list 'add file metadata) gnosis-test-library-ui--calls)
  (let ((source (append (list :id "new" :title "New Notes" :file file) metadata)))
    (push source gnosis-test-library-ui--sources)
    source))

(defun gnosis-test-library-ui--relocate (id file)
  "Point fake source ID at FILE."
  (push (list 'relocate id file) gnosis-test-library-ui--calls)
  (let ((source (gnosis-test-library-ui--find id)))
    (plist-put source :file file)
    (setf (alist-get id gnosis-test-library-ui--statuses nil t #'equal) nil)
    source))

(defmacro gnosis-test-library-ui--with (sources &rest body)
  "Run BODY in a shown library of SOURCES, forms made in a temp directory."
  (declare (indent 1))
  `(let* ((gnosis-test-library-ui--dir (make-temp-file "gnosis-library-ui" t))
          (gnosis-test-library-ui--statuses nil)
          (gnosis-test-library-ui--hits nil)
          (gnosis-test-library-ui--calls nil)
          (gnosis-test-library-ui--sources ,sources)
          (kill-ring nil))
     (unwind-protect
         (cl-letf (((symbol-function 'gnosis-library-sources)
                    (lambda () (copy-sequence gnosis-test-library-ui--sources)))
                   ((symbol-function 'gnosis-library-source) #'gnosis-test-library-ui--find)
                   ((symbol-function 'gnosis-library-index-statuses) #'gnosis-test-library-ui--statuses-table)
                   ((symbol-function 'gnosis-library-index-status)
                    (lambda (id)
                      (push (list 'status id) gnosis-test-library-ui--calls)
                      (alist-get id gnosis-test-library-ui--statuses 'ready nil #'equal)))
                   ((symbol-function 'gnosis-library-index-error) (lambda (_id) "No text layer"))
                   ((symbol-function 'gnosis-library-index)
                    (lambda (id)
                      (push (list 'index id) gnosis-test-library-ui--calls)
                      (setf (alist-get id gnosis-test-library-ui--statuses nil nil #'equal) 'pending)))
                   ((symbol-function 'gnosis-library-search) #'gnosis-test-library-ui--search)
                   ((symbol-function 'gnosis-library-open)
                    (lambda (id &optional page) (push (list 'open id page) gnosis-test-library-ui--calls)))
                   ((symbol-function 'gnosis-library-citation)
                    (lambda (id page) (format "[[gnosis-cite:%s::%s][cite]]" id page)))
                   ((symbol-function 'gnosis-library-backlinks)
                    (lambda (_id) (list :nodes '("n1" "n2") :themata nil)))
                   ((symbol-function 'gnosis-library-add) #'gnosis-test-library-ui--add)
                   ((symbol-function 'gnosis-library-relocate) #'gnosis-test-library-ui--relocate))
           (save-window-excursion
             (gnosis-library)
             (with-current-buffer gnosis-library-ui-buffer-name
               ,@body)))
       (when-let* ((buffer (get-buffer gnosis-library-ui-buffer-name))) (kill-buffer buffer))
       (delete-directory gnosis-test-library-ui--dir t))))

(defun gnosis-test-library-ui--books ()
  "Three sources over two courses."
  (list (gnosis-test-library-ui--src "a" "Anatomy" :author "Gray" :year 1858 :tags '("anatomy" "exam"))
        (gnosis-test-library-ui--src "p" "Physiology" :author "Guyton" :tags '("physiology"))
        (gnosis-test-library-ui--src "h" "Histology  \n " :edition "3rd" :tags '("anatomy"))))

(defun gnosis-test-library-ui--goto (id)
  "Point on the row ID, or fail."
  (should (romacs-list-goto id)))

(defun gnosis-test-library-ui--lines ()
  "The buffer's lines."
  (split-string (buffer-string) "\n"))

(defun gnosis-test-library-ui--last (kind)
  "The latest call of KIND made to the fakes."
  (assq kind gnosis-test-library-ui--calls))

(defun gnosis-test-library-ui--key (command)
  "The key the library shows for COMMAND."
  (key-description (romacs-key-hint-key command)))

;;; Tests

(ert-deftest gnosis-test-library-ui-empty-state ()
  "An empty library says how to add a document, naming the live key."
  (gnosis-test-library-ui--with nil
    (should (derived-mode-p 'gnosis-library-ui-mode))
    (should (string-search "Your library is empty." (buffer-string)))
    (should (string-search (concat (gnosis-test-library-ui--key 'gnosis-library-ui-add) " add a document")
                           (buffer-string)))
    (should (string-search "Library" (gnosis-library-ui--header)))
    (should-not (string-search "0 sources" (gnosis-library-ui--header)))
    (should (string-search (concat (gnosis-test-library-ui--key 'gnosis-library-ui-back) " quit")
                           (buffer-string)))
    (should-not (romacs-list-row))))

(ert-deftest gnosis-test-library-ui-sources-batch-statuses ()
  "Sources list by title with their statuses, read once in a batch."
  (gnosis-test-library-ui--with (gnosis-test-library-ui--books)
    (setq gnosis-test-library-ui--statuses '(("p" . pending) ("h" . failed))
          gnosis-test-library-ui--calls nil)
    (gnosis-library-ui--draw 120)
    (should (equal '((statuses 3)) gnosis-test-library-ui--calls))
    (should-not (gnosis-test-library-ui--last 'status))
    (let ((text (buffer-string)))
      (should (< (string-search "Anatomy" text) (string-search "Histology" text)
                 (string-search "Physiology" text)))
      (should (string-search "indexing…" text))
      (should (string-search (concat "unreadable · " (gnosis-test-library-ui--key 'gnosis-library-ui-index-source)
                                     " retry")
                             text))
      (should-not (string-search "No text layer" text))
      (should (string-search "anatomy · exam" text))
      (should (string-search "3rd ed." text)))
    (goto-char (point-min))
    (search-forward "unreadable")
    (should (equal "No text layer" (get-text-property (match-beginning 0) 'help-echo)))
    (should (gnosis-library-ui--live-p (list (list :status 'pending))))
    (should (string-search "3 sources · 1 searchable · 1 indexing · 1 unreadable" (gnosis-library-ui--header)))))

(ert-deftest gnosis-test-library-ui-course-filter-scopes-search ()
  "A course filter narrows the rows, tags added documents and scopes search."
  (gnosis-test-library-ui--with (gnosis-test-library-ui--books)
    (gnosis-library-ui-filter-tag "anatomy")
    (should-not (string-search "Physiology" (buffer-string)))
    (should (string-search "anatomy" (gnosis-library-ui--header)))
    (should (string-search "2 of 3 sources" (gnosis-library-ui--header)))
    (gnosis-library-ui-search "brachial plexus")
    (should (equal '(search "brachial plexus" ("a" "h") 200) (gnosis-test-library-ui--last 'search)))
    (gnosis-library-ui-back)
    (gnosis-library-ui-filter-tag "")
    (should (string-search "Physiology" (buffer-string)))
    (gnosis-library-ui-search "x")
    (should (equal '(search "x" nil 200) (gnosis-test-library-ui--last 'search)))))

(ert-deftest gnosis-test-library-ui-empty-filter-never-searches-all ()
  "A filter matching no source refuses to search rather than search all."
  (gnosis-test-library-ui--with (gnosis-test-library-ui--books)
    (setq gnosis-library-ui--filter "zzz")
    (gnosis-library-ui--redraw)
    (should (string-search "No source matches this filter." (buffer-string)))
    (setq gnosis-test-library-ui--calls nil)
    (should-error (gnosis-library-ui-search "x") :type 'user-error)
    (should-not (assq 'search gnosis-test-library-ui--calls))))

(ert-deftest gnosis-test-library-ui-search-hits ()
  "Hits group by source, show printed labels, and open and cite physical pages."
  (gnosis-test-library-ui--with (gnosis-test-library-ui--books)
    (setq gnosis-test-library-ui--hits
          (list (list :id "p" :page 14 :label "xii" :snippet "Heart\n\nthe cardiac\n  cycle begins")
                (list :id "a" :page 3 :label nil :snippet "cardiac cycle")
                (list :id "p" :page 14 :label "xii" :snippet "cardiac cycle again")))
    (gnosis-test-library-ui--goto "a")
    (gnosis-library-ui-search "cardiac cycle")
    (should (equal '(hit "p" 14 0) (plist-get (romacs-list-row) :id)))
    (let ((text (buffer-string)))
      (should (< (string-search "Physiology  2 pages" text) (string-search "Anatomy  1 page" text)))
      (should (string-search "p. xii" text))
      (should (string-search "Heart · the cardiac cycle begins" text)))
    (should (string-search "2 sources" (gnosis-library-ui--header)))
    (gnosis-test-library-ui--goto '(hit "p" 14 1))
    (let ((line (buffer-substring (point) (line-end-position))))
      (should (memq 'gnosis-library-ui-match
                    (ensure-list (get-text-property (string-search "cardiac" line) 'face line)))))
    (should (eq 'unspecified (face-attribute 'gnosis-library-ui-match :background nil t)))
    (gnosis-library-ui-open)
    (should (equal '(open "p" 14) (gnosis-test-library-ui--last 'open)))
    (gnosis-library-ui-copy-citation)
    (should (equal "[[gnosis-cite:p::14][cite]]" (car kill-ring)))
    (gnosis-test-library-ui--goto '(group "a"))
    (gnosis-library-ui-open)
    (should (equal '(open "a" 3) (gnosis-test-library-ui--last 'open)))
    (gnosis-library-ui-copy-citation)
    (should (equal "[[gnosis-cite:a::3][cite]]" (car kill-ring)))
    (gnosis-library-ui-back)
    (should (eq 'source (plist-get (romacs-list-row) :kind)))
    (should (equal "a" (plist-get (romacs-list-row) :id)))))

(ert-deftest gnosis-test-library-ui-no-hits ()
  "A search finding nothing says so and names the way back."
  (gnosis-test-library-ui--with (gnosis-test-library-ui--books)
    (gnosis-library-ui-search "nothing here")
    (should (string-search "No indexed page mentions “nothing here”." (buffer-string)))
    (should (string-search (gnosis-test-library-ui--key 'gnosis-library-ui-back) (buffer-string)))))

(ert-deftest gnosis-test-library-ui-source-citation-and-page ()
  "A source row cites the whole source, opens at a chosen page, searches alone."
  (gnosis-test-library-ui--with (gnosis-test-library-ui--books)
    (gnosis-test-library-ui--goto "p")
    (gnosis-library-ui-copy-citation)
    (should (equal "[[gnosis-cite:p::nil][cite]]" (car kill-ring)))
    (gnosis-library-ui-open-page 42)
    (should (equal '(open "p" 42) (gnosis-test-library-ui--last 'open)))
    (gnosis-library-ui-search-source "renal")
    (should (equal '(search "renal" ("p") 200) (gnosis-test-library-ui--last 'search)))))

(ert-deftest gnosis-test-library-ui-add-indexes-and-lands ()
  "Adding catalogs the file under the course shown, indexes it, lands on it."
  (gnosis-test-library-ui--with (gnosis-test-library-ui--books)
    (gnosis-library-ui-filter-tag "exam")
    (let ((file (expand-file-name "new.pdf" gnosis-test-library-ui--dir)))
      (gnosis-library-ui-add file)
      (should (member (list 'add file '(:tags ("exam"))) gnosis-test-library-ui--calls))
      (should (member '(index "new") gnosis-test-library-ui--calls))
      (should (equal "new" (plist-get (romacs-list-row) :id)))
      (should (string-search "indexing…" (buffer-substring (line-beginning-position) (line-end-position)))))))

(ert-deftest gnosis-test-library-ui-fills-selects-first ()
  "A list that was empty selects its first row once rows arrive."
  (gnosis-test-library-ui--with nil
    (should-not (romacs-list-row))
    (setq gnosis-test-library-ui--sources (gnosis-test-library-ui--books))
    (run-hook-with-args 'gnosis-library-index-hook "a")
    (should (equal "a" (plist-get (romacs-list-row) :id)))
    (should (= (point) (window-point (get-buffer-window (current-buffer)))))))

(ert-deftest gnosis-test-library-ui-unused-columns-dropped ()
  "A column no source uses is left out, its room the titles'."
  (gnosis-test-library-ui--with (list (gnosis-test-library-ui--src "x" (make-string 100 ?T)))
    (gnosis-library-ui--draw 114)
    (should (string-search (make-string 100 ?T) (buffer-string)))))

(ert-deftest gnosis-test-library-ui-edition ()
  "An edition gains \"ed.\" only when it does not already say so."
  (should (equal "3rd ed." (gnosis-library-ui--edition "3rd")))
  (should (equal "41st ed." (gnosis-library-ui--edition "41st ed.")))
  (should (equal "2nd Edition" (gnosis-library-ui--edition "2nd  Edition")))
  (should (equal "5 ed." (gnosis-library-ui--edition 5))))

(ert-deftest gnosis-test-library-ui-title-spills-into-blanks ()
  "A title takes the room of empty cells after it; later columns stay put."
  (gnosis-test-library-ui--with
      (list (gnosis-test-library-ui--src "x" (concat "Long" (make-string 70 ?T)) :tags '("xtag"))
            (gnosis-test-library-ui--src "y" "Short" :author "Ann" :tags '("ytag")))
    (gnosis-library-ui--draw 114)
    (let ((column (lambda (text)
                    (goto-char (point-min))
                    (search-forward text)
                    (string-width (buffer-substring (line-beginning-position) (match-beginning 0))))))
      (should (= (funcall column "xtag") (funcall column "ytag")))
      (should (> (funcall column "xtag") (funcall column "Ann")))
      (should (string-search (concat "Long" (make-string 70 ?T)) (buffer-string))))))

(defun gnosis-test-library-ui--column (text)
  "The display column TEXT starts at on its line."
  (goto-char (point-min))
  (search-forward text)
  (string-width (buffer-substring (line-beginning-position) (match-beginning 0))))

(ert-deftest gnosis-test-library-ui-columns-hold-while-indexing ()
  "Titles, notes and tags keep their columns as indexing starts and ends;
the title follows a stretch, never the mark's drawn width."
  (gnosis-test-library-ui--with (gnosis-test-library-ui--books)
    (setq gnosis-test-library-ui--statuses '(("p" . pending) ("h" . failed)))
    (gnosis-library-ui--draw 114)
    (let ((tags (gnosis-test-library-ui--column "physiology"))
          (slot (gnosis-test-library-ui--column "Gray")))
      (should (= slot (gnosis-test-library-ui--column "indexing…")))
      (should (= slot (gnosis-test-library-ui--column "unreadable")))
      (dolist (title '("Anatomy" "Physiology" "Histology"))
        (gnosis-test-library-ui--column title)
        (should (equal '(space :align-to 5) (get-text-property (+ 2 (line-beginning-position)) 'display))))
      (setq gnosis-test-library-ui--statuses nil)
      (gnosis-library-ui--draw 114)
      (should (= tags (gnosis-test-library-ui--column "physiology")))
      (should (= slot (gnosis-test-library-ui--column "Guyton"))))))

(ert-deftest gnosis-test-library-ui-progress ()
  (cl-letf (((symbol-function 'gnosis-library-index-progress) (lambda (_id) '(128 600))))
    (let ((row '(:id "x" :kind source :status pending :note "indexing…")))
      (should (string-search "indexing 128/600" (gnosis-library-ui--line row 114)))
      (should (text-property-not-all 0 114 'romacs-list-live nil (gnosis-library-ui--line row 114))))))

(ert-deftest gnosis-test-library-ui-empty-highlights-nothing ()
  "An empty list highlights no line; once it fills, its row is highlighted."
  (gnosis-test-library-ui--with nil
    (should-not (bound-and-true-p hl-line-mode))
    (setq gnosis-test-library-ui--sources (gnosis-test-library-ui--books))
    (gnosis-library-ui--redraw)
    (should hl-line-mode)
    (setq gnosis-test-library-ui--sources nil)
    (gnosis-library-ui--redraw)
    (should-not hl-line-mode)))

(ert-deftest gnosis-test-library-ui-index-hook-redraws ()
  "A finished indexing job redraws the shown library."
  (gnosis-test-library-ui--with (gnosis-test-library-ui--books)
    (gnosis-test-library-ui--goto "p")
    (gnosis-library-ui-index-source)
    (should (string-search "indexing…" (buffer-string)))
    (setf (alist-get "p" gnosis-test-library-ui--statuses nil nil #'equal) 'ready)
    (run-hook-with-args 'gnosis-library-index-hook "p")
    (should-not (string-search "indexing…" (buffer-string)))
    (should (equal "p" (plist-get (romacs-list-row) :id)))))

(ert-deftest gnosis-test-library-ui-index-hook-reruns-search ()
  "A finished indexing job runs the shown search again, its hits fresh."
  (gnosis-test-library-ui--with (gnosis-test-library-ui--books)
    (setq gnosis-test-library-ui--hits (list (list :id "a" :page 3 :snippet "old recall text")))
    (gnosis-library-ui-search "recall")
    (should (string-search "old recall text" (buffer-string)))
    (setq gnosis-test-library-ui--hits (list (list :id "a" :page 3 :snippet "old recall text")
                                             (list :id "p" :page 9 :snippet "new recall text")))
    (run-hook-with-args 'gnosis-library-index-hook "p")
    (should (string-search "new recall text" (buffer-string)))
    (should (equal '(hit "a" 3 0) (plist-get (romacs-list-row) :id)))
    (should (string-search "2 sources" (gnosis-library-ui--header)))))

(ert-deftest gnosis-test-library-ui-stale-hit-refused ()
  "A hit whose source changed since the search neither opens nor cites;
the search runs again instead."
  (gnosis-test-library-ui--with (gnosis-test-library-ui--books)
    (setq gnosis-test-library-ui--hits (list (list :id "p" :page 9 :snippet "recall")))
    (gnosis-library-ui-search "recall")
    (setf (alist-get "p" gnosis-test-library-ui--statuses nil nil #'equal) 'stale
          gnosis-test-library-ui--hits nil
          gnosis-test-library-ui--calls nil)
    (should-error (gnosis-library-ui-open) :type 'user-error)
    (should-error (gnosis-library-ui-copy-citation) :type 'user-error)
    (should-not (gnosis-test-library-ui--last 'open))
    (should-not kill-ring)
    (should (gnosis-test-library-ui--last 'search))
    (should (string-search "No indexed page mentions" (buffer-string)))))

(ert-deftest gnosis-test-library-ui-titles-align ()
  "Every source's title starts in the same column, narrow or wide."
  (gnosis-test-library-ui--with (gnosis-test-library-ui--books)
    (setq gnosis-test-library-ui--statuses '(("p" . pending) ("h" . failed)))
    (dolist (width '(40 60 114))
      (gnosis-library-ui--draw width)
      (let ((columns nil))
        (dolist (title '("Anatomy" "Physiology" "Histology"))
          (goto-char (point-min))
          (search-forward title)
          (push (string-width (buffer-substring (line-beginning-position) (match-beginning 0))) columns))
        (should (= 1 (length (delete-dups columns))))))))

(ert-deftest gnosis-test-library-ui-missing-relocate ()
  "A missing document refuses to open and names relocation, which reindexes."
  (gnosis-test-library-ui--with (gnosis-test-library-ui--books)
    (gnosis-test-library-ui--goto "a")
    (delete-file (plist-get (gnosis-test-library-ui--find "a") :file))
    (let ((err (should-error (gnosis-library-ui-open) :type 'user-error)))
      (should (string-search (gnosis-test-library-ui--key 'gnosis-library-ui-relocate) (cadr err))))
    (let ((file (expand-file-name "moved.pdf" gnosis-test-library-ui--dir)))
      (with-temp-file file (insert "%PDF"))
      (gnosis-library-ui-relocate file)
      (should (member (list 'relocate "a" file) gnosis-test-library-ui--calls))
      (should (member '(index "a") gnosis-test-library-ui--calls)))))

(ert-deftest gnosis-test-library-ui-backlinks ()
  "Cited-by shows the citing notes through the dashboard, or says none do."
  (gnosis-test-library-ui--with (gnosis-test-library-ui--books)
    (gnosis-test-library-ui--goto "a")
    (let (shown)
      (cl-letf (((symbol-function 'gnosis-dashboard-output-nodes) (lambda (ids) (setq shown ids)))
                ((symbol-function 'gnosis-dashboard-output-themata) (lambda (ids) (setq shown ids))))
        (gnosis-library-ui-show-notes)
        (should (equal '("n1" "n2") shown))
        (setq shown 'none)
        (gnosis-library-ui-show-themata)
        (should (eq 'none shown))))))

(ert-deftest gnosis-test-library-ui-removed-source-refused ()
  "A source removed since the draw neither opens nor cites, by name, and
leaves the list."
  (gnosis-test-library-ui--with (gnosis-test-library-ui--books)
    (setq gnosis-test-library-ui--hits (list (list :id "p" :page 9 :snippet "recall")))
    (gnosis-library-ui-search "recall")
    (setq gnosis-test-library-ui--sources
          (seq-remove (lambda (s) (equal (plist-get s :id) "p")) gnosis-test-library-ui--sources)
          gnosis-test-library-ui--hits nil)
    (let ((err (should-error (gnosis-library-ui-copy-citation) :type 'user-error)))
      (should (string-search "Physiology is no longer in the library" (cadr err))))
    (should-not kill-ring)
    (gnosis-library-ui-back)
    (gnosis-library-ui--draw 80)
    (should-not (string-search "Physiology" (buffer-string)))
    (gnosis-test-library-ui--goto "h")
    (setq gnosis-test-library-ui--sources
          (seq-remove (lambda (s) (equal (plist-get s :id) "h")) gnosis-test-library-ui--sources))
    (let ((err (should-error (gnosis-library-ui-open) :type 'user-error)))
      (should (string-search "Histology is no longer" (cadr err))))
    (should-not (gnosis-test-library-ui--last 'open))
    (should-not (string-search "Histology" (buffer-string)))))

(ert-deftest gnosis-test-library-ui-backlinks-dashboard ()
  "Cited-by shows the citing notes and themata in the real dashboard, again
and again from the library."
  (gnosis-test-with-db
    (gnosis--insert-into 'nodes '(["n1" "n1.org" "Cardiac notes" "1" nil nil nil]))
    (let ((thema (gnosis-test--add-basic-thema "Which phase fills?" "diastole"))
          (gnosis-dashboard-buffer-name " *gnosis-library-cited*"))
      (unwind-protect
          (gnosis-test-library-ui--with (gnosis-test-library-ui--books)
            (cl-letf (((symbol-function 'gnosis-library-backlinks)
                       (lambda (_id) (list :nodes '("n1") :themata (list thema)))))
              (dotimes (_ 2)
                (with-current-buffer gnosis-library-ui-buffer-name
                  (gnosis-test-library-ui--goto "a")
                  (gnosis-library-ui-show-notes))
                (with-current-buffer gnosis-dashboard-buffer-name
                  (should (derived-mode-p 'gnosis-dashboard-nodes-mode))
                  (should (equal '("n1") gnosis-dashboard-nodes-current-ids)))
                (with-current-buffer gnosis-library-ui-buffer-name
                  (gnosis-library-ui-show-themata))
                (with-current-buffer gnosis-dashboard-buffer-name
                  (should (derived-mode-p 'gnosis-dashboard-themata-mode))
                  (should (equal (list thema) gnosis-dashboard-themata-current-ids))))))
        (when-let* ((buffer (get-buffer gnosis-dashboard-buffer-name)))
          (with-current-buffer buffer (gnosis-dashboard--cancel-load))
          (kill-buffer buffer))))))

(ert-deftest gnosis-test-library-ui-visit-note ()
  "The source note opens at the source's entry."
  (gnosis-test-library-ui--with (gnosis-test-library-ui--books)
    (gnosis-test-library-ui--goto "h")
    (let ((note (plist-get (gnosis-test-library-ui--find "h") :node-file)))
      (with-temp-file note (insert "#+title: x\n* Histology\n:PROPERTIES:\n:ID: h\n:END:\n"))
      (save-window-excursion
        (gnosis-library-ui-visit-note)
        (unwind-protect
            (progn (should (equal note buffer-file-name))
                   (should (looking-at-p "\\* Histology")))
          (kill-buffer))))))

(ert-deftest gnosis-test-library-ui-fits-widths ()
  "No drawn line is wider than the list, sources, hits or empty, narrow or wide."
  (gnosis-test-library-ui--with (gnosis-test-library-ui--books)
    (setq gnosis-test-library-ui--hits
          (list (list :id "a" :page 1 :snippet (concat (make-string 80 ?x) " cardiac cycle " (make-string 80 ?y)))))
    (dolist (state '(sources hits empty))
      (pcase state
        ('hits (gnosis-library-ui-search "cardiac cycle"))
        ('empty (gnosis-library-ui-back) (setq gnosis-library-ui--filter "zzz")))
      (dolist (width '(40 80 120))
        (gnosis-library-ui--draw width)
        (dolist (line (gnosis-test-library-ui--lines))
          (should (<= (string-width line) width)))))))

(ert-deftest gnosis-test-library-ui-keys ()
  "Every command is bound in the mode, declared for it, and hinted by live key."
  (dolist (command '(gnosis-library-ui-open gnosis-library-ui-open-page gnosis-library-ui-copy-citation
                     gnosis-library-ui-search gnosis-library-ui-search-source gnosis-library-ui-filter-tag
                     gnosis-library-ui-filter gnosis-library-ui-add gnosis-library-ui-visit-note
                     gnosis-library-ui-index-source gnosis-library-ui-relocate gnosis-library-ui-show-notes
                     gnosis-library-ui-show-themata gnosis-library-ui-back gnosis-library-ui-menu))
    (should (where-is-internal command gnosis-library-ui-mode-map t))
    (should (equal '(gnosis-library-ui-mode) (command-modes command))))
  (gnosis-test-library-ui--with (gnosis-test-library-ui--books)
    (should (string-search (concat (gnosis-test-library-ui--key 'gnosis-library-ui-search) " search")
                           (buffer-string)))))

(ert-deftest gnosis-test-library-ui-dashboard-entry ()
  "The dashboard opens the library and hints at it by its live key."
  (should (eq 'gnosis-library (keymap-lookup gnosis-dashboard-mode-map "l")))
  (with-temp-buffer
    (funcall gnosis-dashboard-module-keys)
    (should (string-search "l library" (buffer-string)))))

(provide 'gnosis-test-library-ui)
;;; gnosis-test-library-ui.el ends here
