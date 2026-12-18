;;; warm-restart-text.el --- Preserve edits across session restore  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; A mode can rewrite a buffer as it starts.  Keep the edits and undo
;; carried by the image across that setup.  An indirect view shares its
;; base buffer's current text, which may have changed since the restore.

;;; Code:

(require 'cl-lib)

(defun warm-restart--put-text (text unibyte)
  "Replace the current buffer's text with TEXT, recording no change."
  (let ((inhibit-read-only t) (inhibit-modification-hooks t) (buffer-undo-list t))
    (widen)
    (erase-buffer)
    (set-buffer-multibyte (not unibyte))
    (insert text)))

(defun warm-restart--put-properties (runs)
  "Put the property RUNS back, as changes neither undo nor hooks see."
  (let ((inhibit-read-only t) (inhibit-modification-hooks t) (buffer-undo-list t)
        (modified (buffer-modified-p)))
    (pcase-dolist (`(,prop ,beg ,end ,value) runs)
      (when (<= end (1+ (buffer-size))) (put-text-property beg end prop value)))
    (set-buffer-modified-p modified)))

(defun warm-restart--put-undo (record)
  "Install RECORD's undo when the text is the captured text; non-nil when
it was dropped instead."
  (if (equal (buffer-hash) (plist-get record :hash))
      (progn (setq buffer-undo-list (plist-get record :undo)) nil)
    (setq buffer-undo-list nil)
    t))

(defun warm-restart--carried-text (record blobs)
  "RECORD's carried text from BLOBS, or nil when the file holds it."
  (and (plist-get record :blob) (aref blobs (plist-get record :blob))))

(defun warm-restart--verify (records buffers)
  "Problems where a restored buffer's text or flag differs from RECORDS."
  (cl-loop for record in records
           for buffer = (gethash (plist-get record :id) buffers)
           when (and buffer (not (buffer-live-p buffer)))
           collect (list :buffer (plist-get record :name) :reason "buffer was killed during restore" :text t)
           when (and (buffer-live-p buffer) (plist-get record :blob))
           nconc (with-current-buffer buffer
                   (append (unless (equal (buffer-hash) (plist-get record :hash))
                             (list (list :buffer (buffer-name) :reason "text differs from the image" :text t)))
                           (unless (eq (and (buffer-modified-p) t) (plist-get record :modified))
                             (list (list :buffer (buffer-name) :reason "modified flag differs from the image")))))))

(defun warm-restart--preserve-edits (text properties function)
  "Protect TEXT during FUNCTION, or the live base text of an indirect view.
An indirect record has no text of its own.  At wake its base may already
hold newer edits, undo and PROPERTIES than the image."
  (if-let* ((base (buffer-base-buffer)))
      (let ((view (current-buffer)) (modified (buffer-modified-p))
            (start (point-min)) (end (point-max)) (position (point)))
        (unwind-protect
            (with-current-buffer base
              (warm-restart--preserve-text
               (save-restriction (widen) (buffer-string)) nil
               (lambda () (with-current-buffer view (funcall function)))))
          (when (buffer-live-p base)
            (with-current-buffer base (set-buffer-modified-p modified)))
          (when (buffer-live-p view)
            (with-current-buffer view
              (widen)
              (narrow-to-region start end)
              (goto-char position)))))
    (warm-restart--preserve-text text properties function)))

(defun warm-restart--preserve-text (text properties function)
  "Run FUNCTION on carried TEXT and preserve it with PROPERTIES and undo.
Leave mode overlays intact when setup did not change the characters."
  (let ((buffer (current-buffer)) (tick (buffer-chars-modified-tick))
        (unibyte (not enable-multibyte-characters)) (undo buffer-undo-list)
        (start (point-min)) (end (point-max)) (position (point)))
    (unwind-protect
        (save-current-buffer (funcall function))
      (when (and text (buffer-live-p buffer))
        (with-current-buffer buffer
          (unless (and (= tick (buffer-chars-modified-tick))
                       (eq unibyte (not enable-multibyte-characters)))
            (warm-restart--put-text text unibyte)
            (warm-restart--put-properties properties)
            (narrow-to-region start end)
            (goto-char position))
          (setq buffer-undo-list undo))))))

(provide 'warm-restart-text)
;;; warm-restart-text.el ends here
