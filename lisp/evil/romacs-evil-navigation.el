;;; romacs-evil-navigation.el --- Vim keys for native navigation states  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; The browser and terminal choose a keymap for each key sequence.  Their
;; navigation maps never participate in text input or passthrough.

;;; Code:

(declare-function romacs-browser-scroll-line-down "romacs-browser-mode" ())
(declare-function romacs-browser-scroll-line-up "romacs-browser-mode" ())
(declare-function romacs-browser-scroll-left "romacs-browser-mode" ())
(declare-function romacs-browser-scroll-right "romacs-browser-mode" ())
(declare-function romacs-browser-back "romacs-browser-mode" ())
(declare-function romacs-browser-forward "romacs-browser-mode" ())
(declare-function romacs-browser-scroll-bottom "romacs-browser-mode" ())
(declare-function romacs-browser-scroll-page-down "romacs-browser-mode" ())
(declare-function romacs-browser-scroll-page-up "romacs-browser-mode" ())
(declare-function romacs-term-leave "romacs-term" ())

(defvar romacs-browser-navigation-map)
(defvar romacs-term-navigation-map)
(defvar romacs-editing-style--saved)
(defvar romacs-evil-prefix-map)

(defvar-keymap romacs-evil-browser-map
  :doc "Vim motions in the browser's Normal state."
  "j" #'romacs-browser-scroll-line-down
  "k" #'romacs-browser-scroll-line-up
  "h" #'romacs-browser-scroll-left
  "l" #'romacs-browser-scroll-right
  "H" #'romacs-browser-back
  "L" #'romacs-browser-forward
  "G" #'romacs-browser-scroll-bottom
  "C-d" #'romacs-browser-scroll-page-down
  "C-u" #'romacs-browser-scroll-page-up)

(defvar-keymap romacs-evil-terminal-map
  :doc "Vim motions in terminal scrollback."
  "j" #'next-line
  "k" #'previous-line
  "h" #'backward-char
  "l" #'forward-char
  "G" #'end-of-buffer
  "/" #'isearch-forward
  "i" #'romacs-term-leave)

(defun romacs-evil-navigation--sync (map motions)
  (if romacs-editing-style--saved
      (unless (keymap-parent map)
        (set-keymap-parent motions romacs-evil-prefix-map)
        (set-keymap-parent map motions))
    (when (eq (keymap-parent map) motions)
      (set-keymap-parent map nil))))

(defvar romacs-evil-navigation--escape-map nil)

(defun romacs-evil-navigation--escape ()
  "Let Escape cancel ordinary prompts while keeping explicit bindings."
  (if romacs-editing-style--saved
      (unless (or (lookup-key minibuffer-local-map [escape])
                  (global-key-binding [escape])
                  (bound-and-true-p evil-want-minibuffer))
        (setq romacs-evil-navigation--escape-map minibuffer-local-map)
        (keymap-set minibuffer-local-map "<escape>" #'abort-minibuffers))
    (when-let* ((map romacs-evil-navigation--escape-map))
      (when (eq (lookup-key map [escape]) #'abort-minibuffers)
        (keymap-unset map "<escape>" t))
      (setq romacs-evil-navigation--escape-map nil))))

(defun romacs-evil-navigation-sync ()
  "Match navigation in prompts, browsers and terminals to the editing style."
  (romacs-evil-navigation--escape)
  (when (boundp 'romacs-browser-navigation-map)
    (romacs-evil-navigation--sync romacs-browser-navigation-map romacs-evil-browser-map))
  (when (boundp 'romacs-term-navigation-map)
    (romacs-evil-navigation--sync romacs-term-navigation-map romacs-evil-terminal-map)))

(with-eval-after-load 'romacs-browser-mode (romacs-evil-navigation-sync))
(with-eval-after-load 'romacs-term (romacs-evil-navigation-sync))

(provide 'romacs-evil-navigation)
;;; romacs-evil-navigation.el ends here
