;;; romacs-icons-faces.el --- Faces for Romacs icons  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Customize these faces to change icon colours.  The mapping from file
;; names to icons lives in romacs-icons-files.el.

;;; Code:

(defface romacs-icon '((t))
  "Icons, over the face of the text they are in."
  :group 'romacs-icons)

(defface romacs-icons-red
  '((((background light)) :inherit romacs-icon :foreground "#b5372f")
    (t :inherit romacs-icon :foreground "#e06c75"))
  "Red icons: Ruby, Git, Java, HTML."
  :group 'romacs-icons)

(defface romacs-icons-orange
  '((((background light)) :inherit romacs-icon :foreground "#a85f0e")
    (t :inherit romacs-icon :foreground "#d19a66"))
  "Orange icons: Rust, Makefiles, archives."
  :group 'romacs-icons)

(defface romacs-icons-yellow
  '((((background light)) :inherit romacs-icon :foreground "#8a6d00")
    (t :inherit romacs-icon :foreground "#e5c07b"))
  "Yellow icons: JavaScript, Python's, settings."
  :group 'romacs-icons)

(defface romacs-icons-green
  '((((background light)) :inherit romacs-icon :foreground "#2e7d32")
    (t :inherit romacs-icon :foreground "#98c379"))
  "Green icons: Vue, shells' configs, spreadsheets."
  :group 'romacs-icons)

(defface romacs-icons-cyan
  '((((background light)) :inherit romacs-icon :foreground "#00838f")
    (t :inherit romacs-icon :foreground "#56b6c2"))
  "Cyan icons: Go, Docker, links."
  :group 'romacs-icons)

(defface romacs-icons-blue
  '((((background light)) :inherit romacs-icon :foreground "#1e5fb4")
    (t :inherit romacs-icon :foreground "#61afef"))
  "Blue icons: C, TypeScript, Nix, directories."
  :group 'romacs-icons)

(defface romacs-icons-magenta
  '((((background light)) :inherit romacs-icon :foreground "#8e3ba8")
    (t :inherit romacs-icon :foreground "#c678dd"))
  "Magenta icons: Emacs Lisp, Haskell, shell scripts."
  :group 'romacs-icons)

(defface romacs-icons-dim
  '((((background light)) :inherit romacs-icon :foreground "#6b6f76")
    (t :inherit romacs-icon :foreground "#7f848e"))
  "Quiet icons: plain files, dotfiles, generated files."
  :group 'romacs-icons)

(provide 'romacs-icons-faces)
;;; romacs-icons-faces.el ends here
