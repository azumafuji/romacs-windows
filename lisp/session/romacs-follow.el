;;; romacs-follow.el --- Romacs definitions that follow a GNU file's loads -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Some of Romacs's own files define again a few of a GNU file's
;; definitions, for Romacs's engine (ledger/divergences/LISP-*.md).  A
;; later load of the GNU file restores GNU's definitions; `require' of
;; the Romacs file would not undo that, as its feature stays provided.
;; `romacs-follow-gnu-file' loads the Romacs file after every load of
;; the GNU file instead.

;;; Code:

(defun romacs-follow-gnu-file (library romacs-library)
  "Load ROMACS-LIBRARY after LIBRARY: now, if it is loaded, and after every
later load of it.  LIBRARY is the feature a GNU file provides, so the
follow holds whatever name the file was loaded by (a renamed copy, a
symlink); for a GNU file that provides none, such as subr.el, it is the
file's name as `eval-after-load' takes one, and only that name follows.
ROMACS-LIBRARY names a library of Romacs's own Lisp (\"romacs-mule\"),
found on `load-path' now and loaded from that file afterwards: a load of
the GNU file under a `load-path' without its directory still gets
Romacs's definition, and cannot fail for want of it.  Signals when no
directory of `load-path' holds ROMACS-LIBRARY."
  (let* ((file (or (locate-file-internal romacs-library load-path '(".el"))
                   (error "No library %s on load-path to follow %s" romacs-library library)))
         ;; Keep the resolved directory, but let load choose compiled Lisp.
         (name (substring file 0 -3)))
    (eval-after-load library (lambda () (load name nil t)))))

(provide 'romacs-follow)
;;; romacs-follow.el ends here
