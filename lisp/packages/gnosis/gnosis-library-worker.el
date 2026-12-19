;;; gnosis-library-worker.el --- Extract pages from Gnosis sources -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(declare-function romacs-document-query "prims/document.rs" (path password query))

(defun gnosis-library--file-stamp (file)
  (let ((attrs (and (file-regular-p file) (file-attributes file))))
    (and attrs (format "%s:%s:%s" (nth 7 attrs) (nth 5 attrs) file))))

(defun gnosis-library--extract (db file key)
  (let* ((pages (plist-get (romacs-document-query file nil '(info)) :pages))
         (labels (romacs-document-query file nil '(labels)))
         (step (max 1 (/ pages 20)))
         (page 1))
    (sqlite-execute db "CREATE TEMP TABLE extracted(page INTEGER PRIMARY KEY, label, body)")
    (while (<= page pages)
      (when (and (>= pages 10) (zerop (% (1- page) step)))
        (isolate-send 'parent (list 'gnosis-library-progress key (1- page) pages)))
      (let ((body (romacs-document-query file nil (list 'text page))))
        (sqlite-execute db "INSERT INTO extracted VALUES(?,?,?)"
                        (vector page (car labels) body)))
      (setq page (1+ page) labels (cdr labels)))
    pages))

(defun gnosis-library--publish (db id stamp)
  (sqlite-execute db "CREATE TABLE IF NOT EXISTS books(
    id TEXT PRIMARY KEY, stamp TEXT, first INTEGER, last INTEGER)")
  (sqlite-execute db "CREATE VIRTUAL TABLE IF NOT EXISTS pages USING fts5(
    body, label UNINDEXED, page UNINDEXED, book UNINDEXED)")
  (let ((range (car (sqlite-select db "SELECT first,last FROM books WHERE id=?" (vector id)))))
    (when range
      (sqlite-execute db "DELETE FROM pages WHERE rowid BETWEEN ? AND ?" range)))
  (let ((base (car (car (sqlite-select db "SELECT coalesce(max(rowid),0) FROM pages")))))
    (sqlite-execute db "INSERT INTO pages(rowid,body,label,page,book)
      SELECT ?+page,body,label,page,? FROM extracted" (vector base id))
    (sqlite-execute db "INSERT OR REPLACE INTO books
      SELECT ?,?,?+1,?+count(*) FROM extracted" (vector id stamp base base))))

(defun gnosis-library--build (cache id file stamp)
  (let ((db (or (sqlite-open cache) (error "Cannot open library index %s" cache))))
    (unwind-protect
        (progn
          (sqlite-execute db "PRAGMA busy_timeout=10000")
          (sqlite-select db "PRAGMA journal_mode=WAL")
          (let ((count (gnosis-library--extract db file (cons cache id))))
            (sqlite-execute db "BEGIN IMMEDIATE")
            (unless (equal stamp (gnosis-library--file-stamp file))
              (error "Document changed while indexing %s" file))
            (gnosis-library--publish db id stamp)
            (sqlite-execute db "COMMIT")
            count))
      (sqlite-close db))))

(provide 'gnosis-library-worker)
;;; gnosis-library-worker.el ends here
