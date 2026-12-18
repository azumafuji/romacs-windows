;;; romacs-absent-tests.el --- GNU primitives absent by design  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; `make-byte-code' and `make-terminal-frame' say why Romacs leaves them
;; out and what to use instead, as a `void-function' handler still sees,
;; and the dev guide tells it.  The positioned-symbol readers GNU also has
;; are real here.

;;; Code:

(require 'ert)
(require 'romacs-absent)
(require 'romacs-dev-guide)

(ert-deftest romacs-absent-each-stub-says-why ()
  "Each stub signals `romacs-absent-by-design' with its name and what
to use instead; the condition is a `void-function'."
  (pcase-dolist (`(,function . ,instead) romacs-absent-functions)
    (let ((err (should-error (apply function (make-list (car (func-arity function)) nil)) :type 'romacs-absent-by-design)))
      (should (equal err (list 'romacs-absent-by-design function instead)))
      (should (memq 'void-function (get (car err) 'error-conditions)))
      (should (string-prefix-p (format "Absent from Romacs by design: %s" function)
                               (error-message-string err))))))

(ert-deftest romacs-absent-make-byte-code-names-the-way ()
  (let ((err (should-error (make-byte-code 0 "" [] 0) :type 'void-function)))
    (should (string-match-p "no bytecode" (nth 2 err)))
    (should (string-match-p "make-interpreted-closure" (nth 2 err)))))

(ert-deftest romacs-absent-make-terminal-frame-names-the-way ()
  (let ((err (should-error (make-terminal-frame nil) :type 'void-function)))
    (should (string-match-p "no text terminals" (nth 2 err)))
    (should (string-match-p "make-frame" (nth 2 err)))))

(ert-deftest romacs-absent-the-dev-guide-tells-it ()
  "The guide's description of each names the design choice and what
callers are told; the declared paths list it."
  (dolist (function '(make-byte-code make-terminal-frame))
    (let ((text (romacs-dev-guide (symbol-name function))))
      (should (string-match-p "Absent from Romacs by design" text))
      (should (string-match-p "callers are told: absent by design" text))
      (should (string-match-p "lisp/romacs/compat/romacs-absent\\.el" text))))
  (should (string-match-p "make-terminal-frame: absent by design" (romacs-dev-guide ""))))

(ert-deftest romacs-absent-positioned-symbols-are-real ()
  "GNU's positioned-symbol primitives are Romacs's own, not stubs."
  (should (subrp (symbol-function 'position-symbol)))
  (should (subrp (symbol-function 'read-positioning-symbols)))
  (should (= (symbol-with-pos-pos (position-symbol 'a 7)) 7)))

;;; romacs-absent-tests.el ends here
