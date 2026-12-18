;;; romacs-save.el --- Save a buffer by replacement -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:

;; A temporary output needs the visited name to select file handlers.
;; Only the rename installs those bytes.  A callback in either operation
;; can wait, edit the buffer, or even save it again.

;;; Code:

(defvar romacs--pending-visit nil
  "Temporary output and source buffer for a save by replacement.
When bound to (TEMP BUFFER), `write-region' records its visit and the
buffer modification tick as the tail of this list.  A nested save that
installed the same buffer records (installed VISIT FILE CODING) there.")

(defun romacs-save--modes (file)
  "Return the attributes to keep when FILE is replaced."
  (list (or (file-modes file) (logand ?\666 (default-file-modes)))
        (with-demoted-errors "Error getting extended attributes: %s"
          (file-extended-attributes file))
        file))

(defun romacs-save--stage (temp file)
  "Write this buffer to TEMP for FILE and return its visit, tick and coding."
  (let ((romacs--pending-visit (list temp (current-buffer)))
        (old-time (visited-file-modtime)))
    (unwind-protect
        (progn
          (clear-visited-file-modtime)
          (write-region nil nil temp nil file buffer-file-truename)
          (cons (cddr romacs--pending-visit) last-coding-system-used))
      (when (and (equal buffer-file-name file)
                 (or (null (cddr romacs--pending-visit))
                     (eql (caddr romacs--pending-visit) (romacs--file-visit-id))))
        (set-visited-file-modtime old-time)))))

(defun romacs-save--install (pending temp file)
  "Install TEMP at FILE if the PENDING write still owns this visit."
  (let* ((stamp (car pending))
         (target (if (and file-preserve-symlinks-on-save (file-symlink-p file))
                     (file-chase-links file)
                   file))
         (time (file-attribute-modification-time (file-attributes temp))))
    (unless (and stamp time (equal buffer-file-name file))
      (error "File changed during save of %s" file))
    (cond
     ((eql (car stamp) (romacs--file-visit-id))
      (rename-file temp target t)
      (unless (equal buffer-file-name file)
        (error "Buffer changed files during save of %s" file))
      (set-visited-file-modtime time)
      ;; A handler may still have the destination locked.  Recheck
      ;; after unlocking since the unlock can run arbitrary Lisp.
      (when (= (cdr stamp) (buffer-modified-tick)) (unlock-buffer))
      (unless (and (equal buffer-file-name file) (= (car stamp) (romacs--file-visit-id)))
        ;; A nested save can have marked newer text clean just before
        ;; the older rename replaced its output.
        (restore-buffer-modified-p t)
        (error "Buffer changed visits during save of %s" file))
      (when (= (cdr stamp) (buffer-modified-tick))
        (let ((inhibit-modification-hooks t))
          (set-buffer-modified-p nil)))
      (unless (or save-silently noninteractive) (message "Wrote %s" file))
      (setq last-coding-system-used (cdr pending)))
     ((and (eq (car stamp) 'installed)
           (equal (nth 2 stamp) file)
           (eql (cadr stamp) (romacs--file-visit-id))
           (not (buffer-modified-p))
           (verify-visited-file-modtime))
      (delete-file temp)
      (setq last-coding-system-used (nth 3 stamp)))
     (t
      ;; An indirect buffer can mark the shared text clean by visiting
      ;; a different file.  Its visit says nothing about FILE.
      (restore-buffer-modified-p t)
      (error "Buffer changed visits during save of %s" file)))
    (when (eq (cadr romacs--pending-visit) (current-buffer))
      (setcdr (cdr romacs--pending-visit)
              (if (eq (car stamp) 'installed)
                  stamp
                (list 'installed (car stamp) file (cdr pending)))))))

(defun romacs-save-by-rename (modes)
  "Replace the visited file and return MODES or the attributes to restore."
  (let* ((file (copy-sequence buffer-file-name))
         (temp (make-temp-file (concat file ".tmp"))))
    (unwind-protect
        (let* ((pending (romacs-save--stage temp file))
               (attributes (or modes (romacs-save--modes file))))
          (romacs-save--install pending temp file)
          attributes)
      ;; Keep the temporary file for recovery if installation failed.
      (when (and (buffer-modified-p) (equal buffer-file-name file))
        (with-demoted-errors "Cannot restore file lock: %s" (lock-buffer))))))

(provide 'romacs-save)
;;; romacs-save.el ends here
