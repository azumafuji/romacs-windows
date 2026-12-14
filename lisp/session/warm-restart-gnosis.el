;;; warm-restart-gnosis.el --- Save and reactivate Gnosis views  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
;; Derived from warm-restart.el (a GNU Emacs package for the same hand-off
;; between two Emacs processes) by Thanos Apollo, version 0.4.1.

;;; Commentary:
;; Record enough information to reopen a Gnosis view against its database
;; when the new session activates it.

;;; Code:

(require 'desktop)
(require 'warm-restart-image)

(declare-function gnosis--ensure-db "gnosis-db" ())
(declare-function gnosis-sqlite-close "gnosis-sqlite" (db))
(declare-function gnosis-agent--release "gnosis-agent" (record))
(declare-function gnosis-dashboard-mode "gnosis-dashboard" ())
(declare-function gnosis-dashboard--cancel-load "gnosis-dashboard-core" (&optional keep-generation))
(declare-function gnosis-dashboard--load-stats "gnosis-dashboard" (buffer marker generation))
(declare-function gnosis-insert-separator "gnosis" ())
(declare-function gnosis-center-string "gnosis" (str))
(declare-function gnosis-exam-mode "gnosis-exam" ())
(declare-function gnosis-exam-refresh "gnosis-exam" ())
(declare-function gnosis-inbox--live-p "gnosis-inbox" (&optional occurrence))
(declare-function gnosis-inbox--restore-buffer "gnosis-inbox" (buffer &optional file current db-path))

(defvar gnosis-dir)
(defvar gnosis-db)
(defvar gnosis-sqlite--transaction-dbs)
(defvar gnosis-agent--launches)
(defvar gnosis-dashboard--buffer-owner)
(defvar gnosis-dashboard--timer)
(defvar gnosis-dashboard--history)
(defvar gnosis-dashboard--database)
(defvar gnosis-dashboard--load-generation)
(defvar gnosis-dashboard-modules)
(defvar gnosis-dashboard-timer-delay)
(defvar gnosis-exam--retired)
(defvar gnosis-inbox--file)
(defvar gnosis-inbox--db-path)
(defvar gnosis-inbox--current)

(defconst warm-restart--gnosis-view-modes
  '((gnosis-dashboard-mode . dashboard)
    (gnosis-dashboard-themata-mode . dashboard)
    (gnosis-dashboard-tags-mode . dashboard)
    (gnosis-dashboard-nodes-mode . dashboard)
    (gnosis-dashboard-weak-mode . dashboard)
    (gnosis-exam-mode . exam)
    (gnosis-inbox-mode . inbox))
  "Gnosis view major modes restored passively across a warm restart.
Active review encounters (`gnosis-mode') are never snapshotted; they
remain persisted in SQLite `study_session' for `gnosis-review-resume'.")

(defvar-local warm-restart--gnosis-placeholder nil
  "Unique token marking a buffer created as a passive Gnosis restore placeholder.
Verified before deferred activation replaces the placeholder's contents.")

(defun warm-restart--gnosis-retire-placeholder ()
  "Drop Gnosis placeholder ownership when this buffer acquires a visited file."
  (setq-local warm-restart--gnosis-placeholder nil))

(defun warm-restart--gnosis-canonical-db-path (path)
  "Return canonical database path string for PATH, or nil."
  (when (stringp path)
    (or (ignore-errors (file-truename path)) (expand-file-name path))))

(defun warm-restart--gnosis-view-descriptor ()
  "Return a portable descriptor for the current Gnosis view buffer, or nil.
Never opens or queries `gnosis-db' and ignores retired or file-visiting
buffers as well as active review encounters."
  (unless buffer-file-name
    (pcase (cdr (assq major-mode warm-restart--gnosis-view-modes))
      ('dashboard
       (when (eq (bound-and-true-p gnosis-dashboard--buffer-owner) 'dashboard)
         (list :view 'dashboard)))
      ('exam
       (unless (bound-and-true-p gnosis-exam--retired)
         (list :view 'exam)))
      ('inbox
       (when (and (fboundp 'gnosis-inbox--live-p) (gnosis-inbox--live-p))
         (let ((db-path (or (bound-and-true-p gnosis-inbox--db-path)
                            (when (stringp (bound-and-true-p gnosis-dir))
                              (expand-file-name "gnosis.db" gnosis-dir)))))
           (list :view 'inbox
                 :file (bound-and-true-p gnosis-inbox--file)
                 :current (bound-and-true-p gnosis-inbox--current)
                 :db-path (warm-restart--gnosis-canonical-db-path db-path))))))))

(defun warm-restart--gnosis-close-db ()
  "Close `gnosis-db' cleanly on exit to release SQLite and WAL locks.
Runs from `kill-emacs-hook' (after a warm-restart successor has spawned,
or on normal exit) so an aborted or failed restart never closes the live
database or revokes pending launches.  `gnosis--ensure-db' reopens lazily."
  (when (and (boundp 'gnosis-db) gnosis-db
             (not (and (boundp 'gnosis-sqlite--transaction-dbs)
                       (memq gnosis-db gnosis-sqlite--transaction-dbs))))
    (when (and (boundp 'gnosis-agent--launches) (fboundp 'gnosis-agent--release))
      (dolist (record (copy-sequence gnosis-agent--launches))
        (when (eq (plist-get record :db) gnosis-db)
          (gnosis-agent--release record))))
    (when (fboundp 'gnosis-dashboard--cancel-load)
      (dolist (buffer (buffer-list))
        (with-current-buffer buffer
          (when (and (boundp 'gnosis-dashboard--timer) (timerp gnosis-dashboard--timer))
            (gnosis-dashboard--cancel-load)))))
    (let ((db gnosis-db))
      (setq gnosis-db nil)
      (ignore-errors
        (if (fboundp 'gnosis-sqlite-close)
            (gnosis-sqlite-close db)
          (sqlite-close db))))))

(defun warm-restart--gnosis-activate-dashboard (buffer)
  "Passively restore a Gnosis dashboard view in BUFFER without stealing focus."
  (require 'gnosis-dashboard)
  (with-current-buffer buffer
    (let ((inhibit-read-only t)
          (db (gnosis--ensure-db)))
      (erase-buffer)
      (gnosis-dashboard-mode)
      (setq gnosis-dashboard--history nil
            gnosis-dashboard--database db)
      (funcall (symbol-value (car gnosis-dashboard-modules)))
      (gnosis-insert-separator)
      (let ((stats-start (point-marker))
            (gen gnosis-dashboard--load-generation))
        (insert (gnosis-center-string "Loading statistics..."))
        (goto-char (point-min))
        (setq gnosis-dashboard--timer
              (run-with-timer gnosis-dashboard-timer-delay nil
                              #'gnosis-dashboard--load-stats
                              buffer stats-start gen))))))

(defun warm-restart--gnosis-activate-view (buffer misc token)
  "Re-populate restored Gnosis BUFFER described by MISC if TOKEN still owns it."
  (when (and (buffer-live-p buffer)
             (not (buffer-file-name buffer))
             (eq (buffer-local-value 'warm-restart--gnosis-placeholder buffer) token))
    (with-current-buffer buffer
      (setq-local warm-restart--gnosis-placeholder nil))
    (pcase (plist-get misc :view)
      ('dashboard (warm-restart--gnosis-activate-dashboard buffer))
      ('exam
       (require 'gnosis-exam)
       (with-current-buffer buffer
         (gnosis-exam-mode)
         (gnosis-exam-refresh)))
      ('inbox
       (require 'gnosis-inbox)
       (gnosis-inbox--restore-buffer buffer
                                     (plist-get misc :file)
                                     (plist-get misc :current)
                                     (plist-get misc :db-path))))))

(defun warm-restart--gnosis-restore-view (_file name misc)
  "Restore Gnosis view buffer NAME from MISC, deferring DB work when passive.
If NAME already exists and is not a non-file Gnosis warm-restart
placeholder, allocate a fresh unique buffer instead of overwriting it."
  (let* ((existing (get-buffer name))
         (buffer (if (and existing
                          (not (buffer-file-name existing))
                          (buffer-local-value 'warm-restart--gnosis-placeholder existing))
                     existing
                   (generate-new-buffer name)))
         (token (list 'warm-restart-gnosis-placeholder))
         (activate (lambda () (warm-restart--gnosis-activate-view buffer misc token))))
    (with-current-buffer buffer
      (let ((inhibit-read-only t))
        (erase-buffer)
        (insert "Restoring Gnosis view...\n"))
      (setq buffer-read-only t
            warm-restart--gnosis-placeholder token)
      (add-hook 'after-set-visited-file-name-hook
                #'warm-restart--gnosis-retire-placeholder nil t))
    (if (bound-and-true-p warm-restart-passive)
        (setq warm-restart-activate-functions
              (append warm-restart-activate-functions (list activate)))
      (funcall activate))
    buffer))

(dolist (entry warm-restart--gnosis-view-modes)
  (unless (assq (car entry) desktop-buffer-mode-handlers)
    (push (cons (car entry) #'warm-restart--gnosis-restore-view) desktop-buffer-mode-handlers)))

(add-hook 'kill-emacs-hook #'warm-restart--gnosis-close-db)

(provide 'warm-restart-gnosis)
;;; warm-restart-gnosis.el ends here
