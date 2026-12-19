;;; org-romacs-engine.el --- Native Rust Org-mode engine wiring -*- lexical-binding: t; -*-

;; Copyright (C) 2026 Free Software Foundation, Inc.
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; Bridges Org-mode to Romacs's native pure-Rust `TextBody.org' structural
;; index, single-pass bulk fontifier, O(log N) heading navigation/queries,
;; and local/region AST builders (`crates/romacs-vm/src/prims/org.rs').
;;
;; Preserves 100% GNU Emacs observable parity: whenever custom font-lock
;; hooks, link abbreviations, inlinetasks, odd-levels-only, alphabetical
;; list bullets, unibyte buffers, or exotic AST constructs are encountered,
;; calls fall back cleanly to GNU Org's Elisp implementation.

;;; Code:

(require 'org-macs)

(defgroup org-romacs-engine nil
  "Native Rust Org-mode engine integration."
  :group 'org
  :prefix "org-romacs-")

;;;###autoload
(defcustom org-romacs-native-engine t
  "When non-nil, accelerate Org-mode with Romacs's native Rust engine.
Controls native fontification, O(log N) heading navigation and queries,
zero-hook typing when the Elisp element cache is empty, and fast local
`org-element-at-point' / `org-element-context' / `org-element-parse-buffer'."
  :type 'boolean
  :group 'org-romacs-engine)

(defvar org-odd-levels-only)
(defvar org-not-done-keywords)
(defvar org-done-keywords)
(defvar org-link-parameters)
(defvar org-highlight-latex-and-related)
(defvar org-romacs-engine--read-only-cache-map nil
  "Non-nil inside read-only callers like `org-scan-tags' where native
headline mapping is safe without exposing cached element identity.
For agenda planning, [SCHEDULED FIRST LAST] limits the candidate days.")
(defvar org-hide-leading-stars)
(defvar org-hide-macro-markers)
(defvar org-hide-emphasis-markers)
(defvar org-link-descriptive)
(defvar org-fontify-quote-and-verse-blocks)
(defvar org-block-faces)
(defvar org-fontify-done-headline)
(defvar org-fontify-todo-headline)
(defvar org-fontify-whole-heading-line)
(defvar org-fontify-whole-block-delimiter-line)
(defvar org-mouse-map)
(defvar org-archive-tag)
(defvar org-footnote-section)
(defvar org-font-lock-hook)
(defvar org-font-lock-set-keywords-hook)
(defvar org-font-lock-keywords)
(defvar org-pretty-entities)
(defvar org-link-abbrev-alist)
(defvar org-link-abbrev-alist-local)
(defvar org-link-translation-function)
(defvar org-target-link-regexp)
(defvar org-tag-groups-alist)
(defvar org-todo-keyword-faces)
(defvar org-priority-faces)
(defvar org-tag-faces)
(defvar org-emphasis-alist)
(defvar org-highlight-links)
(defvar org-src-fontify-natively)
(defvar org-src-block-faces)
(defvar org-src-lang-modes)
(defvar org-element--cache-size)
(defvar org-element--cache-sync-requests)
(defvar org-element--cache-map-statistics)
(defvar org-element--headline-deferred)
(defvar org-element--get-global-node-properties)
(defvar org-element-cache-map-continue-from)
(defvar font-lock-keywords)
(defvar font-lock-keywords-alist)
(defvar font-lock-keywords-case-fold-search)
(defvar font-lock-fontify-region-function)
(defvar font-lock-extend-region-functions)

(declare-function org-presentation-blocks--info "org-presentation-blocks" (key hash value))
(declare-function org-presentation-blocks--properties "org-presentation-blocks" (beg end line-end))
(declare-function romacs-org--fontify-region "org.rs" (beg end config))
(declare-function romacs-org--headlines "org.rs" (&optional beg end filter-str max-count mode config))
(declare-function romacs-org--next-planning "org.rs" (pos scheduled first last))
(declare-function romacs-org--heading-nav "org.rs" (op pos))
(declare-function romacs-org--element-at "org.rs" (pos &optional config))
(declare-function romacs-org--context-at "org.rs" (pos &optional element config))
(declare-function romacs-org--parse-region "org.rs" (beg end granularity &optional config))
(declare-function romacs-treesit-code-language-p "romacs-treesit-code" (language))
(declare-function romacs-treesit-fontify-code "romacs-treesit-code" (language block-beg block-end &optional start end replace))
(declare-function org-activate-links "org" (limit))
(declare-function org-link-types "ol" ())
(declare-function org-element-at-point "org-element" (&optional epom cached-only))
(declare-function org-element-cache-map "org-element" (func &rest args))
(declare-function org-src-font-lock-fontify-block "org-src" (lang start end))
(declare-function org-back-to-heading-or-point-min "org" (&optional invisible-ok))
(declare-function org-element-type "org-element-ast" (node &optional anonymous))
(declare-function org-element-begin "org-element" (node))
(declare-function org-element-end "org-element" (node))
(declare-function org-element-properties-resolve "org-element-ast" (node &optional force-undefer))
(declare-function org-element-property "org-element-ast" (property node &optional dflt force-undefer))

(defvar-local org-romacs-engine--base-kw-len nil
  "Number of default `org-font-lock-keywords' when font-lock was initialized.")

(defconst org-romacs-engine--ts-lang-aliases
  '(("rs" . rust) ("py" . python) ("python3" . python) ("sh" . bash)
    ("shell" . bash) ("zsh" . bash) ("js" . javascript) ("jsx" . javascript)
    ("ts" . typescript) ("c++" . cpp) ("cc" . cpp) ("yml" . yaml))
  "Lower-case Org src language aliases mapped to tree-sitter language symbols.")

(defconst org-romacs-engine--standard-extenders
  '(font-lock-extend-region-wholelines
    font-lock-extend-region-multiline
    org-fontify-extend-region)
  "Standard `font-lock-extend-region-functions' handled natively.")

(defconst org-romacs-engine--supported-highlight-links
  '(bracket angle plain radio tag date footnote)
  "Full `org-highlight-links' set handled natively by the Rust fontifier.")

;;;; Eligibility & Configuration

;;;###autoload
(defun org-romacs-engine--active-p ()
  "Return non-nil when the native Rust Org engine is eligible in current buffer."
  (and org-romacs-native-engine
       (fboundp 'romacs-org--fontify-region)
       (derived-mode-p 'org-mode)
       enable-multibyte-characters
       (not (bound-and-true-p org-odd-levels-only))
       ;; The native scanner knows only GNU's default numeric bullets.
       (not (bound-and-true-p org-list-allow-alphabetical))
       (not (featurep 'org-inlinetask))))

(defun org-romacs-engine--link-abbrev-p ()
  "Return non-nil when link abbreviation or translation rules are active."
  (or (bound-and-true-p org-link-abbrev-alist)
      (bound-and-true-p org-link-abbrev-alist-local)
      (bound-and-true-p org-link-translation-function)))

(defun org-romacs-engine--default-keywords-p ()
  "Return non-nil when `font-lock-keywords' has not been extended externally."
  (and org-romacs-engine--base-kw-len
       (not (assq major-mode font-lock-keywords-alist))
       (if (eq (car-safe font-lock-keywords) t)
           (and (consp (cdr font-lock-keywords))
                (= (length (cadr font-lock-keywords))
                   org-romacs-engine--base-kw-len))
         (= (length font-lock-keywords) org-romacs-engine--base-kw-len))))

(defun org-romacs-engine--standard-extenders-p ()
  "Return non-nil when `font-lock-extend-region-functions' has no custom hooks."
  (let ((fns (bound-and-true-p font-lock-extend-region-functions))
        (ok t))
    (while (and ok fns)
      (unless (memq (pop fns) org-romacs-engine--standard-extenders)
        (setq ok nil)))
    ok))

(defun org-romacs-engine--standard-link-params-p ()
  "Return non-nil when no `org-link-parameters' entry overrides link display."
  (let ((params (bound-and-true-p org-link-parameters))
        (ok t))
    (while (and ok params)
      (let ((plist (cdr (pop params))))
        (when (or (plist-member plist :face)
                  (plist-member plist :help-echo)
                  (plist-member plist :keymap)
                  (plist-member plist :mouse-face)
                  (plist-member plist :htmlize-link)
                  (plist-member plist :display)
                  (plist-member plist :activate-func))
          (setq ok nil))))
    ok))

(defun org-romacs-engine--full-highlight-links-p ()
  "Return non-nil when `org-highlight-links' matches the full supported set."
  (let ((cur (bound-and-true-p org-highlight-links)))
    (and (listp cur)
         (= (length cur) (length org-romacs-engine--supported-highlight-links))
         (let ((rem org-romacs-engine--supported-highlight-links)
               (ok t))
           (while (and ok rem)
             (unless (memq (pop rem) cur)
               (setq ok nil)))
           ok))))

(defun org-romacs-engine--fontify-eligible-p ()
  "Return non-nil when native Rust fontification preserves exact Org parity."
  (and (org-romacs-engine--active-p)
       (null org-block-faces)
       (null (bound-and-true-p org-hidden-keywords))
       (org-romacs-engine--default-keywords-p)
       (org-romacs-engine--standard-extenders-p)
       (org-romacs-engine--standard-link-params-p)
       (org-romacs-engine--full-highlight-links-p)
       (null org-font-lock-hook)
       (null org-font-lock-set-keywords-hook)
       (null org-pretty-entities)
       (null (bound-and-true-p org-hide-macro-markers))
       (null (bound-and-true-p org-target-link-regexp))
       (null (bound-and-true-p org-link-translation-function))
       (null (bound-and-true-p org-highlight-latex-and-related))
       (null org-tag-groups-alist)
       (null org-todo-keyword-faces)
       (null org-priority-faces)
       (null org-tag-faces)
       (null font-lock-keywords-case-fold-search)
       (equal org-emphasis-alist (default-value 'org-emphasis-alist))))

(defun org-romacs-engine-fontify-settings ()
  "Return display and face settings for comparing Font Lock workers."
  (list (org-romacs-engine--fontify-flags)
        (bound-and-true-p org-pretty-entities)
        (bound-and-true-p org-src-fontify-natively)
        (bound-and-true-p org-todo-keyword-faces)
        (bound-and-true-p org-done-keywords)
        (bound-and-true-p org-faces-easy-properties)
        (bound-and-true-p org-priority-faces)
        (bound-and-true-p org-tag-faces)))

(defun org-romacs-engine--fontify-flags ()
  "Pack buffer-local Org fontification booleans into an integer bitmask."
  (logior (if (bound-and-true-p org-hide-leading-stars) 1 0)
          (if (bound-and-true-p org-hide-emphasis-markers) 2 0)
          (if (bound-and-true-p org-link-descriptive) 4 0)
          (if (bound-and-true-p org-fontify-quote-and-verse-blocks) 8 0)
          (if (bound-and-true-p org-fontify-done-headline) 16 0)
          (if (bound-and-true-p org-fontify-todo-headline) 32 0)
          (if (bound-and-true-p org-fontify-whole-heading-line) 64 0)
          (if (or (not (boundp 'org-fontify-whole-block-delimiter-line))
                  org-fontify-whole-block-delimiter-line)
              128 0)
          (if (bound-and-true-p org-display--active) 256 0)))

(defun org-romacs-engine--partition-link-abbrevs ()
  "Split active link abbrevs into `(PURE-ALIST . DYNAMIC-KEYS)'."
  (let ((all (append (bound-and-true-p org-link-abbrev-alist-local)
                     (bound-and-true-p org-link-abbrev-alist)))
        seen pure dyn)
    (dolist (entry all)
      (let ((k (car-safe entry))
            (v (cdr-safe entry)))
        (when (and (stringp k) (not (member k seen)))
          (push k seen)
          (if (and (stringp v) (not (string-match-p "%(" v)))
              (push (cons k v) pure)
            (push k dyn)))))
    (cons (nreverse pure) (nreverse dyn))))

(defun org-romacs-engine--config (&optional for-fontify pure-abbrevs)
  "Build the 11-slot CONFIG vector for `romacs-org--*' primitives."
  (vector (bound-and-true-p org-not-done-keywords)
          (bound-and-true-p org-done-keywords)
          (and (fboundp 'org-link-types) (org-link-types))
          (if for-fontify (org-romacs-engine--fontify-flags) 0)
          nil
          (and for-fontify (boundp 'org-mouse-map) org-mouse-map)
          (and (boundp 'org-archive-tag) org-archive-tag)
          (and (boundp 'org-footnote-section) org-footnote-section)
          (and (boundp 'org-element--headline-deferred)
               org-element--headline-deferred)
          pure-abbrevs
          (and (boundp 'org-element--get-global-node-properties)
               org-element--get-global-node-properties)))

;;;; Font-Lock Wiring

;;;###autoload
(defun org-romacs-engine--setup-font-lock ()
  "Route both fontifiers through Org so presentation can change at run time."
  (setq-local org-romacs-engine--base-kw-len (length org-font-lock-keywords))
  (setq-local font-lock-fontify-region-function #'org-romacs-engine--fontify-region))

(defun org-romacs-engine--treesit-lang (lang)
  "Return tree-sitter language symbol for Org src LANG, or nil if unavailable."
  (when (and lang (not (string-empty-p lang))
             (not org-src-block-faces)
             (fboundp 'romacs-treesit-code-language-p))
    (let* ((key (downcase lang))
           (custom-mode (cdr (assoc lang org-src-lang-modes)))
           (sym (or (cdr (assoc key org-romacs-engine--ts-lang-aliases))
                    (intern key))))
      (when (and (not (and custom-mode
                           (not (memq custom-mode '(c c++ sh shell bash python rust js javascript typescript json css html yaml go java ruby)))))
                 (romacs-treesit-code-language-p sym))
        sym))))

(defun org-romacs-engine--fontify-src (lang beg end)
  "Fontify one source body from BEG to END using LANG."
  (when (and org-src-fontify-natively (< beg end))
    (require 'org-src)
    (let ((ts (and lang (require 'romacs-treesit-code nil t)
                   (not (save-excursion (goto-char beg) (search-forward "\t" end t)))
                   (org-romacs-engine--treesit-lang lang))))
      (if ts
          (romacs-treesit-fontify-code ts beg end)
        (org-src-font-lock-fontify-block (or lang "") beg end)))
    (put-text-property beg end 'src-block t)))

(defun org-romacs-engine--fontify-spans (records)
  "Apply syntax and presentation to the native fontifier's RECORDS."
  (dolist (span records)
    (pcase (car span)
      (:block
       (pcase-let ((`(,_ ,type ,_ ,_ ,lang ,body ,close ,_) span))
         (when (member type '("export" "example"))
           (org-romacs-engine--fontify-src lang body close)))
       (apply #'org--fontify-block-end (cdr span)))
      (:info (apply #'org-presentation-blocks--info (cdr span)))
      (:properties (apply #'org-presentation-blocks--properties (cdr span)))
      (lang (org-romacs-engine--fontify-src lang (nth 1 span) (nth 2 span))))))

(defun org-romacs-engine--extend-fontify-region (beg end)
  "Widen fontify bounds BEG..END to whole lines, multiline spans, and emphasis."
  (save-excursion
    (save-match-data
      (let ((pmin (point-min))
            (pmax (point-max)))
        (goto-char (max pmin (min beg pmax)))
        (setq beg (line-beginning-position))
        (goto-char (max beg (min end pmax)))
        (when (or (= beg end) (not (bolp)))
          (setq end (min pmax (line-beginning-position 2))))
        (when (and (> beg pmin) (get-text-property (1- beg) 'font-lock-multiline))
          (goto-char (or (previous-single-property-change beg 'font-lock-multiline nil pmin) pmin))
          (setq beg (line-beginning-position)))
        (when (and (> end pmin) (< end pmax)
                   (get-text-property (1- end) 'font-lock-multiline)
                   (get-text-property end 'font-lock-multiline))
          (goto-char (or (next-single-property-change end 'font-lock-multiline nil pmax) pmax))
          (setq end (if (bolp) (point) (min pmax (line-beginning-position 2)))))
        (when (> beg pmin)
          (goto-char beg)
          (when (and (zerop (forward-line -1)) (not (looking-at-p "^[ \t]*$")))
            (setq beg (point))))
        (when (< end pmax)
          (goto-char end)
          (unless (looking-at-p "^[ \t]*$")
            (setq end (min pmax (line-beginning-position 2)))))
        (cons beg end)))))

(defun org-romacs-engine--expand-abbrev-links (start stop dyn-keys)
  "Re-activate dynamic abbreviated links matching DYN-KEYS in START..STOP."
  (when dyn-keys
    (let ((re (concat "\\[\\[" (regexp-opt dyn-keys) "\\(?::\\|\\]\\)")))
      (save-excursion
        (save-match-data
          (goto-char start)
          (while (re-search-forward re stop t)
            (goto-char (match-beginning 0))
            (unless (org-activate-links (min stop (line-end-position)))
              (goto-char (match-end 0)))))))))

;;;###autoload
(defun org-romacs-engine--fontify-region (beg end &optional loudly)
  "Fontify Org region BEG..END via Rust, falling back to default font-lock."
  (let ((bounds (if (org-romacs-engine--fontify-eligible-p)
                    (org-romacs-engine--fontify-native beg end)
                  (font-lock-default-fontify-region beg end loudly))))
    (when (bound-and-true-p org-display--active)
      (org-display--finish (cadr bounds) (cddr bounds)))
    bounds))

(defun org-romacs-engine--fontify-native (beg end)
  "Fontify BEG to END with the native engine, returning jit-lock bounds."
  (with-silent-modifications
    (pcase-let* ((`(,w-beg . ,w-end) (org-romacs-engine--extend-fontify-region beg end))
                 (`(,pure-abbrevs . ,dyn-keys) (org-romacs-engine--partition-link-abbrevs))
                 (`(,start ,stop . ,blocks)
                  (romacs-org--fontify-region w-beg w-end (org-romacs-engine--config t pure-abbrevs))))
      (when (bound-and-true-p org-display--active)
        (org-display--clear start stop))
      (when dyn-keys
        (org-romacs-engine--expand-abbrev-links start stop dyn-keys))
      (remove-text-properties start stop '(src-block nil syntax-table nil))
      (org-romacs-engine--fontify-spans blocks)
      `(jit-lock-bounds ,start . ,stop))))

;;;; Zero-Hook Typing Guard

;;;###autoload
(defun org-romacs-engine--skip-cache-hooks-p ()
  "Return non-nil when Elisp cache change hooks can be skipped in O(1)."
  (and (org-romacs-engine--active-p)
       (zerop org-element--cache-size)
       (null org-element--cache-sync-requests)))

(defun org-romacs-engine--element-buffer (node)
  "Return the buffer recorded on Org syntax NODE or its ancestors, or nil."
  (let ((cur node) buf)
    (while (and cur (not buf))
      (setq buf (org-element-property :buffer cur)
            cur (org-element-property :parent cur)))
    buf))

;;;###autoload
(defun org-romacs-engine--resolve-cache-element (epom)
  "Resolve EPOM to the canonical cached element in its owning buffer's cache."
  (let ((org-romacs-native-engine nil)
        (type (org-element-type epom t)))
    (if (and type (org-element-begin epom))
        (let ((raw-buf (org-romacs-engine--element-buffer epom)))
          (if (and raw-buf (not (buffer-live-p raw-buf)))
              epom
            (with-current-buffer (or raw-buf (current-buffer))
              (let ((cached (org-element-at-point (org-element-begin epom) 'cached-only)))
                (while (and cached (not (eq cached epom)))
                  (setq cached (org-element-property :parent cached)))
                (if (eq cached epom)
                    epom
                  (let ((cur (org-element-at-point (org-element-begin epom))))
                    (while (and cur (not (eq (org-element-type cur) type)))
                      (setq cur (org-element-property :parent cur)))
                    (or cur epom)))))))
      (org-element-at-point epom))))

;;;; O(log N) Element / Context / Parse-Buffer Wiring

(defun org-romacs-engine--cache-empty-p ()
  "Return non-nil when the base buffer's Elisp `org-element' cache is empty."
  (org-with-base-buffer nil
    (and (zerop (or (bound-and-true-p org-element--cache-size) 0))
         (null (bound-and-true-p org-element--cache-sync-requests)))))

;;;###autoload
(defun org-romacs-engine--at-point (epom cached-only)
  "Native fast path for `org-element-at-point' at EPOM.
Return `fallback' when CACHED-ONLY or ineligible."
  (if (or cached-only
          (not (org-romacs-engine--active-p))
          (not (org-romacs-engine--cache-empty-p)))
      'fallback
    (let ((pos (or epom (point))))
      (if (or (< pos (point-min)) (> pos (point-max)))
          'fallback
        (romacs-org--element-at pos (org-romacs-engine--config))))))

;;;###autoload
(defun org-romacs-engine--context (element)
  "Native fast path for `org-element-context'; return `fallback' if ineligible."
  (if (or (not (org-romacs-engine--active-p))
          (bound-and-true-p org-target-link-regexp)
          (not (org-romacs-engine--cache-empty-p)))
      'fallback
    (let ((res (romacs-org--context-at (point) element (org-romacs-engine--config))))
      (if (and (not (eq res 'fallback))
               (org-romacs-engine--link-abbrev-p)
               (eq (org-element-type res) 'link))
          'fallback
        res))))

(defun org-romacs-engine--resolve-deferred (node)
  "Resolve any deferred `org-data' and `headline' properties in NODE in place."
  (let ((stack (list node)))
    (while stack
      (let* ((cur (pop stack))
             (type (car-safe cur)))
        (when (memq type '(org-data headline))
          (org-element-properties-resolve cur t)
          (dolist (child (cddr cur))
            (when (eq (car-safe child) 'headline)
              (push child stack))))))))

;;;###autoload
(defun org-romacs-engine--parse-buffer (granularity visible-only keep-deferred)
  "Native fast path for `org-element-parse-buffer' at GRANULARITY.
Return `fallback' when VISIBLE-ONLY or ineligible; KEEP-DEFERRED keeps thunks."
  (if (or visible-only
          (not (org-romacs-engine--active-p))
          (and (memq granularity '(nil object))
               (or (org-romacs-engine--link-abbrev-p)
                   (bound-and-true-p org-target-link-regexp))))
      'fallback
    (let ((res (romacs-org--parse-region
                (point-min) (point-max) granularity (org-romacs-engine--config))))
      (if (eq res 'fallback)
          'fallback
        (unless keep-deferred
          (org-romacs-engine--resolve-deferred res))
        res))))

;;;; O(log N) Heading Navigation Wiring

(defun org-romacs-engine--match-heading-at (pos limit)
  "Match an Org heading at POS before LIMIT, setting match data on success."
  (save-excursion
    (save-restriction
      (narrow-to-region (point-min) limit)
      (goto-char pos)
      (looking-at "^\\*+ "))))

(defun org-romacs-engine--before-first-heading-p ()
  "Native O(log N) implementation of `org-before-first-heading-p'.
Caller must ensure `org--nav-index-eligible-p' holds."
  (if (and (boundp 'org-element--cache-non-modifying-commands)
           (memq this-command org-element--cache-non-modifying-commands))
      (let ((h (romacs-org--heading-nav 'at-or-before (point))))
        (or (null h) (< (car h) (point-min))))
    (let* ((pmin (point-min))
           (eol (line-end-position))
           (h (romacs-org--heading-nav 'at-or-before eol)))
      (not
       (or (and h (>= (car h) pmin)
                (or (org-romacs-engine--match-heading-at (car h) eol)
                    (let ((prev (romacs-org--heading-nav 'prev (car h))))
                      (and prev (>= prev pmin)
                           (org-romacs-engine--match-heading-at prev eol)))))
           (and (> pmin 1)
                (org-romacs-engine--match-heading-at pmin eol)))))))

(defun org-romacs-engine--back-to-heading (&optional invisible-ok)
  "Native O(log N) ancestor search for `org-back-to-heading'.
Assumes point is at line start and not already at a matching heading.
Return t when moved to a matching heading, nil when none exists, or
`fallback' when an invisible ancestor reaches level 255."
  (let ((orig (point))
        (h (romacs-org--heading-nav 'at-or-before (point)))
        found)
    (while (and h (not found))
      (goto-char (car h))
      (cond
       ((or invisible-ok (not (org-invisible-p)))
        (setq found t))
       ((>= (nth 2 h) 255)
        (goto-char orig)
        (setq found 'fallback))
       (t
        (setq h (romacs-org--heading-nav 'parent (car h))))))
    found))

;;;###autoload
(defun org-romacs-engine--up-heading-safe ()
  "Native O(log N) implementation of `org-up-heading-safe'."
  (let* ((pmin (point-min))
         (cur (romacs-org--heading-nav 'at-or-before (point)))
         (par (and cur (romacs-org--heading-nav 'parent (car cur)))))
    (cond
     ((and par (<= pmin (car par)))
      (goto-char (car par))
      (nth 2 par))
     ((and cur (<= pmin (car cur)))
      (goto-char (car cur))
      nil)
     (t nil))))

;;;###autoload
(defun org-romacs-engine--end-of-subtree (&optional invisible-ok to-heading)
  "Native O(log N) implementation of `org-end-of-subtree' (when ELEMENT is nil)."
  (org-back-to-heading-or-point-min invisible-ok)
  (let ((cur (romacs-org--heading-nav 'at-or-before (point))))
    (if (and cur (= (car cur) (point)))
        (goto-char (min (point-max) (nth 1 cur)))
      (goto-char (point-max))))
  (unless to-heading
    (when (memq (preceding-char) '(?\n ?\^M))
      (forward-char -1)
      (skip-chars-backward "\n\r\t ")))
  (point))

;;;; O(log N) `org-element-cache-map' Headline Fast Path

(defun org-romacs-engine--map-start-pos (from-pos orig-restrict)
  "Compute starting buffer position for native headline cache-map."
  (cond
   ((null from-pos) (point-min))
   (orig-restrict
    (let ((h (romacs-org--heading-nav 'at-or-before from-pos)))
      (if (and h (>= (car h) (point-min))) (car h) from-pos)))
   (t
    (let ((h (romacs-org--heading-nav 'at-or-before from-pos)))
      (if (and h (<= (car h) from-pos) (<= from-pos (nth 3 h)))
          (car h)
        from-pos)))))

(defun org-romacs-engine--next-planning-heading (cur to-pos re window)
  "Find a headline matching RE in [CUR, TO-POS) within planning WINDOW."
  (let (section found)
    (while (and (not found) (< cur to-pos)
                (setq section (romacs-org--next-planning
                               cur (aref window 0) (aref window 1) (aref window 2))))
      (when (and (>= (car section) cur) (< (car section) to-pos))
        (goto-char (car section))
        (when (re-search-forward re (min to-pos (cdr section)) t)
          (setq found (romacs-org--heading-nav 'at-or-before (match-beginning 0)))))
      (setq cur (cdr section)))
    found))

(defun org-romacs-engine--map-re-loop (func next-re fail-re start to-pos limit-count cfg window)
  "Run native headline cache-map with NEXT-RE / FAIL-RE without building Elisp AVL."
  (let ((cur start) (last-match t) (count 0) (next-mk (make-marker)) result done fallback ran)
    (unwind-protect
        (while (and (not done) (< cur (min (point-max) (marker-position to-pos))))
          (let* ((to-val (min (point-max) (marker-position to-pos)))
                 (re (if last-match next-re fail-re))
                 (h (if window
                        (org-romacs-engine--next-planning-heading cur to-val re window)
                      (org-romacs-engine--next-re-heading cur to-val re))))
            (if (null h)
                (setq done t)
              (let* ((hbeg (car h))
                     (nodes (romacs-org--headlines hbeg (1+ hbeg) nil 1 'nodes cfg)))
                (if (eq nodes 'fallback)
                    (setq fallback t done t)
                  (let ((org-element-cache-map-continue-from nil) res)
                    (goto-char hbeg)
                    (set-marker next-mk (min (point-max) (1+ (line-end-position))))
                    (setq ran t res (save-match-data (funcall func (car nodes))))
                    (setq last-match (not (null res)))
                    (when res
                      (push res result)
                      (setq count (1+ count))
                      (when (and limit-count (>= count limit-count)) (setq done t)))
                    (setq cur (org-romacs-engine--map-advance hbeg (marker-position next-mk)))))))))
      (set-marker next-mk nil))
    (org-romacs-engine--map-finish fallback ran result func cur to-pos next-re fail-re limit-count count)))

(defun org-romacs-engine--map-finish (fallback ran result func cur to-pos next-re fail-re limit-count count)
  "Finalize native cache-map result, delegating to Elisp on FALLBACK."
  (cond
   ((not fallback) (cons :done (nreverse result)))
   ((not ran) nil)
   (t
    (let ((org-romacs-engine--read-only-cache-map nil)
          (rem (and limit-count (- limit-count count))))
      (cons :done (nconc (nreverse result)
                         (org-element-cache-map func :granularity 'headline
                                                :next-re next-re :fail-re fail-re
                                                :from-pos cur :to-pos to-pos
                                                :limit-count rem :narrow t)))))))

(defun org-romacs-engine--next-re-heading (cur to-pos re)
  "Find next heading at or after CUR before TO-POS matching optional RE."
  (if (null re)
      (let ((h (romacs-org--heading-nav 'at-or-before cur)))
        (if (and h (= (car h) cur))
            h
          (let ((nxt (romacs-org--heading-nav 'next cur)))
            (and nxt (< nxt to-pos) (romacs-org--heading-nav 'at-or-before nxt)))))
    (goto-char cur)
    (let (found)
      (while (and (not found) (< (point) to-pos) (re-search-forward re to-pos t))
        (let ((h (romacs-org--heading-nav 'at-or-before (match-beginning 0))))
          (cond
           ((and h (>= (car h) cur) (< (car h) to-pos))
            (setq found h))
           (h
            (let ((nxt (romacs-org--heading-nav 'next (car h))))
              (goto-char (if (and nxt (< nxt to-pos)) nxt to-pos)))))))
      found)))

(defconst org-romacs-engine--map-max-batch 64
  "Maximum headline AST nodes materialized per native map batch.")

(defun org-romacs-engine--map-advance (hbeg next-pos)
  "Compute next search position after mapping headline at HBEG with NEXT-POS."
  (cond
   (org-element-cache-map-continue-from
    (max (point-min) org-element-cache-map-continue-from))
   ((> (point) next-pos) (point))
   (t (max next-pos (1+ hbeg)))))

(defun org-romacs-engine--map-next-batch-size (batch-size skipped)
  "Return next bounded batch size from BATCH-SIZE and SKIPPED."
  (if skipped
      1
    (min (* batch-size 2) org-romacs-engine--map-max-batch)))

(defun org-romacs-engine--map-visit-node (func el hbeg-mk next-mk)
  "Visit headline EL with FUNC, returning `(RES NEXT-POS MUTATED CONTINUE)'."
  (let ((hbeg (org-element-begin el))
        (tic (buffer-chars-modified-tick))
        (org-element-cache-map-continue-from nil)
        res next-pos)
    (goto-char hbeg)
    (set-marker hbeg-mk hbeg)
    (set-marker next-mk (min (point-max) (1+ (line-end-position))))
    (setq res (save-match-data (funcall func el))
          next-pos (marker-position next-mk))
    (list res next-pos
          (not (eq tic (buffer-chars-modified-tick)))
          org-element-cache-map-continue-from)))

(defun org-romacs-engine--map-run-batch (func nodes limit-count count result hbeg-mk next-mk)
  "Run FUNC across NODES up to LIMIT-COUNT, returning batch outcome plist."
  (let ((fetched 0) last-beg last-next skip-to restarted skipped done ran cur)
    (while (and nodes (not done) (not restarted))
      (let* ((el (pop nodes))
             (hbeg (org-element-begin el)))
        (setq fetched (1+ fetched) last-beg hbeg)
        (if (and skip-to (< hbeg skip-to))
            (setq skipped t)
          (pcase-let ((`(,res ,next-pos ,mutated ,continue-from)
                       (org-romacs-engine--map-visit-node func el hbeg-mk next-mk)))
            (setq skip-to nil ran t last-next next-pos)
            (when res
              (push res result)
              (setq count (1+ count))
              (when (and limit-count (>= count limit-count)) (setq done t)))
            (unless done
              (let ((org-element-cache-map-continue-from continue-from))
                (cond
                 (mutated
                  (setq cur (org-romacs-engine--map-advance (marker-position hbeg-mk) next-pos)
                        restarted t))
                 (continue-from (setq skip-to continue-from))
                 ((> (point) next-pos) (setq skip-to (point))))))))))
    (let ((after (max (1+ (or last-beg 0)) (or last-next 0))))
      (when (and (not restarted) skip-to (> skip-to after))
        (setq skipped t))
      (unless (or restarted done (null last-beg))
        (setq cur (max after (or skip-to 0)))))
    (list :cur cur :count count :result result :fetched fetched
          :restarted restarted :skipped skipped :done done :ran ran)))

(defun org-romacs-engine--map-batch-loop (func start to-pos filter-re limit-count cfg)
  "Run bounded batched Rust headline cache-map from START to TO-POS marker."
  (let ((cur start) (batch-size 1) (count 0)
        (hbeg-mk (make-marker)) (next-mk (make-marker))
        result done fallback ran)
    (unwind-protect
        (while (and (not done) (< cur (min (point-max) (marker-position to-pos))))
          (let* ((to-val (min (point-max) (marker-position to-pos)))
                 (nodes (romacs-org--headlines cur to-val filter-re batch-size 'nodes cfg)))
            (cond
             ((eq nodes 'fallback) (setq fallback t done t))
             ((null nodes) (setq done t))
             (t
              (let ((step (org-romacs-engine--map-run-batch
                           func nodes limit-count count result hbeg-mk next-mk)))
                (setq count (plist-get step :count)
                      result (plist-get step :result)
                      ran (or ran (plist-get step :ran))
                      done (plist-get step :done))
                (cond
                 (done nil)
                 ((plist-get step :restarted)
                  (setq cur (plist-get step :cur)
                        batch-size 1))
                 ((< (plist-get step :fetched) batch-size)
                  (setq done t))
                 (t
                  (setq cur (plist-get step :cur)
                        batch-size (org-romacs-engine--map-next-batch-size
                                    batch-size (plist-get step :skipped))))))))))
      (set-marker hbeg-mk nil)
      (set-marker next-mk nil))
    (org-romacs-engine--map-finish fallback ran result func cur to-pos filter-re filter-re limit-count count)))

;;;###autoload
(defun org-romacs-engine--cache-map
    (func granularity restrict-elements next-re fail-re from-pos to-pos after-element limit-count narrow)
  "Native Rust fast path for headline `org-element-cache-map'.
Returns `(:done . RESULT)' when handled, or nil to fall back to Elisp."
  (when (and org-romacs-engine--read-only-cache-map
             (org-romacs-engine--active-p)
             (not (bound-and-true-p org-element--cache-map-statistics))
             (not after-element)
             (memq granularity '(headline headline+inlinetask))
             (or (null restrict-elements)
                 (equal restrict-elements '(headline))
                 (equal restrict-elements '(headline inlinetask))))
    (let ((window (and (vectorp org-romacs-engine--read-only-cache-map)
                       org-romacs-engine--read-only-cache-map))
          (org-romacs-engine--read-only-cache-map nil))
      (save-excursion
        (save-restriction
          (unless narrow (widen))
          (let* ((start (org-romacs-engine--map-start-pos from-pos restrict-elements))
                 (cfg (org-romacs-engine--config))
                 (hl-re-p (and (stringp next-re) (string-prefix-p "^\\*" next-re))))
            (cond
             ((and (null next-re) (null fail-re))
              (org-romacs-engine--map-batch-loop func start to-pos nil limit-count cfg))
             ((and hl-re-p (equal next-re fail-re))
              (org-romacs-engine--map-batch-loop func start to-pos next-re limit-count cfg))
             (t
              (org-romacs-engine--map-re-loop func next-re fail-re start to-pos limit-count cfg window)))))))))

(provide 'org-romacs-engine)
;;; org-romacs-engine.el ends here
