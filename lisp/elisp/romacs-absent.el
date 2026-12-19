;;; romacs-absent.el --- GNU primitives Romacs leaves out by design -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; A few of GNU's primitives have no place in Romacs: it runs no bytecode
;; and has no text terminals.  Each is defined here to signal
;; `romacs-absent-by-design', naming the choice and what to use instead,
;; rather than leaving a `void-function' that reads as a bug.  The
;; condition's parent is `void-function', so a handler of that still
;; catches it.  No Lisp of the tree guards on these names with `fboundp'.
;;
;; `romacs-absent-functions' is the one table: each stub's message, its
;; `romacs-lint-hint' and the agents' error diagnosis
;; (romacs-agent-diagnose.el) read it.

;;; Code:

(define-error 'romacs-absent-by-design "Absent from Romacs by design" 'void-function)

(defconst romacs-absent-functions
  '((make-byte-code
     . "Romacs runs no bytecode: every function is compiled from source when \
it is defined, so a function is a `lambda' or `defun' (or \
`make-interpreted-closure'), and `byte-compile' of one returns it")
    (make-terminal-frame
     . "Romacs has no text terminals (GUI and --batch only): `make-frame' \
makes a frame on the window system; a batch session has none to make"))
  "GNU primitives Romacs leaves out by design: (FUNCTION . WHY-AND-INSTEAD).")

(defun romacs-absent--signal (function)
  "Signal `romacs-absent-by-design' for FUNCTION, with what to use instead."
  (signal 'romacs-absent-by-design (list function (alist-get function romacs-absent-functions))))

(defun make-byte-code (_arglist _byte-code _constants _depth &optional _docstring _interactive-spec &rest _elements)
  "Absent from Romacs by design: there is no bytecode.
Romacs compiles every function from source when it is defined, so a
function is a `lambda' or `defun', or `make-interpreted-closure' from
parts; `byte-compile' of a function returns it.  Signals
`romacs-absent-by-design', a `void-function'."
  (romacs-absent--signal 'make-byte-code))

(defun make-terminal-frame (_parameters)
  "Absent from Romacs by design: there are no text terminals.
Romacs runs on a window system or in --batch, so `make-frame' makes a
frame on the window system and a batch session has none to make.
Signals `romacs-absent-by-design', a `void-function'."
  (romacs-absent--signal 'make-terminal-frame))

(dolist (entry romacs-absent-functions)
  (put (car entry) 'romacs-lint-hint (concat "absent by design, it signals: " (cdr entry))))

(provide 'romacs-absent)
;;; romacs-absent.el ends here
