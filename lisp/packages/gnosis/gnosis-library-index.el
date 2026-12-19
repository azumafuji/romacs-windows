;;; gnosis-library-index.el --- Search the pages of Gnosis sources -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'gnosis-library-worker)
(require 'gnosis-library)
(require 'xdg)

(defcustom gnosis-library-index-directory
  (expand-file-name "gnosis/library" (xdg-cache-home))
  "Directory for rebuildable search indexes containing extracted page text."
  :type 'directory :group 'gnosis)

(cl-defstruct gnosis-library--job future request progress)

(defvar gnosis-library--jobs (make-hash-table :test #'equal))
(defvar gnosis-library-index-hook nil
  "Functions called with the source ID when a library job finishes.")

(defun gnosis-library--index-file ()
  (expand-file-name (concat (secure-hash 'sha256 (directory-file-name (file-truename gnosis-nodes-dir))) ".sqlite")
                    gnosis-library-index-directory))

(defun gnosis-library--stamp (file)
  (and file (gnosis-library--file-stamp (file-truename file))))

(defun gnosis-library--spawn (cache id file stamp)
  (isolate-spawn 'gnosis-library--build cache id (file-truename file) stamp
                 :require '(gnosis-library-worker) :name "Gnosis library"))

(defun gnosis-library--progress (sender message)
  (when (eq (car-safe message) 'gnosis-library-progress)
    (let ((job (gethash (nth 1 message) gnosis-library--jobs)))
      (when (and (gnosis-library--job-p job)
                 (eq sender (isolate-future-isolate (gnosis-library--job-future job))))
        (setf (gnosis-library--job-progress job) (nthcdr 2 message))))))

(add-hook 'isolate-message-functions #'gnosis-library--progress)

(defun gnosis-library-index-progress (id)
  "Return (PAGES-DONE TOTAL) for source ID while indexing, when known."
  (let ((job (gethash (cons (gnosis-library--index-file) id) gnosis-library--jobs)))
    (when (gnosis-library--job-p job) (gnosis-library--job-progress job))))

(defun gnosis-library--finish (key stamp future)
  (let ((request (gnosis-library--job-request (gethash key gnosis-library--jobs))))
    (remhash key gnosis-library--jobs)
    (condition-case err
        (if (equal stamp (cdr request))
            (isolate-await future)
          (gnosis-library--start key request))
      (error (puthash key (cons (cdr request) (error-message-string err)) gnosis-library--jobs)))
    (run-hook-with-args 'gnosis-library-index-hook (cdr key))))

(defun gnosis-library--start (key request)
  (let* ((stamp (cdr request))
         (future (gnosis-library--spawn (car key) (cdr key) (car request) stamp)))
    (puthash key (make-gnosis-library--job :future future :request request) gnosis-library--jobs)
    (isolate-on-done future (lambda (done) (gnosis-library--finish key stamp done)))))

(defun gnosis-library-index (id)
  "Queue extraction of source ID and return the active worker's future.
Repeated requests share a job.  If the document changes, the latest
request runs after the active job so an old index cannot overwrite it."
  (let* ((cache (gnosis-library--index-file))
         (key (cons cache id))
         (job (gethash key gnosis-library--jobs))
         (file (plist-get (gnosis-library-source id) :file))
         (stamp (gnosis-library--stamp file)))
    (unless stamp (user-error "Missing library source %s" id))
    (if (gnosis-library--job-p job)
        (progn
          (setf (gnosis-library--job-request job) (cons file stamp))
          (gnosis-library--job-future job))
      (make-directory (file-name-directory cache) t)
      (gnosis-library--start key (cons file stamp)))))

(defun gnosis-library--read (cache sql args)
  (when (file-exists-p cache)
    (let ((db (or (sqlite-open cache) (error "Cannot open library index %s" cache))))
      (unwind-protect
          (progn
            (sqlite-execute db "PRAGMA busy_timeout=100")
            (when (sqlite-select db "SELECT 1 FROM sqlite_master WHERE name='books'")
              (sqlite-select db sql args)))
        (sqlite-close db)))))

(defun gnosis-library--indexed-stamp (cache id)
  (caar (gnosis-library--read cache "SELECT stamp FROM books WHERE id=?" (vector id))))

(defun gnosis-library-index-error (id)
  "Return the last indexing error for source ID, if any."
  (let ((job (gethash (cons (gnosis-library--index-file) id) gnosis-library--jobs)))
    (when (and (consp job)
               (equal (car job) (gnosis-library--stamp (plist-get (gnosis-library-source id) :file))))
      (cdr job))))

(defun gnosis-library--status (stamp job old)
  (cond ((null stamp) 'missing)
        ((gnosis-library--job-p job) 'pending)
        ((equal stamp (car-safe job)) 'failed)
        ((null old) 'unindexed)
        ((equal stamp old) 'ready)
        (t 'stale)))

(defun gnosis-library-index-statuses (sources)
  "Return a table mapping the IDs in SOURCES to their index statuses."
  (let ((cache (gnosis-library--index-file))
        (stamps (make-hash-table :test #'equal))
        (states (make-hash-table :test #'equal)))
    (dolist (row (gnosis-library--read cache "SELECT id, stamp FROM books" nil))
      (puthash (car row) (cadr row) stamps))
    (dolist (source sources states)
      (let* ((id (plist-get source :id))
             (stamp (gnosis-library--stamp (plist-get source :file)))
             (job (gethash (cons cache id) gnosis-library--jobs)))
        (puthash id (gnosis-library--status stamp job (gethash id stamps)) states)))))

(defun gnosis-library-index-status (id)
  "Return missing, pending, failed, unindexed, stale or ready for source ID."
  (let ((file (plist-get (gnosis-library-source id) :file))
        (cache (gnosis-library--index-file)))
    (gnosis-library--status (and file (gnosis-library--stamp file))
                            (gethash (cons cache id) gnosis-library--jobs)
                            (gnosis-library--indexed-stamp cache id))))

(defun gnosis-library--hits (cache text sources limit)
  (when sources
    (let ((phrase (concat "\"" (string-replace "\"" "\"\"" text) "\"")))
      (cl-loop for (id page label snippet) in
               (gnosis-library--read
                cache "SELECT book,page,label,snippet(pages,0,'','','…',24)
                  FROM pages JOIN books ON book=books.id
                  WHERE (books.id,books.stamp) IN
                    (SELECT json_extract(value,'$[0]'),json_extract(value,'$[1]') FROM json_each(?))
                    AND pages MATCH ? ORDER BY rank LIMIT ?"
                (vector (json-serialize (vconcat sources)) phrase limit))
               collect (list :id id :page page :label label :snippet snippet)))))

(defun gnosis-library-search (text &optional ids limit)
  "Find the phrase TEXT in current indexed sources, restricted to IDS if given.
Return up to LIMIT (default 30) ranked hits with ID, physical page, label
and snippet.  Removed and changed sources are excluded."
  (when (string-blank-p text) (user-error "Enter a search phrase"))
  (unless (or (null limit) (natnump limit)) (user-error "Invalid result limit"))
  (let* ((allowed (gnosis-nodes--id-set ids))
         (sources (cl-loop for source in (gnosis-library-sources)
                           for id = (plist-get source :id)
                           for stamp = (and (or (null ids) (if allowed (gethash id allowed) (member id ids)))
                                            (gnosis-library--stamp (plist-get source :file)))
                           when stamp collect (vector id stamp))))
    (gnosis-library--hits (gnosis-library--index-file) text sources (or limit 30))))

(provide 'gnosis-library-index)
;;; gnosis-library-index.el ends here
