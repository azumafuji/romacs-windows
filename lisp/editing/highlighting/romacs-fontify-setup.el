;;; romacs-fontify-setup.el --- Font Lock setup fingerprinting and validation  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:

;; Fingerprinting and fast setup validation shared by the session and its
;; fontification workers (`romacs-fontify.el').  `romacs-fontify--fingerprint'
;; is a self-contained lambda form so a worker isolate without this library
;; computes the exact same digest as the owner buffer, including normalized
;; tree-sitter queries, feature flags, levels, range settings, syntactic
;; fontifiers, Org TODO faces, and Markdown face maps.

;;; Code:

(defvar elisp-fontify-semantically)
(defvar font-lock-extend-region-functions)
(defvar font-lock-extra-managed-props)
(defvar font-lock-fontify-region-function)
(defvar font-lock-fontify-syntactically-function)
(defvar font-lock-keywords)
(defvar font-lock-keywords-case-fold-search)
(defvar font-lock-keywords-only)
(defvar font-lock-syntactic-face-function)
(defvar font-lock-syntactic-keywords)
(defvar font-lock-syntax-table)
(defvar jit-lock-chunk-size)
(defvar romacs-markdown-faces)
(defvar syntax-ppss-table)
(defvar syntax-propertize-function)
(defvar treesit--font-lock-query-expand-range)
(defvar treesit-font-lock-feature-list)
(defvar treesit-font-lock-level)
(defvar treesit-font-lock-settings)
(defvar treesit-range-settings)

(declare-function treesit--compute-font-lock-level "treesit" (level))

;; A lambda form, not a symbol: the worker's world does not hold this
;; module (ledger/divergences VM2-ISOLATE-GLOBALS).

(defconst romacs-fontify--fingerprint
  '(lambda ()
     (let* ((print-length nil)
            (print-level nil)
            (print-circle t)
            (norm-kw (lambda (kw)
                       (when (and kw (symbolp kw) (fboundp 'font-lock-eval-keywords))
                         (setq kw (font-lock-eval-keywords kw)))
                       (if (eq (car-safe kw) t) (nth 1 kw) kw)))
            (syntax (lambda (table)
                      (and table
                           (let ((c 0) entries)
                             (while (< c 256)
                               (push (aref table c) entries)
                               (setq c (1+ c)))
                             entries))))
            (syn-fn (bound-and-true-p font-lock-fontify-syntactically-function))
            (ts-settings (bound-and-true-p treesit-font-lock-settings))
            (ts-ranges (bound-and-true-p treesit-range-settings))
            (ts-active (or ts-settings ts-ranges
                           (eq syn-fn 'treesit-font-lock-fontify-region)
                           (eq font-lock-fontify-region-function
                               'treesit-font-lock-fontify-region)))
            (ts-data
             (when ts-active
               (let ((compiled-p (fboundp 'treesit-compiled-query-p))
                     (lvl (bound-and-true-p treesit-font-lock-level)))
                 (list
                  (mapcar (lambda (s)
                            (if (consp s)
                                (let ((q (car s)) (lang (nth 5 s)))
                                  (list (if (and compiled-p (treesit-compiled-query-p q))
                                            (cons (treesit-query-language q)
                                                  (treesit-query-source q))
                                          (cons lang q))
                                        (nth 1 s) (nth 2 s) (nth 3 s) (nth 4 s) lang))
                              s))
                          ts-settings)
                  (bound-and-true-p treesit-font-lock-feature-list)
                  (cond ((or (numberp lvl) (eq lvl t)) lvl)
                        ((and (consp lvl) (fboundp 'treesit--compute-font-lock-level))
                         (treesit--compute-font-lock-level lvl))
                        (t lvl))
                  (mapcar (lambda (r)
                            (if (consp r)
                                (let ((q (car r)))
                                  (cons (if (and compiled-p (treesit-compiled-query-p q))
                                            (cons (treesit-query-language q)
                                                  (treesit-query-source q))
                                          q)
                                        (cdr r)))
                              r))
                          ts-ranges)
                  (bound-and-true-p treesit--font-lock-query-expand-range)))))
            (org-data
             (when (and (derived-mode-p 'org-mode)
                        (fboundp 'org-romacs-engine-fontify-settings))
               (org-romacs-engine-fontify-settings)))
            (md-data
             (when (derived-mode-p 'romacs-markdown-mode)
               (bound-and-true-p romacs-markdown-faces))))
       (secure-hash
        'sha1
        (prin1-to-string
         (list (funcall norm-kw font-lock-keywords)
               font-lock-keywords-case-fold-search
               font-lock-keywords-only
               font-lock-fontify-region-function
               syn-fn
               font-lock-extend-region-functions
               font-lock-extra-managed-props
               syntax-propertize-function
               font-lock-syntactic-face-function
               (funcall norm-kw (bound-and-true-p font-lock-syntactic-keywords))
               jit-lock-chunk-size
               (bound-and-true-p elisp-fontify-semantically)
               (funcall syntax (syntax-table))
               (funcall syntax font-lock-syntax-table)
               (funcall syntax (bound-and-true-p syntax-ppss-table))
               ts-data org-data md-data)))))
  "A digest of what decides a buffer's Font Lock results: its keywords, as
written, the functions that find and fontify regions, syntactic fontifiers,
the syntax of the first 256 characters, normalized tree-sitter rules and
ranges, and Org/Markdown face settings.  A form, so the worker computes it
as the session does.")

(defun romacs-fontify-fingerprint ()
  "A digest of what decides the current buffer's Font Lock results."
  (funcall (eval romacs-fontify--fingerprint t)))

(defun romacs-fontify--syntax (table)
  "TABLE's entries for the characters 0..255, a vector; nil without TABLE."
  (when table
    (let ((entries (make-vector 256 nil)) (c 0))
      (while (< c 256) (aset entries c (aref table c)) (setq c (1+ c)))
      entries)))

(defun romacs-fontify--syntax-same-p (cached table)
  "Whether TABLE's entries for 0..255 equal CACHED (a 256-vector or nil)."
  (cond ((null table) (null cached))
        ((null cached) nil)
        (t (let ((c 0) (same t))
             (while (and same (< c 256))
               (unless (equal (aref cached c) (aref table c)) (setq same nil))
               (setq c (1+ c)))
             same))))

(defun romacs-fontify--options ()
  "Mutable settings that can change faces without replacing keywords."
  (append
   (when (or (bound-and-true-p treesit-font-lock-settings)
             (bound-and-true-p treesit-range-settings))
     '(treesit-font-lock-settings treesit-font-lock-feature-list
       treesit-font-lock-level treesit-range-settings treesit--font-lock-query-expand-range))
   (when (derived-mode-p 'romacs-markdown-mode) '(romacs-markdown-faces))))

(defun romacs-fontify--option-values ()
  "Local comparison values with compiled queries kept as objects."
  (let ((values (mapcar (lambda (var) (and (boundp var) (symbol-value var)))
                        (romacs-fontify--options))))
    (if (and (derived-mode-p 'org-mode) (fboundp 'org-romacs-engine-fontify-settings))
        (cons (org-romacs-engine-fontify-settings) values)
      values)))

(defun romacs-fontify--setup ()
  "The current buffer's Font Lock setup as objects and syntax tables."
  (vector font-lock-keywords font-lock-keywords-case-fold-search font-lock-keywords-only
          font-lock-fontify-region-function font-lock-extend-region-functions
          font-lock-extra-managed-props syntax-propertize-function
          font-lock-syntactic-face-function jit-lock-chunk-size
          (romacs-fontify--syntax (syntax-table)) (romacs-fontify--syntax font-lock-syntax-table)
          (bound-and-true-p elisp-fontify-semantically)
          (bound-and-true-p font-lock-fontify-syntactically-function)
          (bound-and-true-p font-lock-syntactic-keywords)
          (romacs-fontify--syntax (bound-and-true-p syntax-ppss-table))
          (copy-tree (romacs-fontify--option-values))))

(defun romacs-fontify--setup-fast-same-p (then)
  "Fast O(config) check whether current buffer setup matches THEN."
  (and (eq (aref then 0) font-lock-keywords)
       (eq (aref then 1) font-lock-keywords-case-fold-search)
       (eq (aref then 2) font-lock-keywords-only)
       (eq (aref then 3) font-lock-fontify-region-function)
       (eq (aref then 4) font-lock-extend-region-functions)
       (eq (aref then 5) font-lock-extra-managed-props)
       (eq (aref then 6) syntax-propertize-function)
       (eq (aref then 7) font-lock-syntactic-face-function)
       (eq (aref then 8) jit-lock-chunk-size)
       (eq (aref then 11) (bound-and-true-p elisp-fontify-semantically))
       (eq (aref then 12) (bound-and-true-p font-lock-fontify-syntactically-function))
       (eq (aref then 13) (bound-and-true-p font-lock-syntactic-keywords))
       (romacs-fontify--syntax-same-p (aref then 9) (syntax-table))
       (romacs-fontify--syntax-same-p (aref then 10) font-lock-syntax-table)
       (romacs-fontify--syntax-same-p (aref then 14) (bound-and-true-p syntax-ppss-table))
       (equal (aref then 15) (romacs-fontify--option-values))))

(defun romacs-fontify--setup-current-p (state)
  "Whether the current buffer's Font Lock setup still matches STATE."
  (or (romacs-fontify--setup-fast-same-p (aref state 6))
      (and (equal (romacs-fontify-fingerprint) (aref state 3))
           (progn (aset state 6 (romacs-fontify--setup)) t))))

(provide 'romacs-fontify-setup)
;;; romacs-fontify-setup.el ends here
