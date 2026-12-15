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
            ;; Warm via native engine; Elisp AVL cache stays empty (zero typing hook work!).
            (should (= 4 (length (org-element-cache-map #'identity :granularity 'headline))))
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

(provide 'perf-org-native-tests)
;;; perf-org-native-tests.el ends here
