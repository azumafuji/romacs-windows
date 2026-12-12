;;; xt-mouse.el --- the xterm mouse mode's Lisp API  -*- lexical-binding: t -*-

;; Copyright (C) 1994, 2000-2026 Free Software Foundation, Inc.

;; Author: Per Abrahamsen <abraham@dina.kvl.dk>
;; Keywords: mouse, terminals

;; This file is part of Romacs.

;; Romacs is free software: you can redistribute it and/or modify
;; it under the terms of the GNU General Public License as published by
;; the Free Software Foundation, either version 3 of the License, or
;; (at your option) any later version.

;; Romacs is distributed in the hope that it will be useful,
;; but WITHOUT ANY WARRANTY; without even the implied warranty of
;; MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
;; GNU General Public License for more details.

;; You should have received a copy of the GNU General Public License
;; along with Romacs.  If not, see <https://www.gnu.org/licenses/>.

;;; Commentary:

;; GNU's xt-mouse.el reads xterm mouse reports on text terminals.
;; Romacs has no text terminal, so the reader is gone (divergence
;; LISP-XT-MOUSE).  What stays is the mode that init files toggle,
;; which records only its own state: on a graphical display GNU's
;; mode also points `mouse-position-function' at the reader, which
;; has nothing to read there.

;;; Code:

;;;###autoload
(defvar xterm-mouse-mode-called nil
  "If `xterm-mouse-mode' has been called already.
This can be used to detect if xterm-mouse-mode was explicitly set.")

;;;###autoload
(define-minor-mode xterm-mouse-mode
  "Toggle XTerm mouse mode.

In GNU Emacs this decodes mouse reports on text terminals compatible
with xterm.  Romacs has no text terminal, so the mode only records
that it is on; the graphical display delivers mouse events itself."
  :global t :group 'mouse
  :version "31.1"
  (setq xterm-mouse-mode-called t))

(provide 'xt-mouse)

;;; xt-mouse.el ends here
