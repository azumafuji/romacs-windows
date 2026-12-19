;;; romacs-custom-variable-type-tests.el --- an option's type as data -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; `custom-variable-type' and `custom-guess-type' answer as the pinned GNU
;; oracle does; packages validate option values against the result.

;;; Code:

(require 'ert)
(require 'cus-edit)

(defcustom romacs-cvt-tests--integer 1 "An integer." :type 'integer :group 'lisp)
(defcustom romacs-cvt-tests--strings nil "Strings." :type '(repeat string) :group 'lisp)
(defcustom romacs-cvt-tests--chars nil "Characters." :type '(repeat character) :group 'lisp)
(put 'romacs-cvt-tests--chars 'custom-options '(?a))
(defvar romacs-cvt-tests--standard-p nil "Has a standard value.")
(put 'romacs-cvt-tests--standard-p 'standard-value '(nil))
(defvar romacs-cvt-tests--plain-p nil)
(defvar romacs-cvt-tests--plain-hook nil)
(defvar romacs-cvt-tests--plain-alist nil)
(defvar romacs-cvt-tests--plain-functions nil)
(defvar romacs-cvt-tests--documented nil "Non-nil means something.")
(defvar romacs-cvt-tests--other nil "Something else.")

(ert-deftest romacs-custom-variable-type-matches-gnu ()
  (pcase-dolist (`(,symbol ,type)
                 '((romacs-cvt-tests--integer (integer))
                   (romacs-cvt-tests--strings (repeat string))
                   (romacs-cvt-tests--chars (repeat :options (97) character))
                   (romacs-cvt-tests--standard-p (sexp))
                   (romacs-cvt-tests--plain-p (boolean))
                   (romacs-cvt-tests--plain-hook (hook))
                   (romacs-cvt-tests--plain-alist (alist :key-type sexp :value-type sexp))
                   (romacs-cvt-tests--plain-functions (repeat function))
                   (romacs-cvt-tests--documented (boolean))
                   (romacs-cvt-tests--other (sexp))
                   (romacs-cvt-tests--unbound-face (face))))
    (should (equal (cons symbol (custom-variable-type symbol)) (cons symbol type)))))

(ert-deftest romacs-custom-variable-type-copies-and-validates ()
  (let ((type (custom-variable-type 'romacs-cvt-tests--strings)))
    (should-not (eq type (get 'romacs-cvt-tests--strings 'custom-type)))
    (should (widget-apply (widget-convert type) :match '("a")))
    (should-not (widget-apply (widget-convert type) :match '(1)))))

(ert-deftest romacs-custom-link-map-can-be-customized-independently ()
  (should (eq (keymap-parent custom-mode-link-map) custom-mode-map))
  (let ((links (copy-keymap custom-mode-link-map)))
    (should (eq (lookup-key links (kbd "n")) #'widget-forward))
    (set-keymap-parent links nil)
    (define-key links (kbd "n") #'next-line)
    (should (eq (lookup-key links (kbd "n")) #'next-line))
    (should (eq (lookup-key custom-mode-map (kbd "n")) #'widget-forward))))

(provide 'romacs-custom-variable-type-tests)
;;; romacs-custom-variable-type-tests.el ends here
