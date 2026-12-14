;;; warm-restart-paths.el --- Locate session images and hand them to the next server  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
;; Derived from warm-restart.el (a GNU Emacs package for the same hand-off
;; between two Emacs processes) by Thanos Apollo, version 0.4.1.

;;; Commentary:
;; The old process publishes an image for a named server.  The new
;; process claims the pending file when it starts.

;;; Code:

(defvar warm-restart-directory)

(defun warm-restart--base-directory ()
  "Return the image directory without creating it or loading warm restart."
  (file-name-as-directory
   (expand-file-name (or (bound-and-true-p warm-restart-directory)
                         (expand-file-name "romacs/warm-restart/" (or (getenv "XDG_STATE_HOME") "~/.local/state"))))))

(defun warm-restart--directory ()
  "The image directory, made private when new."
  (let ((dir (warm-restart--base-directory)))
    (unless (file-directory-p dir)
      (with-file-modes #o700 (make-directory dir t)))
    dir))

(defun warm-restart--image-name ()
  "A new image's file name."
  (expand-file-name (format "%s-%d.image" (format-time-string "%Y%m%dT%H%M%S") (emacs-pid))
                    (warm-restart--directory)))

(defun warm-restart--pending-path (server &optional directory)
  "Return SERVER's pending image pointer in DIRECTORY without creating it."
  (expand-file-name (format "pending-%s" server)
                    (or directory (warm-restart--base-directory))))

(defun warm-restart-pending-file (server)
  "The file naming the image server SERVER's successor restores, while a
restart of it is under way."
  (warm-restart--pending-path server (warm-restart--directory)))

(defun warm-restart--publish-pending (image server)
  "Name IMAGE as what the next server SERVER restores.  Beside IMAGE,
its .server file names SERVER, so its restore removes just this record."
  (with-temp-file (concat (file-name-sans-extension image) ".server") (insert server))
  (with-temp-file (warm-restart-pending-file server) (insert (expand-file-name image))))

(defun warm-restart--withdraw-pending (image server)
  (dolist (file (list (warm-restart-pending-file server) (concat (file-name-sans-extension image) ".server")))
    (ignore-errors (delete-file file))))

(defun warm-restart--claim-pending (file)
  "Remove the pending record naming image FILE: this process restores it."
  (let ((sidecar (concat (file-name-sans-extension file) ".server")))
    (when (file-readable-p sidecar)
      (let ((record (warm-restart-pending-file (with-temp-buffer (insert-file-contents sidecar) (buffer-string)))))
        (when (equal (ignore-errors (with-temp-buffer (insert-file-contents record) (buffer-string)))
                     (expand-file-name file))
          (delete-file record)))
      (delete-file sidecar))))

(provide 'warm-restart-paths)
;;; warm-restart-paths.el ends here
