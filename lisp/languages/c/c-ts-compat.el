;;; c-ts-compat.el --- CC Mode compatibility helpers for c-ts-mode -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Compatibility bridge for CC Mode commands, styles and hooks in
;; `c-ts-mode' and `c++-ts-mode' buffers (aliased as `c-mode' and
;; `c++-mode'; see ledger/divergences/VM2-TS-DEFAULT.md).
;;
;; Loaded by `c-ts-mode', `cc-cmds' and `cc-styles' without forcing
;; either `c-ts-mode' or `cc-vars' to load eagerly.
;;
;; Limits for `c-set-style' / `c-add-style' in tree-sitter
;; buffers:
;; - Supported: style inheritance (via `c-get-style-variables'),
;;   `gnu'/`k&r'/`linux'/`bsd' style names (plus `bsd' brace alignment
;;   when `substatement-open' is 0), `c-basic-offset' -> `c-ts-indent-offset',
;;   `c-indentation-style', and safe buffer-local variables
;;   (`indent-tabs-mode', `tab-width', `fill-column', `comment-column').
;; - Unsupported: arbitrary `c-offsets-alist' lineup functions and
;;   syntactic symbols, `c-hanging-braces-alist', `c-cleanup-list',
;;   `c-special-indent-hook' and `c-comment-prefix-regexp'.

;;; Code:

(defvar c-buffer-is-cc-mode)
(defvar c-basic-offset)
(defvar c-indentation-style)
(defvar c-ts-indent-offset)
(defvar c-ts-mode-indent-style)
(defvar c-ts-mode-hook)
(defvar c++-ts-mode-hook)
(defvar c-mode-common-hook)
(defvar c-mode-hook)
(defvar c++-mode-hook)

(declare-function treesit-beginning-of-defun "treesit" (&optional arg))
(declare-function treesit-end-of-defun "treesit" (&optional arg _))
(declare-function treesit-indent "treesit" ())
(declare-function c-ts-mode-set-style "c-ts-mode" (style))

(defconst c-ts-compat--native-styles
  '(("gnu" . gnu) ("k&r" . k&r) ("linux" . linux) ("bsd" . bsd))
  "Lowercased CC Mode style names with direct `c-ts-mode-indent-style' twins.")

(defconst c-ts-compat--buffer-vars
  '(indent-tabs-mode tab-width fill-column comment-column)
  "Standard buffer-local variables applied from resolved CC Mode styles.")

(defvar-local c-ts-compat--synced-basic-offset nil
  "Last `c-basic-offset' synced into `c-ts-indent-offset' in this buffer.")

(defun c-ts-compat-buffer-p ()
  "Return non-nil when the current buffer uses tree-sitter C or C++ mode."
  (and (not (bound-and-true-p c-buffer-is-cc-mode))
       (derived-mode-p 'c-ts-base-mode)))

;;; Explicit CC commands

(defun c-ts-compat-beginning-of-defun (&optional arg)
  "Tree-sitter compatibility handler for `c-beginning-of-defun'."
  (let ((count (or arg 1)))
    (if (treesit-parser-list)
        (treesit-beginning-of-defun count)
      (let ((beginning-of-defun-function nil))
        (beginning-of-defun count)))))

(defun c-ts-compat-end-of-defun (&optional arg)
  "Tree-sitter compatibility handler for `c-end-of-defun'."
  (let ((count (or arg 1))
        (orig (point)))
    (if (treesit-parser-list)
        (treesit-end-of-defun count)
      (let ((end-of-defun-function nil))
        (end-of-defun count)))
    (/= (point) orig)))

(defun c-ts-compat-indent-line (&optional _syntax _quiet _ignore-point-pos)
  "Tree-sitter compatibility handler for `c-indent-line'.
Indents the current line and returns the column delta."
  (let ((before (current-indentation)))
    (when (treesit-parser-list)
      (treesit-indent))
    (- (current-indentation) before)))

;;; Style translation

(defun c-ts-compat--native-style-for (stylename style-alist)
  "Return the nearest native `c-ts-mode-indent-style' along STYLENAME's bases."
  (let ((cur stylename)
        (seen nil)
        (found nil))
    (while (and cur (not found))
      (let ((norm (downcase cur)))
        (if (member norm seen)
            (setq cur nil)
          (push norm seen)
          (setq found (cdr (assoc norm c-ts-compat--native-styles)))
          (unless found
            (let ((body (cdr (or (assoc norm style-alist)
                                 (assoc (upcase cur) style-alist)
                                 (assoc cur style-alist)))))
              (setq cur (and (stringp (car-safe body)) (car body))))))))
    found))

(defun c-ts-compat--style-plan (stylename vars style-alist)
  "Build a tree-sitter style plan from STYLENAME, resolved VARS and STYLE-ALIST."
  (let ((offset nil)
        (substatement-open nil)
        (buf-vars nil))
    (dolist (pair vars)
      (when (consp pair)
        (let ((sym (car pair))
              (val (cdr pair)))
          (cond
           ((eq sym 'c-basic-offset)
            (when (or (integerp val) (eq val 'tab-width))
              (setq offset val)))
           ((and (eq sym 'c-offsets-alist) (listp val))
            (when-let* ((entry (assq 'substatement-open val)))
              (setq substatement-open (cdr entry))))
           ((memq sym c-ts-compat--buffer-vars)
            (setq buf-vars
                  (cons (cons sym val) (assq-delete-all sym buf-vars))))))))
    (list :ts-style (or (c-ts-compat--native-style-for stylename style-alist)
                        (when (eql substatement-open 0) 'bsd))
          :offset offset
          :vars (nreverse buf-vars))))

(defun c-ts-compat--apply-offset (offset dont-override)
  "Apply resolved OFFSET to `c-ts-indent-offset' respecting DONT-OVERRIDE."
  (let ((resolved (if (eq offset 'tab-width) tab-width offset)))
    (when (and (integerp resolved)
               (cond
                ((not dont-override) t)
                ((eq dont-override t) (not (local-variable-p 'c-ts-indent-offset)))
                (t (not (and (boundp 'c-basic-offset)
                             (integerp (default-value 'c-basic-offset)))))))
      (setq-local c-ts-indent-offset resolved)
      (setq-local c-basic-offset resolved)
      (setq c-ts-compat--synced-basic-offset resolved))))

(defun c-ts-compat-set-style (stylename vars style-alist &optional dont-override)
  "Apply resolved CC Mode VARS for STYLENAME to a tree-sitter C/C++ buffer."
  (let* ((plan (c-ts-compat--style-plan stylename vars style-alist))
         (ts-style (plist-get plan :ts-style)))
    (when (and ts-style
               (derived-mode-p '(c-ts-mode c++-ts-mode))
               (not (and (eq dont-override t)
                         (local-variable-p 'c-ts-mode-indent-style))))
      (c-ts-mode-set-style ts-style))
    (dolist (pair (plist-get plan :vars))
      (unless (and (eq dont-override t) (local-variable-p (car pair)))
        (set (make-local-variable (car pair)) (cdr pair))))
    (when (plist-get plan :offset)
      (c-ts-compat--apply-offset (plist-get plan :offset) dont-override))
    (setq-local c-indentation-style stylename)))

;;; Legacy hooks and offset sync

(defun c-ts-compat--sync-basic-offset ()
  "Sync buffer-local integer `c-basic-offset' into `c-ts-indent-offset'."
  (when (and (c-ts-compat-buffer-p)
             (local-variable-p 'c-basic-offset)
             (integerp (bound-and-true-p c-basic-offset))
             (or (not (local-variable-p 'c-ts-indent-offset))
                 (eql c-ts-indent-offset c-ts-compat--synced-basic-offset)))
    (setq-local c-ts-indent-offset c-basic-offset)
    (setq c-ts-compat--synced-basic-offset c-basic-offset)))

(defun c-ts-compat-run-legacy-hooks ()
  "Run legacy CC Mode hooks for tree-sitter C and C++ buffers."
  (when (c-ts-compat-buffer-p)
    ;; A plain setq in a legacy hook must stay local even before cc-vars.
    (make-local-variable 'c-basic-offset)
    (when (boundp 'c-mode-common-hook)
      (run-hooks 'c-mode-common-hook))
    (pcase major-mode
      ('c-ts-mode
       (when (and (boundp 'c-mode-hook)
                  (not (memq 'romacs-ts-modes-run-legacy-hooks c-ts-mode-hook)))
         (run-hooks 'c-mode-hook)))
      ('c++-ts-mode
       (when (and (boundp 'c++-mode-hook)
                  (not (memq 'romacs-ts-modes-run-legacy-hooks c++-ts-mode-hook)))
         (run-hooks 'c++-mode-hook))))))

(provide 'c-ts-compat)
;;; c-ts-compat.el ends here
