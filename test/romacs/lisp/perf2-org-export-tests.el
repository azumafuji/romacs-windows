;;; perf2-org-export-tests.el --- Parity & regression tests for Org export caches -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; Verifies GNU Emacs / Org export parity and cache-invalidation safety for
;; table caches, footnote indexing, internal references, ordinals, headline
;; numbering, sibling navigation, and `org-element-ast-map' ignore sets.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'org)
(require 'ox)
(require 'ox-html)
(require 'ox-latex)
(require 'ox-ascii)

(defun perf2-ox--parse-info (org-text &optional backend)
  "Parse ORG-TEXT and return `(TREE . INFO)' ready for export queries."
  (with-temp-buffer
    (insert org-text)
    (org-mode)
    (let* ((be (org-export-get-backend (or backend 'html)))
           (info (org-combine-plists
                  (org-export--get-export-attributes be nil nil t)
                  (org-export--get-buffer-attributes)
                  (org-export-get-environment be nil nil)))
           (tree (org-element-parse-buffer nil nil 'defer)))
      (plist-put info :back-end be)
      (plist-put info :translate-alist (org-export-get-all-transcoders be))
      (plist-put info :exported-data (make-hash-table :test #'eq))
      (org-export--prune-tree tree info)
      (setq info (org-export--collect-tree-properties tree info))
      (cons tree info))))

(defun perf2-ox--export-det (org-text backend &optional subtreep)
  "Export ORG-TEXT deterministically to BACKEND."
  (let ((n 0)
        (org-export-with-author nil)
        (org-export-with-date nil)
        (org-export-with-creator nil)
        (org-html-validation-link nil)
        (org-export-time-stamp-file nil)
        (org-export-use-babel nil))
    (cl-letf (((symbol-function 'org-export-new-reference)
               (lambda (_refs) (cl-incf n))))
      (with-temp-buffer
        (insert org-text)
        (org-mode)
        (when subtreep
          (goto-char (point-min))
          (re-search-forward "^\\* "))
        (org-export-as backend subtreep nil t)))))

;;;; Table borders, colgroups, rowgroups, alignment, width

(ert-deftest perf2-ox-table-borders-and-groups ()
  "Verify borders, rowgroups, colgroups, last-/ wins, and ragged rows."
  (let* ((doc (concat
               "| / | < | > |   |\n"
               "| / |   | < | > |\n"
               "|---+----+----+---|\n"
               "|   | h1 | h2 | h3 |\n"
               "|---+----+----+---|\n"
               "|   | a1 | a2 | a3 | extra |\n"
               "|   | b1 | b2 |\n"
               "|---+----+----+---|\n"))
         (pair (perf2-ox--parse-info doc))
         (tree (car pair))
         (info (cdr pair))
         (tbl (org-element-map tree 'table #'identity info t))
         (rows (org-element-contents tbl))
         (hrow (nth 3 rows))
         (arow (nth 5 rows))
         (brow (nth 6 rows))
         (acells (org-element-contents arow)))
    (should (org-export-table-row-is-special-p (nth 0 rows) info))
    (should (org-export-table-row-is-special-p (nth 1 rows) info))
    (should-not (org-export-table-row-is-special-p hrow info))
    ;; Ignored special row's first cell does not start a colgroup.
    (should-not (org-export-table-cell-starts-colgroup-p
                 (nth 0 (org-element-contents (nth 0 rows))) info))
    ;; Vertical + colgroup borders (col 2 starts with `<', so col 1 has `right').
    (should (equal (org-export-table-cell-borders (nth 1 (org-element-contents hrow)) info)
                   '(right below top above)))
    ;; Last / row has < at col 2, > at col 3 -> col 2 has left, col 3 has right,
    ;; col 4 (ragged extra cell after col 3's >) gets left border!
    (should (equal (org-export-table-cell-borders (nth 1 acells) info)
                   '(right above)))
    (should (equal (org-export-table-cell-borders (nth 2 acells) info)
                   '(left above)))
    (should (equal (org-export-table-cell-borders (nth 3 acells) info)
                   '(right above)))
    (should (equal (org-export-table-cell-borders (nth 4 acells) info)
                   '(left above)))
    (should (equal (org-export-table-cell-borders (nth 1 (org-element-contents brow)) info)
                   '(right bottom below)))
    ;; Rowgroups & colgroups.
    (should (org-export-table-row-starts-rowgroup-p hrow info))
    (should (org-export-table-row-ends-rowgroup-p hrow info))
    (should (org-export-table-row-starts-rowgroup-p arow info))
    (should-not (org-export-table-row-ends-rowgroup-p arow info))
    (should-not (org-export-table-row-starts-rowgroup-p brow info))
    (should (org-export-table-row-ends-rowgroup-p brow info))
    (should (org-export-table-cell-starts-colgroup-p (nth 1 acells) info))
    (should (org-export-table-cell-ends-colgroup-p (nth 1 acells) info))
    (should (org-export-table-cell-starts-colgroup-p (nth 2 acells) info))
    (should (org-export-table-cell-ends-colgroup-p (nth 4 acells) info))
    ;; Exportable addresses skip special col 0.
    (should (equal (org-export-table-cell-address (nth 1 acells) info) '(1 . 0)))
    (should (equal (org-export-table-cell-address (nth 0 acells) info) '(1 . nil)))))

(ert-deftest perf2-ox-table-width-and-alignment-cookies ()
  "First width cookie wins; last alignment cookie wins; numeric fallback works."
  (let* ((doc (concat
               "| <r12> | <c>  | <10> |     |\n"
               "| <l20> | <r8> |      |     |\n"
               "|-------+------+------+-----|\n"
               "| abc   | x    | 10   | foo |\n"
               "| def   | y    |      | bar |\n"
               "| ghi   | z    | 20   |     |\n"))
         (pair (perf2-ox--parse-info doc))
         (tbl (org-element-map (car pair) 'table #'identity (cdr pair) t))
         (info (cdr pair))
         (data-row (nth 3 (org-element-contents tbl)))
         (cells (org-element-contents data-row)))
    ;; Width: FIRST cookie wins per column.
    (should (eql (org-export-table-cell-width (nth 0 cells) info) 12))
    (should (eql (org-export-table-cell-width (nth 1 cells) info) 8))
    (should (eql (org-export-table-cell-width (nth 2 cells) info) 10))
    (should (eq (org-export-table-cell-width (nth 3 cells) info) nil))
    ;; Alignment: LAST alignment cookie wins; col 2 has only width <10>, so
    ;; numeric deduction yields right (10, empty-after-num, 20 -> 100% numbers).
    (should (eq (org-export-table-cell-alignment (nth 0 cells) info) 'left))
    (should (eq (org-export-table-cell-alignment (nth 1 cells) info) 'right))
    (should (eq (org-export-table-cell-alignment (nth 2 cells) info) 'right))
    (should (eq (org-export-table-cell-alignment (nth 3 cells) info) 'left))))

(ert-deftest perf2-ox-table-cache-invalidation ()
  "Mutating `:ignore-list' or table rows invalidates per-table cache."
  (let* ((doc "| a | b |\n| c | d |\n")
         (pair (perf2-ox--parse-info doc))
         (info (cdr pair))
         (tbl (org-element-map (car pair) 'table #'identity info t))
         (r0 (nth 0 (org-element-contents tbl)))
         (c0 (nth 0 (org-element-contents r0)))
         (c1 (nth 1 (org-element-contents r0))))
    (should (org-export-table-cell-starts-colgroup-p c0 info))
    (should-not (org-export-table-cell-starts-colgroup-p c1 info))
    ;; Ignoring c0 makes c1 the first non-ignored cell of r0.
    (plist-put info :ignore-list (cons c0 (plist-get info :ignore-list)))
    (should (org-export-table-cell-starts-colgroup-p c1 info))
    (should (equal (org-export-table-cell-address c1 info) '(0 . 0)))
    ;; Mutating table contents (dropping row 1) updates bottom border on row 0.
    (should (equal (org-export-table-cell-borders c0 info) '(top)))
    (org-element-set-contents tbl r0)
    (should (equal (org-export-table-cell-borders c0 info) '(bottom top)))))

;;;; Footnotes: named, anonymous, repeated, nested, body-first, subtree

(ert-deftest perf2-ox-footnotes-nested-and-body-first ()
  "Verify numbering and first-reference with nested refs and body-first."
  (let* ((doc (concat
               "* Section 1\n"
               "First[fn:a], anon[fn::inline1], second[fn:b], repeat[fn:a].\n\n"
               "* Section 2\n"
               "Subtree[fn:b] and[fn::inline2].\n\n"
               "* Footnotes\n\n"
               "[fn:a] Def A referencing[fn:c].\n\n"
               "[fn:b] Def B.\n\n"
               "[fn:c] Def C.\n"))
         (pair (perf2-ox--parse-info doc))
         (tree (car pair))
         (info (cdr pair))
         (refs (org-element-map tree 'footnote-reference #'identity info nil
                                'footnote-definition))
         (ref-a1 (nth 0 refs))
         (ref-an1 (nth 1 refs))
         (ref-b1 (nth 2 refs))
         (ref-a2 (nth 3 refs))
         (ref-b2 (nth 4 refs))
         (ref-an2 (nth 5 refs))
         (defs (org-element-map tree 'footnote-definition #'identity info))
         (def-c (nth 2 defs))
         (sec2 (nth 1 (org-element-map tree 'headline #'identity info))))
    ;; Default (body-first nil): a=1, nested c=2, anon1=3, b=4, anon2=5.
    (should (= (org-export-get-footnote-number ref-a1 info) 1))
    (should (= (org-export-get-footnote-number def-c info) 2))
    (should (= (org-export-get-footnote-number ref-an1 info) 3))
    (should (= (org-export-get-footnote-number ref-b1 info) 4))
    (should (= (org-export-get-footnote-number ref-a2 info) 1))
    (should (= (org-export-get-footnote-number ref-an2 info) 5))
    ;; body-first t: a=1, anon1=2, b=3, anon2=4, nested c=5!
    (should (= (org-export-get-footnote-number ref-a1 info nil t) 1))
    (should (= (org-export-get-footnote-number ref-an1 info nil t) 2))
    (should (= (org-export-get-footnote-number ref-b1 info nil t) 3))
    (should (= (org-export-get-footnote-number ref-an2 info nil t) 4))
    (should (= (org-export-get-footnote-number def-c info nil t) 5))
    ;; First-reference checks.
    (should (org-export-footnote-first-reference-p ref-a1 info))
    (should-not (org-export-footnote-first-reference-p ref-a2 info))
    (should (org-export-footnote-first-reference-p ref-an1 info))
    (should (org-export-footnote-first-reference-p ref-b1 info))
    (should-not (org-export-footnote-first-reference-p ref-b2 info))
    ;; Subtree scope (Section 2 only): ref-b2 is 1 and first-ref in sec2!
    (should (= (org-export-get-footnote-number ref-b2 info sec2) 1))
    (should (= (org-export-get-footnote-number ref-an2 info sec2) 2))
    (should (org-export-footnote-first-reference-p ref-b2 info sec2))))

(ert-deftest perf2-ox-footnotes-missing-and-install ()
  "Subtree export pulls missing and nested definitions cleanly."
  (let ((doc (concat
              "* Exported\n"
              "Uses[fn:outer] and repeats[fn:outer].\n\n"
              "* Footnotes\n"
              "[fn:outer] Outer cites[fn:inner].\n\n"
              "[fn:inner] Inner text.\n")))
    (let ((org-footnote-section "Footnotes")
          (html (perf2-ox--export-det doc 'html t)))
      (should (string-match-p "Outer cites" html))
      (should (string-match-p "Inner text" html)))
    (let ((org-footnote-section nil)
          (html (perf2-ox--export-det doc 'html t)))
      (should (string-match-p "Outer cites" html))
      (should (string-match-p "Inner text" html)))))

;;;; Internal references, ordinals, headline numbering, siblings, ast-map

(ert-deftest perf2-ox-references-mutation-and-with-backend ()
  "Reference cache stays synced with direct mutation and `org-export-with-backend'."
  (let* ((doc "* H1\nText.\n* H2\nMore.\n")
         (pair (perf2-ox--parse-info doc))
         (tree (car pair))
         (info (cdr pair))
         (hls (org-element-map tree 'headline #'identity info))
         (h1 (nth 0 hls))
         (h2 (nth 1 hls))
         (r1 (org-export-get-reference h1 info)))
    (should (equal r1 (org-export-get-reference h1 info)))
    (should (equal (car (rassq h1 (plist-get info :internal-references))) r1))
    ;; Direct external mutation of `:internal-references' invalidates sidecar.
    (plist-put info :internal-references
               (cons (cons "custom-ref" h2)
                     (plist-get info :internal-references)))
    (should (equal (org-export-get-reference h2 info) "custom-ref"))
    ;; Replacing with nil resets cache cleanly.
    (plist-put info :internal-references nil)
    (let ((r1-new (org-export-get-reference h1 info)))
      (should (string-prefix-p "org" r1-new))
      (should (equal (org-export-get-reference h1 info) r1-new)))
    ;; `org-export-with-backend' propagates new references back to INFO.
    (let* ((dummy (org-export-create-backend
                   :transcoders
                   `((headline . ,(lambda (h _c i)
                                    (org-export-get-reference h i))))))
           (r2 (org-export-with-backend dummy h2 "body" info)))
      (should (equal (car (rassq h2 (plist-get info :internal-references))) r2))
      (should (equal (org-export-get-reference h2 info) r2)))))

(ert-deftest perf2-ox-ordinals-and-headline-numbering ()
  "Verify ordinals with predicates/types/ignore and headline numbering cache."
  (let* ((doc (concat
               "* H1\n"
               "#+CAPTION: Cap T1\n| a | b |\n\n"
               "| c | d |\n\n"
               "#+CAPTION: Cap T2\n| e | f |\n\n"
               "#+CAPTION: Cap S1\n#+begin_src emacs-lisp\n1\n#+end_src\n\n"
               "* H2\n:PROPERTIES:\n:UNNUMBERED: t\n:END:\n\n"
               "* H3\n"))
         (pair (perf2-ox--parse-info doc))
         (tree (car pair))
         (info (cdr pair))
         (tbls (org-element-map tree 'table #'identity info))
         (src (org-element-map tree 'src-block #'identity info t))
         (hls (org-element-map tree 'headline #'identity info)))
    ;; Ordinals without predicate.
    (should (= (org-export-get-ordinal (nth 0 tbls) info) 1))
    (should (= (org-export-get-ordinal (nth 1 tbls) info) 2))
    (should (= (org-export-get-ordinal (nth 2 tbls) info) 3))
    ;; Ordinals with caption predicate.
    (should (= (org-export-get-ordinal (nth 0 tbls) info nil #'org-html--has-caption-p) 1))
    (should (null (org-export-get-ordinal (nth 1 tbls) info nil #'org-html--has-caption-p)))
    (should (= (org-export-get-ordinal (nth 2 tbls) info nil #'org-html--has-caption-p) 2))
    ;; Ordinals combining multiple types.
    (should (= (org-export-get-ordinal src info '(table) #'org-html--has-caption-p) 3))
    ;; Ignore-list mutation invalidates ordinal cache.
    (plist-put info :ignore-list (cons (nth 0 tbls) (plist-get info :ignore-list)))
    (should (= (org-export-get-ordinal (nth 2 tbls) info nil #'org-html--has-caption-p) 1))
    ;; Headline numbering + external mutation.
    (should (equal (org-export-get-headline-number (nth 0 hls) info) '(1)))
    (should (null (org-export-get-headline-number (nth 1 hls) info)))
    (should (equal (org-export-get-headline-number (nth 2 hls) info) '(2)))
    (plist-put info :headline-numbering (list (cons (nth 0 hls) '(9 9))))
    (should (equal (org-export-get-headline-number (nth 0 hls) info) '(9 9)))))

(ert-deftest perf2-ox-siblings-and-ast-map-ignore ()
  "Verify sibling navigation (large/small/n/ignored/dups) and `org-element-ast-map'."
  (let* ((doc (mapconcat (lambda (i) (format "Para %d.\n" i))
                         (number-sequence 1 20) "\n"))
         (pair (perf2-ox--parse-info doc))
         (tree (car pair))
         (info (cdr pair))
         (paras (org-element-map tree 'paragraph #'identity info))
         (ignored (cl-loop for i from 1 to 17 by 2 collect (nth i paras))))
    (plist-put info :ignore-list ignored)
    ;; Next/prev skip ignored items and preserve exact return order.
    (should (eq (org-export-get-next-element (nth 0 paras) info) (nth 2 paras)))
    (should (eq (org-export-get-previous-element (nth 4 paras) info) (nth 2 paras)))
    (should (equal (org-export-get-previous-element (nth 6 paras) info 2)
                   (list (nth 2 paras) (nth 4 paras))))
    (should (equal (org-export-get-next-element (nth 0 paras) info 2)
                   (list (nth 2 paras) (nth 4 paras))))
    (should (null (org-export-get-previous-element (nth 6 paras) info 0)))
    (should (null (org-export-get-next-element (nth 0 paras) info 0)))
    ;; `org-element-ast-map' with large list, mutated list, and optional hash-table ignore.
    (let ((kept (org-element-ast-map tree 'paragraph #'identity ignored)))
      (should (= (length kept) 11))
      (when (boundp 'org-element-ast--ignore-cache)
        (let ((ht (make-hash-table :test #'eq)))
          (dolist (el ignored) (puthash el t ht))
          (should (equal kept (org-element-ast-map tree 'paragraph #'identity ht)))))
      ;; Truncating list invalidates weak cache.
      (let ((mut (copy-sequence ignored)))
        (should (= (length (org-element-ast-map tree 'paragraph #'identity mut)) 11))
        (setcdr mut nil)
        (should (= (length (org-element-ast-map tree 'paragraph #'identity mut)) 19))))))

(ert-deftest perf2-ox-full-export-backends-smoke ()
  "Complex document with tables, footnotes, refs, and ordinals exports cleanly."
  (let ((doc (concat
              "#+TITLE: Full Parity\n#+OPTIONS: toc:t num:t\n\n"
              "* First Heading\n"
              "Ref [[*Second Heading][H2]] and [[tbl-1]] and[fn:f1] and[fn::anon].\n\n"
              "#+CAPTION: Complex Table\n#+NAME: tbl-1\n"
              "| / | < | > |   |\n"
              "|   | <l10> | <r> | <c> |\n"
              "|---+-------+-----+-----|\n"
              "|   | alpha | 100 | mid |\n"
              "|---+-------+-----+-----|\n"
              "|   | beta  | 200 | end |\n\n"
              "* Second Heading\n"
              "Repeat[fn:f1] and target <<tgt1>>.\n\n"
              "* Footnotes\n\n"
              "[fn:f1] Footnote one with nested[fn:f2].\n\n"
              "[fn:f2] Nested footnote.\n")))
    (dolist (be '(html latex ascii))
      (let ((out (perf2-ox--export-det doc be)))
        (should (stringp out))
        (should (string-match-p "Complex Table" out))
        (should (string-match-p "Nested footnote" out))))))

(ert-deftest perf2-ox-edge-cases-nil-info-crossrefs-dups ()
  "Verify nil INFO, `:crossrefs' reuse/collision, and duplicate sibling elements."
  (let* ((doc (concat "| / | < | > |\n|   | <l10> | <r> |\n"
                      "|---+-------+-----|\n|   | a | 1 |\n"))
         (pair (perf2-ox--parse-info doc))
         (tbl (org-element-map (car pair) 'table #'identity (cdr pair) t))
         (drow (nth 3 (org-element-contents tbl)))
         (c1 (nth 1 (org-element-contents drow))))
    ;; Nil INFO queries work without error.
    (should (org-export-table-row-is-special-p (nth 0 (org-element-contents tbl)) nil))
    (should (equal (org-export-table-cell-borders c1 nil) '(left bottom top above)))
    (should (eql (org-export-table-cell-width c1 nil) 10))
    (should (eq (org-export-get-previous-element c1 nil)
                (nth 0 (org-element-contents drow))))
    (should (eq (org-export-get-next-element c1 nil)
                (nth 2 (org-element-contents drow)))))
  ;; `:crossrefs' reuse + collision avoidance on duplicate titles.
  (let* ((pair (perf2-ox--parse-info "* Same\n* Same\n"))
         (hls (org-element-map (car pair) 'headline #'identity (cdr pair)))
         (info (cdr pair))
         (cell (car (org-export-search-cells (nth 0 hls)))))
    (plist-put info :crossrefs (list (cons cell #x1234567)))
    (should (equal (org-export-get-reference (nth 0 hls) info) "org1234567"))
    (should-not (equal (org-export-get-reference (nth 1 hls) info) "org1234567")))
  ;; Duplicate `eq' sibling: prev finds last occurrence, next finds first.
  (let* ((dup (copy-sequence "dup"))
         (p (org-element-create 'paragraph nil
                                "0" "1" "2" "3" dup "5" "6" "7" dup "9" "10"))
         (info (list :ignore-list nil)))
    (dolist (el (org-element-contents p))
      (org-element-put-property el :parent p))
    (should (equal (org-export-get-previous-element dup info) "7"))
    (should (equal (org-export-get-next-element dup info) "5"))))

(provide 'perf2-org-export-tests)
;;; perf2-org-export-tests.el ends here
