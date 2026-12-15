;;; romacs-build.el --- Read the installed build identity  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Live updates, session records and restart notices describe the same
;; installed build. An installation can change while the editor runs.

;;; Code:

(defun romacs-build-record (directory)
  "Read DIRECTORY's build.json into a plist, or return nil if unavailable.
Keep nonempty strings for the commit, tree and binary digest."
  (let* ((file (and directory (expand-file-name "build.json" directory)))
         (record (and file (file-readable-p file)
                      (ignore-errors
                        (with-temp-buffer
                          (insert-file-contents file)
                          (json-parse-buffer :object-type 'plist :null-object nil)))))
         result)
    (dolist (field '(:commit :tree :binary_sha256) result)
      (let ((value (plist-get record field)))
        (when (and (stringp value) (> (length value) 0))
          (setq result (plist-put result field value)))))))

(defun romacs-build-label (path)
  "Return up to eight commit characters for a build directory or executable PATH."
  (let* ((root (if (file-directory-p path) path (file-name-directory path)))
         (commit (plist-get (romacs-build-record root) :commit)))
    (when commit (substring commit 0 (min 8 (length commit))))))

(provide 'romacs-build)
;;; romacs-build.el ends here
