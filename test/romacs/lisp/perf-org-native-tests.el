;;; perf-org-native-tests.el --- Parity tests for Romacs native Rust Org engine -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; Verifies 100% observable GNU Emacs parity between `org-romacs-native-engine'
;; enabled (t) vs disabled (nil) — and runs cleanly on pinned GNU Emacs too —
;; across `org-element-at-point', `org-element-context', `org-element-parse-buffer',
;; `org-element-cache-map', `org-up-heading-safe', `org-end-of-subtree',
;; `font-lock-ensure', edits, narrowing, and indirect buffers.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'org)
(require 'org-element)

(defvar org-romacs-native-engine nil)

(defconst perf-org-native--doc
  "#+TITLE: Native Parity Doc
# Leading comment 1
# Leading comment 2

Intro paragraph with *bold /italic/* and ~code~ and =verb=.

* TODO [#A] Alpha Headline :work:dev:
:PROPERTIES:
:ID: alpha-1
:CUSTOM_ID: cid-alpha
:END:
Paragraph with [[https://example.com/a][Link A]] and <https://example.com/b> and https://example.com/c.

** DONE Sub Alpha :ARCHIVE:
:LOGBOOK:
Note inside drawer.
:END:

#+begin_src emacs-lisp
(defun demo (x)
  (+ x 1))
#+end_src

| *cell1 | cell2* |
|--------+--------|
| v1     | v2     |

-----

* COMMENT Beta Headline [1/2]
#+begin_quote
Quoted *text* line.
#+end_quote

: fixed width 1
: fixed width 2

** Sub Beta
Final paragraph with <<target>> and _under_ +strike+.
"
  "Rich Org doc exercising elements, objects, drawers, blocks, tables, links.")

(defun perf-org-native--elem-sig (el)
  "Return comparable structural signature for Org element or object EL."
  (when el
    (let ((par (org-element-property :parent el)))
      (list (org-element-type el)
            (org-element-begin el)
            (org-element-end el)
            (org-element-contents-begin el)
            (org-element-contents-end el)
            (org-element-property :post-blank el)
            (org-element-property :raw-value el)
            (org-element-property :level el)
            (org-element-property :todo-keyword el)
            (org-element-property :todo-type el)
            (org-element-property :priority el)
            (org-element-property :tags el)
            (org-element-property :commentedp el)
            (org-element-property :archivedp el)
            (org-element-property :key el)
            (org-element-property :value el)
            (org-element-property :language el)
            (org-element-property :type el)
            (org-element-property :raw-link el)
            (when par
              (list (org-element-type par)
                    (org-element-begin par)
                    (org-element-end par)))))))

(defun perf-org-native--scan-lines (text engine-on)
  "Collect `org-element-at-point' signatures for every line of TEXT with ENGINE-ON."
  (let ((org-romacs-native-engine engine-on)
        (inhibit-message t)
        out)
    (with-temp-buffer
      (insert text)
      (org-mode)
      (goto-char (point-min))
      (while (not (eobp))
        (push (perf-org-native--elem-sig (org-element-at-point)) out)
        (forward-line 1))
      (push (perf-org-native--elem-sig (org-element-at-point (point-max))) out))
    (nreverse out)))

(ert-deftest perf-org-native-at-point-parity ()
  "`org-element-at-point' matches GNU line-for-line with native engine on vs off."
  (let ((native (perf-org-native--scan-lines perf-org-native--doc t))
        (gnu (perf-org-native--scan-lines perf-org-native--doc nil)))
    (should (equal native gnu)))
  ;; Leading blank lines at BOB return nil.
  (let ((native (perf-org-native--scan-lines "\n\n* First\nBody.\n" t))
        (gnu (perf-org-native--scan-lines "\n\n* First\nBody.\n" nil)))
    (should (null (car native)))
    (should (equal native gnu))))

(defun perf-org-native--scan-context (text engine-on)
  "Collect `org-element-context' signatures at every char of TEXT with ENGINE-ON."
  (let ((org-romacs-native-engine engine-on)
        (inhibit-message t)
        out)
    (with-temp-buffer
      (insert text)
      (org-mode)
      (goto-char (point-min))
      (while (not (eobp))
        (push (cons (point) (perf-org-native--elem-sig (org-element-context))) out)
        (forward-char 1))
      (push (cons (point) (perf-org-native--elem-sig (org-element-context))) out))
    (nreverse out)))

(ert-deftest perf-org-native-context-parity ()
  "`org-element-context' matches GNU at every character including `last'-at-end."
  (let ((snippet "* Head *bold* ~code~\nPlain *b /i/ b* =v= [[https://a.b][D]] <<t>> [1/2].\n"))
    (should (equal (perf-org-native--scan-context snippet t)
                   (perf-org-native--scan-context snippet nil)))))

(defun perf-org-native--tree-sig (tree)
  "Extract comparable nested (TYPE BEGIN END RAW-VALUE CHILDREN...) from TREE."
  (if (stringp tree)
      (substring-no-properties tree)
    (cons (list (org-element-type tree)
                (org-element-begin tree)
                (org-element-end tree)
                (org-element-property :raw-value tree)
                (org-element-property :level tree)
                (org-element-property :todo-keyword tree)
                (org-element-property :tags tree))
          (mapcar #'perf-org-native--tree-sig (org-element-contents tree)))))

(ert-deftest perf-org-native-parse-buffer-parity ()
  "`org-element-parse-buffer' matches GNU across granularities."
  (dolist (gran '(headline greater-element element object))
    (let ((sigs (mapcar
                 (lambda (on)
                   (let ((org-romacs-native-engine on)
                         (inhibit-message t))
                     (with-temp-buffer
                       (insert perf-org-native--doc)
                       (org-mode)
                       (perf-org-native--tree-sig (org-element-parse-buffer gran)))))
                 '(t nil))))
      (should (equal (car sigs) (cadr sigs))))))

(ert-deftest perf-org-native-parse-org-news-headlines ()
  "`org-element-parse-buffer' with `headline' granularity matches GNU on real ORG-NEWS."
  (let* ((gnu-src (or (getenv "ROMACS_GNU_SOURCE") "/home/thanos/Projects/rust/gnu-emacs-ref"))
         (news (or (let ((f (expand-file-name "etc/ORG-NEWS" default-directory)))
                     (and (file-readable-p f) f))
                   (let ((f (expand-file-name "etc/ORG-NEWS" gnu-src)))
                     (and (file-readable-p f) f)))))
    (when news
      (let ((text (with-temp-buffer
                    (insert-file-contents news)
                    (buffer-string))))
        (let ((sigs (mapcar
                     (lambda (on)
                       (let ((org-romacs-native-engine on)
                             (inhibit-message t))
                         (with-temp-buffer
                           (insert text)
                           (org-mode)
                           (perf-org-native--tree-sig (org-element-parse-buffer 'headline)))))
                     '(t nil))))
          (should (equal (car sigs) (cadr sigs))))))))

(defun perf-org-native--run-cache-maps (engine-on)
  "Exercise `org-element-cache-map' options with ENGINE-ON and return results."
  (let ((org-romacs-native-engine engine-on)
        (inhibit-message t))
    (with-temp-buffer
      (insert perf-org-native--doc)
      (org-mode)
      (let* ((all (org-element-cache-map
                   (lambda (el) (list (org-element-begin el) (org-element-property :raw-value el)
                                      (org-element-property :todo-keyword el)
                                      (org-element-property :tags el)))
                   :granularity 'headline))
             (lim-filtered (org-element-cache-map
                            (lambda (el)
                              (when (string-search "Beta" (org-element-property :raw-value el))
                                (org-element-property :raw-value el)))
                            :granularity 'headline :limit-count 1))
             (re-hl (org-element-cache-map
                     (lambda (el) (org-element-property :raw-value el))
                     :granularity 'headline :next-re "^\\*+ .*Beta" :fail-re "^\\*+ .*Beta"))
             (re-body (org-element-cache-map
                       (lambda (el) (org-element-property :raw-value el))
                       :granularity 'headline :next-re "Quoted" :fail-re "Quoted"))
             (skip-sub (org-element-cache-map
                        (lambda (el)
                          (when (equal (org-element-property :raw-value el) "Alpha Headline")
                            (goto-char (org-element-end el)))
                          (org-element-property :raw-value el))
                        :granularity 'headline)))
        (list all lim-filtered re-hl re-body skip-sub)))))

(ert-deftest perf-org-native-cache-map-parity ()
  "`org-element-cache-map' matches GNU across all options and skips."
  (should (equal (perf-org-native--run-cache-maps t)
                 (perf-org-native--run-cache-maps nil))))

(ert-deftest perf-org-native-cache-map-in-callback-edit ()
  "`org-element-cache-map' handles in-callback edits identically to GNU."
  (let ((res (mapcar
              (lambda (on)
                (let ((org-romacs-native-engine on)
                      (inhibit-message t))
                  (with-temp-buffer
                    (insert "* A\nBody.\n* B\nBody.\n* C\nBody.\n")
                    (org-mode)
                    (org-element-cache-map
                     (lambda (el)
                       (when (equal (org-element-property :raw-value el) "B")
                         (save-excursion
                           (goto-char (org-element-end el))
                           (insert "* B-new\n")))
                       (org-element-property :raw-value el))
                     :granularity 'headline))))
              '(t nil))))
    (should (equal (car res) '("A" "B" "B-new" "C")))
    (should (equal (car res) (cadr res)))))

(defun perf-org-native--nav-results (engine-on)
  "Exercise `org-up-heading-safe' and `org-end-of-subtree' with ENGINE-ON."
  (let ((org-romacs-native-engine engine-on)
        (inhibit-message t)
        out)
    (with-temp-buffer
      (insert perf-org-native--doc)
      (org-mode)
      (dolist (needle '("Intro paragraph" "Sub Alpha" "Note inside" "Sub Beta" "Final paragraph"))
        (goto-char (point-min))
        (search-forward needle)
        (let ((p (point)))
          (push (list (save-excursion (goto-char p) (cons (org-up-heading-safe) (point)))
                      (save-excursion (goto-char p) (org-end-of-subtree t nil))
                      (save-excursion (goto-char p) (org-end-of-subtree t t)))
                out))))
    (nreverse out)))

(ert-deftest perf-org-native-heading-nav-parity ()
  "`org-up-heading-safe' and `org-end-of-subtree' match GNU."
  (should (equal (perf-org-native--nav-results t)
                 (perf-org-native--nav-results nil))))

(ert-deftest perf-org-native-font-lock-parity ()
  "Native `font-lock-ensure' produces GNU-compatible faces, links, and src blocks."
  (let ((org-romacs-native-engine t)
        (inhibit-message t))
    (with-temp-buffer
      (insert perf-org-native--doc)
      (org-mode)
      (font-lock-ensure)
      (goto-char (point-min))
      (search-forward "Alpha Headline")
      (let ((f (get-text-property (match-beginning 0) 'face)))
        (should (memq 'org-level-1 (if (listp f) f (list f)))))
      (search-forward "Link A")
      (should (equal (get-text-property (match-beginning 0) 'help-echo)
                     "LINK: https://example.com/a"))
      (should (eq (get-text-property (- (match-beginning 0) 2) 'invisible) 'org-link))
      (search-forward "defun")
      (let ((f (get-text-property (match-beginning 0) 'face)))
        (should (memq 'font-lock-keyword-face (if (listp f) f (list f))))
        (should (memq 'org-block (if (listp f) f (list f)))))
      (search-forward "cell1")
      (let ((f (get-text-property (match-beginning 0) 'face)))
        (should-not (memq 'bold (if (listp f) f (list f))))))))

(ert-deftest perf-org-native-typing-indirect-and-narrowing ()
  "Top-edit + bottom-query, indirect buffers, and narrowing preserve parity."
  (let ((org-romacs-native-engine t)
        (inhibit-message t)
        (base (generate-new-buffer " *perf-org-native-base*"))
        ind)
    (unwind-protect
        (progn
          (with-current-buffer base
            (insert perf-org-native--doc)
            (org-mode)
            ;; Warm via native read-only `org-map-entries'; Elisp AVL cache stays empty!
            (should (= 4 (length (org-map-entries (lambda () (org-get-heading t t t t))))))
            (when (fboundp 'romacs-org--headlines)
              (should (zerop org-element--cache-size)))
            ;; Edit at top and query at bottom.
            (goto-char (point-min))
            (insert "* Inserted Top\n")
            (let ((el (org-element-at-point (point-max))))
              (should (eq (org-element-type el) 'paragraph)))
            (setq ind (clone-indirect-buffer " *perf-org-native-ind*" nil)))
          (with-current-buffer ind
            (goto-char (point-min))
            (search-forward "* COMMENT Beta")
            (narrow-to-region (line-beginning-position) (point-max))
            (should (equal (org-element-cache-map
                            (lambda (el) (org-element-property :raw-value el))
                            :granularity 'headline :narrow t)
                           '("Beta Headline [1/2]" "Sub Beta")))))
      (when (buffer-live-p ind) (kill-buffer ind))
      (when (buffer-live-p base) (kill-buffer base)))))

(ert-deftest perf-org-native-planning-and-drawer-pre-blank ()
  "Planning lines parse as `planning' (not `paragraph') and drawers set `:pre-blank'."
  (let ((org-romacs-native-engine t)
        (inhibit-message t))
    (with-temp-buffer
      (insert "* H\nSCHEDULED: <2026-01-10 Sat>\nbody text that\ncontinues here\n")
      (org-mode)
      (goto-char (point-min))
      (search-forward "body text")
      (org-fill-paragraph)
      (goto-char (point-min))
      (forward-line 1)
      (should (looking-at-p "SCHEDULED: <2026-01-10 Sat>$"))
      (should (eq (org-element-type (org-element-at-point)) 'planning))
      ;; Direct chunk fontification starting right on the planning line.
      (let ((pb (line-beginning-position))
            (pe (line-end-position)))
        (font-lock-set-defaults)
        (with-silent-modifications (set-text-properties (point-min) (point-max) nil))
        (if (fboundp 'romacs-org--fontify-region)
            (with-silent-modifications
              (romacs-org--fontify-region pb pe (org-romacs-engine--config t)))
          (font-lock-fontify-region pb pe))
        (should (eq (get-text-property pb 'face) 'org-special-keyword))
        (let ((df (get-text-property (+ pb 12) 'face)))
          (should (memq 'org-date (if (listp df) df (list df)))))))
    (with-temp-buffer
      (insert "* H\nDEADLINE: <2026-01-10 Sat>\n:NOTES:\n\nInside.\n:END:\n:EMPTY:\n:END:\n")
      (org-mode)
      (goto-char (point-min))
      (search-forward "DEADLINE:")
      (should (eq (org-element-type (org-element-at-point)) 'planning))
      (let* ((ast (org-element-parse-buffer 'element))
             (sec (car (org-element-contents (car (org-element-contents ast)))))
             (kids (org-element-contents sec)))
        (should (eq (org-element-type (nth 0 kids)) 'planning))
        (should (eq (org-element-type (nth 1 kids)) 'drawer))
        (should (eql (org-element-property :pre-blank (nth 1 kids)) 1))
        (should (eq (org-element-type (nth 2 kids)) 'drawer))
        (should (eql (org-element-property :pre-blank (nth 2 kids)) 0))
        (should-not (org-element-property :contents-begin (nth 2 kids)))))))

(ert-deftest perf-org-native-jit-lock-1500-chunking ()
  "1500-char jit-lock chunks match whole-buffer fontification face-for-face."
  (let ((inhibit-message t)
        (chunked-doc
         (mapconcat (lambda (i)
                      (format "* Heading %d :t%d:\nBody *bold %d* <2026-01-10 Sat> [[https://example.com/%d][L%d]]\n\n"
                              i i i i i))
                    (number-sequence 1 60) "")))
    (let ((faces-of
           (lambda (chunked)
             (let ((org-romacs-native-engine t))
               (with-temp-buffer
                 (insert chunked-doc)
                 (org-mode)
                 (if (not chunked)
                     (font-lock-ensure)
                   (font-lock-set-defaults)
                   (let ((p (point-min)))
                     (while (< p (point-max))
                       (font-lock-fontify-region p (min (point-max) (+ p 1500)))
                       (setq p (+ p 1500)))))
                 (let (out)
                   (goto-char (point-min))
                   (while (< (point) (point-max))
                     (push (get-text-property (point) 'face) out)
                     (forward-char 1))
                   (nreverse out)))))))
      (should (equal (funcall faces-of t) (funcall faces-of nil))))))

(ert-deftest perf-org-native-multiline-emphasis-edit ()
  "Editing inside line 2 of 2-line emphasis re-fontifies both lines cleanly."
  (let ((org-romacs-native-engine t)
        (inhibit-message t))
    (with-temp-buffer
      (insert "Para *bold\nstill bold* tail\n\nother\n")
      (org-mode)
      (font-lock-ensure)
      (goto-char (point-min))
      (search-forward "bold")
      (should (memq 'bold (let ((f (get-text-property (match-beginning 0) 'face)))
                            (if (listp f) f (list f)))))
      (search-forward "bold*")
      (delete-char -1)
      (font-lock-fontify-region (line-beginning-position) (line-end-position))
      (goto-char (point-min))
      (search-forward "bold")
      (should-not (memq 'bold (let ((f (get-text-property (match-beginning 0) 'face)))
                                (if (listp f) f (list f)))))
      (search-forward "still bold")
      (insert "*")
      (when (fboundp 'romacs-org--fontify-region)
        (font-lock-fontify-region (line-beginning-position) (line-end-position))
        (goto-char (point-min))
        (search-forward "bold")
        (should (memq 'bold (let ((f (get-text-property (match-beginning 0) 'face)))
                              (if (listp f) f (list f)))))))))

(ert-deftest perf-org-native-fontify-details-parity ()
  "Verify strike-through, hrule, mouse-face/keymap, footnotes, caption, dt, title."
  (let ((org-romacs-native-engine t)
        (inhibit-message t))
    (with-temp-buffer
      (insert (concat "#+TITLE: My Title\n"
                      "* H :mytag:\n"
                      "Strike +gone+ and <2026-01-10 Sat> and [fn:1].\n"
                      "-----\n"
                      "#+CAPTION: Cap text\n"
                      "- term :: desc\n"
                      "[fn:1] Footnote body.\n"))
      (org-mode)
      (font-lock-ensure)
      (goto-char (point-min))
      (search-forward "My Title")
      (should (eq (get-text-property (point) 'face) 'org-document-title))
      (search-forward ":mytag:")
      (should (eq (get-text-property (match-beginning 0) 'mouse-face) 'highlight))
      (should (eq (get-text-property (match-beginning 0) 'keymap) org-mouse-map))
      (search-forward "gone")
      (should (member '(:strike-through t) (get-text-property (match-beginning 0) 'face)))
      (search-forward "<2026-01-10 Sat>")
      (should (eq (get-text-property (match-beginning 0) 'mouse-face) 'highlight))
      (search-forward "[fn:1]")
      (should (equal (get-text-property (match-beginning 0) 'help-echo) "Footnote reference"))
      (should (eq (get-text-property (match-beginning 0) 'mouse-face) 'highlight))
      (search-forward "-----")
      (should-not (get-text-property (match-beginning 0) 'face))
      (search-forward "Cap text")
      (should (eq (get-text-property (match-beginning 0) 'face) 'org-block))
      (search-forward "::")
      (let ((dtf (get-text-property (match-beginning 0) 'face)))
        (should (memq 'org-list-dt (if (listp dtf) dtf (list dtf)))))
      (search-forward "[fn:1]")
      (should (equal (get-text-property (match-beginning 0) 'help-echo) "Footnote definition")))))

(ert-deftest perf-org-native-context-edge-cases-and-cache-isolation ()
  "Verify `<2026-01-10 <x>`, table at EOB, cache-store-key, and empty Elisp cache."
  (let ((org-romacs-native-engine t)
        (inhibit-message t))
    ;; 1. Timestamp containing `<x>` and table at EOB.
    (with-temp-buffer
      (insert "* H\nSee <2026-01-10 <x> here.\n\n| a | b |\n")
      (org-mode)
      (goto-char (point-min))
      (search-forward "2026")
      (should (eq (org-element-type (org-element-context)) 'timestamp))
      (goto-char (point-max))
      (should (eq (org-element-type (org-element-at-point)) 'table-row)))
    ;; 2. Keywords + planning fallback keep Elisp cache empty; store-key still works.
    (with-temp-buffer
      (insert "#+TITLE: T\n#+LINK: doc https://example.org/%s\n* H\nDEADLINE: <2026-01-10 Sat>\nPara.\n")
      (org-mode)
      (goto-char (point-min))
      (search-forward "DEADLINE:")
      (should (eq (org-element-type (org-element-at-point)) 'planning))
      (when (fboundp 'romacs-org--element-at)
        (should (zerop org-element--cache-size)))
      (goto-char (point-min))
      (search-forward "Para.")
      (org-element-cache-store-key (point) :my-key 'stored-val)
      (should (eq (org-element-cache-get-key (point) :my-key) 'stored-val)))))

(ert-deftest perf-org-native-large-section-multiline-footnote ()
  "A >64 KiB headline-less section preserves multi-paragraph footnote parents."
  (let ((org-romacs-native-engine t)
        (inhibit-message t)
        (filler (apply #'concat (make-list 1400 "Filler paragraph line for >64 KiB section.\n\n"))))
    (with-temp-buffer
      (insert filler "[fn:1] para1\n\npara2\n\n\nAfter.\n")
      (org-mode)
      (goto-char (point-min))
      (search-forward "para2")
      (let ((el (org-element-at-point)))
        (should (eq (org-element-type el) 'paragraph))
        (should (eq (org-element-type (org-element-property :parent el))
                    'footnote-definition))))))

(ert-deftest perf-org-native-nested-block-double-blank-in-list-and-footnote ()
  "Nested blocks with double blank lines in list items and footnotes match GNU."
  (let ((org-romacs-native-engine t)
        (inhibit-message t))
    ;; Both < 64 KiB (n=100) and > 64 KiB (n=1700) sections.
    (dolist (n '(100 1700))
      (with-temp-buffer
        (dotimes (i n)
          (insert (format "Filler paragraph %d with some words here.\n\n" i)))
        (insert "- item\n  #+begin_quote\n  quoted\n\n\n  still quoted\n  #+end_quote\n  after quote\n\nafter\n")
        (org-mode)
        (search-backward "still")
        (should (eq (org-element-type (org-element-property :parent (org-element-at-point)))
                    'quote-block))
        (org-fill-paragraph)
        (should (string-match-p "\n  #\\+end_quote\n" (buffer-string)))
        (goto-char (point-max))
        (search-backward "after quote")
        (should (eq (org-element-type (org-element-property :parent (org-element-at-point)))
                    'item))
        (when (fboundp 'romacs-org--element-at)
          (should (zerop org-element--cache-size)))))
    ;; Footnote definition with quote block (1 blank line stays inside, 2 terminates fn).
    (with-temp-buffer
      (insert "[fn:1] intro\n#+begin_quote\na\n\nb\n#+end_quote\n\nafter fn\n")
      (org-mode)
      (search-backward "after fn")
      (should (eq (org-element-type (org-element-property :parent (org-element-at-point)))
                  'footnote-definition))
      (search-backward "b")
      (should (eq (org-element-type (org-element-property :parent (org-element-at-point)))
                  'quote-block)))
    (with-temp-buffer
      (insert "[fn:1] intro\n#+begin_quote\na\n\n\nb\n#+end_quote\n\nafter fn\n")
      (org-mode)
      (search-backward "after fn")
      (should (eq (org-element-type (org-element-property :parent (org-element-at-point)))
                  'section)))))

(ert-deftest perf-org-native-fontify-nested-src-in-list ()
  "Indented python src block inside a list item fontifies as org-block + python."
  (let ((org-romacs-native-engine t)
        (inhibit-message t)
        (has-face (lambda (pos want)
                    (let ((f (get-text-property pos 'face)))
                      (memq want (if (listp f) f (list f)))))))
    (with-temp-buffer
      (insert "- e\n  #+begin_src python\n  x = a*b*c  # *not bold*\n  #+end_src\n")
      (org-mode)
      (font-lock-ensure)
      (goto-char (point-min))
      (search-forward "#+begin_src")
      (should (funcall has-face (match-beginning 0) 'org-block-begin-line))
      (search-forward "not bold")
      (should (funcall has-face (match-beginning 0) 'org-block))
      (should (funcall has-face (match-beginning 0) 'font-lock-comment-face))
      (should-not (funcall has-face (match-beginning 0) 'bold)))))

(ert-deftest perf-org-native-fontify-nested-elements-in-lists-and-footnotes ()
  "Nested example/table/quote, 2-line emphasis, `- *`, and footnote blocks fontify."
  (let ((org-romacs-native-engine t)
        (inhibit-message t)
        (has-face (lambda (pos want)
                    (let ((f (get-text-property pos 'face)))
                      (memq want (if (listp f) f (list f)))))))
    (with-temp-buffer
      (insert (concat "- e\n  #+begin_example\n  *literal* [[x]]\n  #+end_example\n"
                      "- e\n  | *a* | b |\n  |---+---|\n"
                      "- e\n  #+begin_quote\n  q\n  #+end_quote\n"
                      "- *bold\n  still bold*\n"
                      "- * not-a-heading\n"
                      "[fn:1] intro\n#+begin_example\n*fnlit*\n#+end_example\n"))
      (org-mode)
      (font-lock-ensure)
      (goto-char (point-min))
      (search-forward "literal")
      (should (funcall has-face (match-beginning 0) 'org-block))
      (should-not (funcall has-face (match-beginning 0) 'bold))
      (search-forward "[[x]]")
      (should-not (funcall has-face (match-beginning 0) 'org-link))
      (search-forward "*a*")
      (should (funcall has-face (match-beginning 0) 'bold))
      (should (funcall has-face (match-beginning 0) 'org-table))
      (search-forward "#+begin_quote")
      (should (funcall has-face (match-beginning 0) 'org-block-begin-line))
      (search-forward "still bold")
      (should (funcall has-face (match-beginning 0) 'bold))
      (search-forward "not-a-heading")
      (should-not (funcall has-face (match-beginning 0) 'org-level-1))
      (search-forward "fnlit")
      (should (funcall has-face (match-beginning 0) 'org-block))
      (should-not (funcall has-face (match-beginning 0) 'bold)))))

(ert-deftest perf-org-native-link-abbrevs-pure-and-dynamic ()
  "Pure-string (`%s`, `%h`, prefix) and dynamic (`%(fn)`, symbol) abbrevs match GNU."
  (let ((inhibit-message t))
    (cl-letf (((symbol-function 'perf-org-native--dyn-fn)
               (lambda (tag) (concat "https://dyn.example/" tag))))
      (put 'perf-org-native--dyn-fn 'org-link-abbrev-safe t)
      (unwind-protect
          (let ((run
                 (lambda (native)
                   (let ((org-romacs-native-engine native)
                         (org-link-abbrev-alist
                          '(("s" . "https://s.example/%s")
                            ("h" . "https://h.example/?q=%h")
                            ("p" . "https://p.example/")
                            ("fn" . perf-org-native--dyn-fn)
                            ("tpl" . "https://t.example/%(perf-org-native--dyn-fn)"))))
                     (with-temp-buffer
                       (insert "[[s:a b][S]] [[h:a b][H]] [[p:end][P]] [[fn:ok][F]] [[tpl:ok][T]]\n")
                       (org-mode)
                       (font-lock-ensure)
                       (mapcar (lambda (lbl)
                                 (goto-char (point-min))
                                 (search-forward (concat "][" lbl "]"))
                                 (get-text-property (+ (match-beginning 0) 2) 'help-echo))
                               '("S" "H" "P" "F" "T")))))))
            (let ((nat (funcall run t))
                  (gnu (funcall run nil)))
              (should (equal nat gnu))
              (should (equal (nth 1 nat) "LINK: https://h.example/?q=a%20b"))))
        (put 'perf-org-native--dyn-fn 'org-link-abbrev-safe nil)))))

(ert-deftest perf-org-native-multibyte-and-long-headline ()
  "ORG-01: multibyte chars straddling 256/4096/65536 and >5000-byte headline."
  (let ((inhibit-message t))
    ;; Astra exact repro: 255 ASCII + UTF-8 'é' straddling 256-byte peek.
    (let ((doc256 (concat "* H\n" (make-string 255 ?a) "é\n")))
      (should (equal
               (let ((org-romacs-native-engine t))
                 (with-temp-buffer (insert doc256) (org-mode)
                   (perf-org-native--tree-sig (org-element-parse-buffer 'headline))))
               (let ((org-romacs-native-engine nil))
                 (with-temp-buffer (insert doc256) (org-mode)
                   (perf-org-native--tree-sig (org-element-parse-buffer 'headline)))))))
    ;; Multibyte char straddling 4096 and 65536 + long headline (>5000 bytes) with *bold*.
    (let ((org-romacs-native-engine t))
      (with-temp-buffer
        (insert (make-string 4095 ?a) "é\n\n"
                (make-string 61436 ?b) "é\n\n"
                "* " (make-string 5000 ?x) " *bold*\n")
        (org-mode)
        (font-lock-ensure)
        (goto-char (point-min))
        (search-forward "bold")
        (should (eq (org-element-type (org-element-context)) 'bold))
        (should (eq (org-element-type (org-element-at-point)) 'headline))))))

(ert-deftest perf-org-native-cache-map-ancestry-store-key-and-mutation ()
  "ORG-02: tag inheritance, cache-store-key with element, and cached mutation."
  (let ((inhibit-message t))
    ;; Tag inheritance in both `org-element-cache-map' and `org-map-entries'.
    (dolist (on '(t nil))
      (let ((org-romacs-native-engine on))
        (with-temp-buffer
          (insert "* P :work:\n** C\n")
          (org-mode)
          (should (equal (org-element-cache-map (lambda (el) (org-get-tags el))
                                                :granularity 'headline)
                         '(("work") ("work"))))
          (should (equal (org-map-entries (lambda () (org-get-tags)))
                         '(("work") ("work")))))))
    ;; `org-element-cache-store-key' with element `h' from `org-element-at-point'.
    (let ((org-romacs-native-engine t))
      (with-temp-buffer
        (insert "* H\n")
        (org-mode)
        (let ((h (org-element-at-point 1)))
          (org-element-cache-store-key h 'k 42)
          (should (eql (org-element-cache-get-key 1 'k) 42))
          (should (eql (org-element-cache-get-key h 'k) 42)))))
    ;; `org-element-cache-map' callback mutating element property is visible later.
    (let ((org-romacs-native-engine t))
      (with-temp-buffer
        (insert "* H1\n* H2\n")
        (org-mode)
        (org-element-cache-map
         (lambda (el) (org-element-put-property el :custom-mark 'seen))
         :granularity 'headline)
        (should (eq (org-element-property :custom-mark (org-element-at-point 1)) 'seen))))
    ;; ORG-02a: read-only `org-map-entries' must not leak into nested `org-element-cache-map'.
    (let ((org-romacs-native-engine t))
      (with-temp-buffer
        (insert "* H1\n* H2\n")
        (org-mode)
        (org-map-entries
         (lambda ()
           (when (= (point) 1)
             (org-element-cache-map
              (lambda (h) (org-element-put-property h :nested-mark 'kept))
              :granularity 'headline))))
        (should (eq (org-element-property :nested-mark (org-element-at-point 1)) 'kept))))
    ;; ORG-02b: cross-buffer `org-element-cache-store-key' stores in element's own buffer.
    (let ((org-romacs-native-engine t)
          (buf-a (generate-new-buffer " *org-02b-a*"))
          (buf-b (generate-new-buffer " *org-02b-b*")))
      (unwind-protect
          (let (elem-a)
            (with-current-buffer buf-a
              (insert "* A\n")
              (org-mode)
              (setq elem-a (org-element-at-point 1)))
            (with-current-buffer buf-b
              (insert "* B\n")
              (org-mode)
              (org-element-cache-store-key elem-a 'k 42)
              (should-not (org-element-cache-get-key 1 'k)))
            (with-current-buffer buf-a
              (should (eql (org-element-cache-get-key 1 'k) 42))))
        (when (buffer-live-p buf-a) (kill-buffer buf-a))
        (when (buffer-live-p buf-b) (kill-buffer buf-b))))))

(ert-deftest perf-org-native-cache-map-shortening-edit ()
  "ORG-03: shortening heading line inside callback never skips next heading."
  (let ((inhibit-message t)
        (doc "* AAAAAA\n* B\n* C\n"))
    ;; Direct `org-element-cache-map' (native on vs off).
    (dolist (on '(t nil))
      (let ((org-romacs-native-engine on))
        (with-temp-buffer
          (insert doc)
          (org-mode)
          (should (equal
                   (org-element-cache-map
                    (lambda (el)
                      (let ((title (org-element-property :raw-value el)))
                        (when (equal title "AAAAAA")
                          (delete-region (+ (point) 3) (line-end-position)))
                        title))
                    :granularity 'headline)
                   '("AAAAAA" "B" "C"))))))
    ;; `org-map-entries' (uses native read-only batch loop!).
    (let ((org-romacs-native-engine t))
      (with-temp-buffer
        (insert doc)
        (org-mode)
        (should (equal
                 (org-map-entries
                  (lambda ()
                    (let ((title (org-get-heading t t t t)))
                      (when (equal title "AAAAAA")
                        (delete-region (+ (point) 3) (line-end-position)))
                      title)))
                 '("AAAAAA" "B" "C")))))
    ;; Native `:next-re` loop when `org-romacs-engine--read-only-cache-map' is bound.
    (when (boundp 'org-romacs-engine--read-only-cache-map)
      (let ((org-romacs-native-engine t)
            (org-romacs-engine--read-only-cache-map t))
        (with-temp-buffer
          (insert doc)
          (org-mode)
          (should (equal
                   (org-element-cache-map
                    (lambda (el)
                      (let ((title (org-element-property :raw-value el)))
                        (when (equal title "AAAAAA")
                          (delete-region (+ (point) 3) (line-end-position)))
                        title))
                    :granularity 'headline :next-re "^\\*" :fail-re "B")
                   '("AAAAAA" "B" "C"))))))))

(ert-deftest perf-org-native-nested-special-blocks-100 ()
  "ORG-05: 100 nested special blocks parse and fontify without stack overflow."
  (let ((org-romacs-native-engine t)
        (inhibit-message t)
        (doc (concat (mapconcat (lambda (i) (format "#+begin_b%d\n" i)) (number-sequence 0 99) "")
                     "*bold*\n"
                     (mapconcat (lambda (i) (format "#+end_b%d\n" i)) (nreverse (number-sequence 0 99)) ""))))
    (with-temp-buffer
      (insert doc)
      (org-mode)
      (font-lock-ensure)
      (goto-char (point-min))
      (search-forward "*bold*")
      (let ((f (get-text-property (match-beginning 0) 'face)))
        (should (memq 'bold (if (listp f) f (list f)))))
      (should (eq (org-element-type (org-element-at-point (match-beginning 0))) 'paragraph))
      (let ((tree (org-element-parse-buffer 'object)))
        (should (eq (org-element-type tree) 'org-data)))))
  ;; ORG-05: 100 nested bracket links respect GNU link-in-link restriction.
  (let ((inhibit-message t)
        (ldoc (concat (apply #'concat (make-list 100 "[[x]["))
                      "z"
                      (apply #'concat (make-list 100 "]]"))
                      "\n")))
    (let ((run (lambda (on)
                 (let ((org-romacs-native-engine on))
                   (with-temp-buffer
                     (insert ldoc)
                     (org-mode)
                     (perf-org-native--tree-sig (org-element-parse-buffer 'object)))))))
      (should (equal (funcall run t) (funcall run nil)))))
  ;; ORG-05: emphasis inside link description restores standard object set (link allowed).
  (let ((inhibit-message t)
        (edoc "[[x][a *see <https://example.org> here* b]]\n"))
    (let ((probe (lambda (on)
                   (let ((org-romacs-native-engine on))
                     (with-temp-buffer
                       (insert edoc)
                       (org-mode)
                       (goto-char (point-min))
                       (search-forward "https://example.org")
                       (let ((ctx (org-element-context)))
                         (list (org-element-type ctx)
                               (org-element-property :raw-link ctx)
                               (perf-org-native--tree-sig (org-element-parse-buffer 'object)))))))))
      (let ((nat (funcall probe t))
            (gnu (funcall probe nil)))
        (should (eq (car nat) 'link))
        (should (equal nat gnu))))))

(ert-deftest perf-org-native-link-types-explicit-and-mutable-syntax ()
  "ORG-07: unregistered link types, `:type-explicit-p', and mutable parent syntax."
  (let ((inhibit-message t)
        (doc "[[https://a.com][A]] [[zzunknown:topic]] [[#cid]] [[(ref)]] [[fuzzy]] <https://a.com> https://a.com\n"))
    (let ((collect
           (lambda (on)
             (let ((org-romacs-native-engine on))
               (with-temp-buffer
                 (insert doc)
                 (org-mode)
                 (org-element-map (org-element-parse-buffer) 'link
                   (lambda (l)
                     (list (org-element-property :raw-link l)
                           (org-element-property :type l)
                           (org-element-property :path l)
                           (org-element-property :format l)
                           (org-element-property :type-explicit-p l)))))))))
      (let ((nat (funcall collect t))
            (gnu (funcall collect nil)))
        (should (equal nat gnu))
        (should (equal (nth 1 nat) '("zzunknown:topic" "fuzzy" "zzunknown:topic" bracket nil)))
        (should (eq (nth 4 (nth 0 nat)) t))
        (should (eq (nth 4 (nth 6 nat)) t))))
    ;; Astra exact mutable parent syntax-table descriptor repro.
    (let ((org-romacs-native-engine t))
      (with-temp-buffer
        (insert "xhttps://example.org\n")
        (org-mode)
        (let* ((parent (copy-syntax-table org-mode-syntax-table))
               (entry (list 2))
               (child (make-syntax-table parent)))
          (aset parent ?x entry)
          (set-syntax-table child)
          (goto-char 8)
          (should (eq (org-element-type (org-element-context)) 'paragraph))
          (setcar entry 1)
          (should (eq (org-element-type (org-element-context)) 'link))
          (setcar entry 2)
          (should (eq (org-element-type (org-element-context)) 'paragraph)))))
    ;; ORG-07: `.https://example.org` and `_https://example.org` match plain links.
    (dolist (sample '(".https://example.org\n" "_https://example.org\n"))
      (dolist (on '(t nil))
        (let ((org-romacs-native-engine on))
          (with-temp-buffer
            (insert sample)
            (org-mode)
            (goto-char 8)
            (should (eq (org-element-type (org-element-context)) 'link))))))))

(ert-deftest perf-org-native-highlight-links-and-custom-link-params ()
  "ORG-08: `org-highlight-links' nil and custom `org-link-parameters' fall back."
  (let ((inhibit-message t))
    ;; Astra exact repro: buffer-local and global `org-highlight-links' nil.
    (let ((org-romacs-native-engine t))
      (with-temp-buffer
        (insert "[[https://example.org][Link]]\n")
        (org-mode)
        (setq-local org-highlight-links nil)
        (font-lock-ensure)
        (should-not (get-text-property 5 'help-echo))))
    (let ((org-romacs-native-engine t)
          (org-highlight-links nil))
      (with-temp-buffer
        (insert "[[https://example.org][Link]]\n")
        (org-mode)
        (font-lock-ensure)
        (should-not (get-text-property 5 'help-echo))))
    ;; Custom `:face' and `:activate-func' in `org-link-parameters'.
    (let* ((activated nil)
           (org-romacs-native-engine t)
           (org-link-parameters
            (cons (list "https" :face 'font-lock-warning-face
                        :activate-func (lambda (&rest _) (setq activated t)))
                  org-link-parameters)))
      (with-temp-buffer
        (insert "[[https://example.org][Bar]]\n")
        (org-mode)
        (font-lock-ensure)
        (goto-char (point-min))
        (search-forward "Bar")
        (should (eq (get-text-property (match-beginning 0) 'face) 'font-lock-warning-face))
        (should activated)))))

(ert-deftest perf-org-native-highlight-latex-and-related ()
  "ORG-09: default nil does not style LaTeX; non-nil falls back to GNU."
  (let ((inhibit-message t)
        (doc "Text $x$ and \\(b\\) \\alpha\n\\begin{equation}\n*bold*\n\\end{equation}\n"))
    (let ((faces-of
           (lambda (on hl)
             (let ((org-romacs-native-engine on)
                   (org-highlight-latex-and-related hl))
               (with-temp-buffer
                 (insert doc)
                 (org-mode)
                 (font-lock-ensure)
                 (let (out)
                   (goto-char (point-min))
                   (while (< (point) (point-max))
                     (push (get-text-property (point) 'face) out)
                     (forward-char 1))
                   (nreverse out)))))))
      (should (equal (funcall faces-of t nil) (funcall faces-of nil nil)))
      (should (equal (funcall faces-of t '(latex)) (funcall faces-of nil '(latex)))))))

(ert-deftest perf-org-native-global-properties-and-verse-block ()
  "ORG-10: zeroth-section `:PROPERTIES:' and `verse-block' object children."
  (let ((inhibit-message t))
    ;; Global :PROPERTIES: drawer in zeroth section (with optional leading comment).
    (dolist (doc '(":PROPERTIES:\n:CATEGORY: Work\n:END:\n* H\n"
                   "# comment\n:PROPERTIES:\n:CATEGORY: Work\n:END:\n* H\n"))
      (let ((org-romacs-native-engine t))
        (with-temp-buffer
          (insert doc)
          (org-mode)
          (should (equal (org-element-property :CATEGORY (org-element-parse-buffer 'headline)) "Work"))
          (goto-char (point-min))
          (search-forward "* H")
          (should (equal (org-entry-get-with-inheritance "CATEGORY") "Work"))
          (should (equal (org-map-entries (lambda () (org-entry-get-with-inheritance "CATEGORY")))
                         '("Work"))))))
    ;; Global `#+CATEGORY:` keyword on `org-data' (both resolved and keep-deferred).
    (let ((org-romacs-native-engine t))
      (with-temp-buffer
        (insert "#+CATEGORY: Work\n* H\n")
        (org-mode)
        (should (equal (org-element-property :CATEGORY (org-element-parse-buffer 'headline)) "Work"))
        (should (equal (org-element-property :CATEGORY (org-element-parse-buffer 'headline nil t)) "Work"))))
    ;; Verse block children across granularities + at-point/context.
    (let ((vdoc "#+begin_verse\n*bold*\n#+end_verse\n"))
      (dolist (gran '(greater-element element object))
        (let ((nat (let ((org-romacs-native-engine t))
                     (with-temp-buffer (insert vdoc) (org-mode)
                       (perf-org-native--tree-sig (org-element-parse-buffer gran)))))
              (gnu (let ((org-romacs-native-engine nil))
                     (with-temp-buffer (insert vdoc) (org-mode)
                       (perf-org-native--tree-sig (org-element-parse-buffer gran))))))
          (should (equal nat gnu))))
      (let ((org-romacs-native-engine t))
        (with-temp-buffer
          (insert vdoc)
          (org-mode)
          (goto-char (point-min))
          (search-forward "bold")
          (should (eq (org-element-type (org-element-at-point)) 'verse-block))
          (let ((ctx (org-element-context)))
            (should (eq (org-element-type ctx) 'bold))
            (should (eq (org-element-type (org-element-property :parent ctx)) 'verse-block))))))))

(provide 'perf-org-native-tests)
;;; perf-org-native-tests.el ends here
