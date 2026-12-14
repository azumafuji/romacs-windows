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
  "Subtree export pulls missing and nested definitions with exact placement."
  (let ((doc (concat
              "* Exported\n"
              "Uses[fn:outer] and repeats[fn:outer].\n\n"
              "* Footnotes\n"
              "[fn:outer] Outer cites[fn:inner].\n\n"
              "[fn:inner] Inner text.\n")))
    (let* ((org-footnote-section "Footnotes")
           (html (perf2-ox--export-det doc 'html t)))
      (should (string-match-p "Outer cites" html))
      (should (string-match-p "Inner text" html)))
    (let* ((org-footnote-section nil)
           (html (perf2-ox--export-det doc 'html t)))
      (should (string-match-p "Outer cites" html))
      (should (string-match-p "Inner text" html)))
    ;; Verify `org-export--install-footnote-definitions' placement for both modes.
    (let* ((org-footnote-section "Footnotes")
           (tree (with-temp-buffer
                   (insert "* S1\nText[fn:x].\n")
                   (org-mode)
                   (org-element-parse-buffer)))
           (def (org-element-create 'footnote-definition '(:label "x") "Def.")))
      (org-export--install-footnote-definitions (list def) tree)
      (should (org-element-map tree 'headline
                (lambda (h) (org-element-property :footnote-section-p h)) nil t)))
    (let* ((org-footnote-section nil)
           (tree (with-temp-buffer
                   (insert "* S1\nText[fn:x].\n")
                   (org-mode)
                   (org-element-parse-buffer)))
           (sec (org-element-map tree 'section #'identity nil t))
           (def (org-element-create 'footnote-definition '(:label "x") "Def.")))
      (org-export--install-footnote-definitions (list def) tree)
      (should (memq def (org-element-contents sec))))))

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
      (when (fboundp 'org-export--ignore-for-ast-map)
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
  ;; Duplicate `eq' sibling: prev finds last occurrence, next finds first,
  ;; AND unique elements after a duplicate still resolve cleanly.
  (let* ((dup (copy-sequence "dup"))
         (last10 (copy-sequence "10"))
         (p (org-element-create 'paragraph nil
                                "0" "1" "2" "3" dup "5" "6" "7" dup "9" last10)))
    (dolist (el (org-element-contents p))
      (org-element-put-property el :parent p))
    (dolist (info (list (list :ignore-list nil)
                        (list :ignore-list nil :org-export--transcoding t)))
      (should (equal (org-export-get-previous-element dup info) "7"))
      (should (equal (org-export-get-next-element dup info) "5"))
      (should (equal (org-export-get-previous-element last10 info) "9"))
      (should (null (org-export-get-next-element last10 info))))))

(ert-deftest perf2-ox-prune-special-col-and-adopt-filter ()
  "Pruning a cell into empty updates special-col detection; parse-tree filter adopt works."
  (let* ((doc "#+OPTIONS: f:nil\n\n| [fn::gone] | a |\n| ! | SECRET |\n| # | OK |\n")
         (html (perf2-ox--export-det doc 'html)))
    (should-not (string-match-p "SECRET" html))
    (should-not (string-match-p ">!<" html))
    (should-not (string-match-p ">#<" html))
    (should (string-match-p "OK" html)))
  (let* ((org-export-filter-parse-tree-functions
          (list (lambda (tree _be _info)
                  (let* ((tbl (org-element-map tree 'table #'identity nil t))
                         (row (org-element-create
                               'table-row '(:type standard)
                               (org-element-create 'table-cell nil "x")
                               (org-element-create 'table-cell nil "99"))))
                    (org-element-adopt tbl row))
                  tree)))
         (html (perf2-ox--export-det "| a | 1 |\n| b | 2 |\n" 'html)))
    (should (string-match-p ">99<" html))
    (should (string-match-p "org-right" html))))

(ert-deftest perf2-ox-footnote-inline-nested-anon-number ()
  "Anonymous footnote nested inside inline def keeps its first number."
  (let* ((doc "One[fn:a] two[fn:a:see[fn::nested]] three[fn::after].\n")
         (pair (perf2-ox--parse-info doc))
         (tree (car pair))
         (info (cdr pair))
         (refs (org-element-map tree 'footnote-reference #'identity info)))
    (should (equal (mapcar (lambda (r) (org-export-get-footnote-number r info)) refs)
                   '(1 1 2 4)))
    (plist-put info :org-export--transcoding t)
    (should (equal (mapcar (lambda (r) (org-export-get-footnote-number r info)) refs)
                   '(1 1 2 4)))))

(ert-deftest perf2-ox-table-alignment-order-and-nil-info ()
  "Lazy per-column alignment preserves GNU transcode order and nil INFO safety."
  ;; 1. Alignment with info=nil on cookied column must not call `org-export-data'.
  (let* ((pair (perf2-ox--parse-info "| <r> |   |\n| x | y |\n"))
         (tbl (org-element-map (car pair) 'table #'identity (cdr pair) t))
         (c0 (nth 0 (org-element-contents (nth 1 (org-element-contents tbl))))))
    (should (eq (org-export-table-cell-alignment c0 nil) 'right)))
  ;; 2. Column-order transcoding preserves stateful plain-text filter & crossrefs order.
  (let* ((seq 0)
         (org-export-filter-plain-text-functions
          (list (lambda (text _be _info)
                  (if (string-match-p "\\`[a-z]\\'" text)
                      (format "%s%d" text (cl-incf seq))
                    text))))
         (html (perf2-ox--export-det "| a | b |\n| c | d |\n" 'html)))
    (should (string-match-p "a1.*b3.*c2.*d4" (replace-regexp-in-string "\n" " " html))))
  ;; 3. Duplicate targets with `:crossrefs' assign ref in column order.
  (let* ((org-export-with-author nil) (org-export-with-date nil)
         (org-export-with-creator nil) (org-html-validation-link nil)
         (org-export-time-stamp-file nil) (org-export-use-babel nil)
         (n 0)
         (html
          (cl-letf (((symbol-function 'org-export-new-reference)
                     (lambda (_refs) (cl-incf n))))
            (org-export-string-as
             "| a | <<same>> |\n| <<same>> | d |\n\n[[same]]\n"
             'html t '(:crossrefs (((target "SAME") . 42)))))))
    (should (string-match-p
             "a</td>.*id=\"org0000001\".*id=\"org000002a\".*>d<"
             (replace-regexp-in-string "\n" " " html)))))

(ert-deftest perf2-ox-mutable-ignore-list-and-tree-extract ()
  "In-place `delq'/`setcdr' on `:ignore-list' and `org-element-extract' stay coherent."
  (let* ((doc (mapconcat (lambda (i) (format "P%d.\n" i)) (number-sequence 1 11) "\n"))
         (pair (perf2-ox--parse-info doc))
         (tree (car pair))
         (info (cdr pair))
         (ps (org-element-map tree 'paragraph #'identity info))
         (ig (cl-subseq ps 0 9)))
    (plist-put info :ignore-list ig)
    (should (= (length (org-element-ast-map tree 'paragraph #'identity ig)) 2))
    (should (= (org-export-get-ordinal (nth 9 ps) info) 1))
    ;; In-place delq of 5th item (interior cell).
    (delq (nth 4 ps) ig)
    (should (= (length (org-element-ast-map tree 'paragraph #'identity ig)) 3))
    (should (= (org-export-get-ordinal (nth 9 ps) info) 2)))
  ;; Extracting a footnote updates numbering of remaining footnotes.
  (let* ((pair (perf2-ox--parse-info "first[fn::first] second[fn::second].\n"))
         (tree (car pair)) (info (cdr pair))
         (refs (org-element-map tree 'footnote-reference #'identity info)))
    (should (= (org-export-get-footnote-number (nth 1 refs) info) 2))
    (org-element-extract (nth 0 refs))
    (should (= (org-export-get-footnote-number (nth 1 refs) info) 1))))

(ert-deftest perf2-ox-ordinal-predicate-options-and-short-circuit ()
  "Ordinals reflect option changes and never call predicate past ELEMENT."
  ;; 1. Option change on standalone INFO is immediately respected.
  (let* ((pair (perf2-ox--parse-info "[[file:pic.png]]\n"))
         (tree (car pair)) (info (cdr pair))
         (lnk (org-element-map tree 'link #'identity info t)))
    (should (= (org-export-get-ordinal lnk info nil #'org-html-standalone-image-p) 1))
    (plist-put info :html-inline-image-rules '(("file" . "\\.jpg\\'")))
    (should (null (org-export-get-ordinal lnk info nil #'org-html-standalone-image-p))))
  ;; 2. Predicate signaling on 2nd table must not abort query for 1st table.
  (let* ((pair (perf2-ox--parse-info "| a |\n\n| b |\n"))
         (tree (car pair)) (info (cdr pair))
         (tbls (org-element-map tree 'table #'identity info))
         (t1 (nth 0 tbls)) (t2 (nth 1 tbls))
         (pred (lambda (el _i) (when (eq el t2) (error "boom")) t)))
    (should (= (org-export-get-ordinal t1 info nil pred) 1))
    (plist-put info :org-export--transcoding t)
    (should (= (org-export-get-ordinal t1 info nil pred) 1))))

(ert-deftest perf2-ox-inplace-alist-mutations ()
  "In-place `setcar'/`setcdr' on ref/crossref/headline alists stay authoritative."
  (let* ((pair (perf2-ox--parse-info "* H1\n* H2\n"))
         (tree (car pair)) (info (cdr pair))
         (hls (org-element-map tree 'headline #'identity info))
         (h1 (nth 0 hls)) (h2 (nth 1 hls))
         (ref-cell (cons "old" h1))
         (xref-cell (cons (car (org-export-search-cells h2)) 42)))
    (plist-put info :internal-references (list ref-cell))
    (plist-put info :crossrefs (list xref-cell))
    (should (equal (org-export-get-reference h1 info) "old"))
    ;; In-place setcar claims "org000002a"; h2 must NOT collide with it.
    (setcar ref-cell "org000002a")
    (should-not (equal (org-export-get-reference h2 info) "org000002a"))
    ;; In-place setcdr on `:crossrefs' and `:headline-numbering'.
    (plist-put info :internal-references nil)
    (setcdr xref-cell #x99)
    (should (equal (org-export-get-reference h2 info) "org0000099"))
    (let* ((hl-pair (assq h1 (plist-get info :headline-numbering))))
      (should (equal (org-export-get-headline-number h1 info) '(1)))
      (setcdr hl-pair '(7 7))
      (should (equal (org-export-get-headline-number h1 info) '(7 7))))))

(ert-deftest perf2-ox-circular-ignore-list ()
  "Circular `:ignore-list' signals `circular-list' instead of hanging."
  (let* ((pair (perf2-ox--parse-info "P1.\n\nP2.\n"))
         (tree (car pair)) (info (cdr pair))
         (ps (org-element-map tree 'paragraph #'identity info))
         (circ (list 'a 'b)))
    (setcdr (last circ) circ)
    (plist-put info :ignore-list circ)
    (should-error (org-element-ast-map tree 'paragraph #'identity circ)
                  :type 'circular-list)
    (should-error (org-export-get-previous-element (nth 1 ps) info)
                  :type 'circular-list)
    (plist-put info :org-export--transcoding t)
    (should-error (org-export-get-previous-element (nth 1 ps) info)
                  :type 'circular-list)))

(ert-deftest perf2-ox-filter-headline-ref-and-numbering-mutation ()
  "Headline filter `setcar'/`setcdr' on refs and numbering takes effect during export."
  (let* ((done nil)
         (h2-ref nil)
         (org-export-with-author nil) (org-export-with-date nil)
         (org-export-with-creator nil) (org-html-validation-link nil)
         (org-export-time-stamp-file nil) (org-export-use-babel nil)
         (org-export-with-toc nil)
         (org-export-filter-headline-functions
          (list (lambda (text _be info)
                  (unless done
                    (setq done t)
                    (let* ((hls (org-element-map (plist-get info :parse-tree)
                                    'headline #'identity info))
                           (h1 (nth 0 hls))
                           (h2 (nth 1 hls))
                           (ref-pair (rassq h1 (plist-get info :internal-references)))
                           (num-pair (assq h2 (plist-get info :headline-numbering))))
                      (when ref-pair (setcar ref-pair "org000002a"))
                      (when num-pair (setcdr num-pair '(9)))
                      (setq h2-ref (org-export-get-reference h2 info))))
                  text)))
         (html (org-export-string-as
                "* H1\nBody 1.\n* H2\nBody 2.\n" 'html t
                '(:crossrefs (((headline "H2") . 42))))))
    (should (stringp h2-ref))
    (should-not (equal h2-ref "org000002a"))
    (should (string-match-p "section-number-2\">9\\.<" html))))

(ert-deftest perf2-ox-filter-table-cell-adopt ()
  "Table-cell filter calling `org-element-adopt' on row 2 preserves valid alignment."
  (let* ((adopted nil)
         (org-export-with-author nil) (org-export-with-date nil)
         (org-export-with-creator nil) (org-html-validation-link nil)
         (org-export-time-stamp-file nil) (org-export-use-babel nil)
         (org-export-filter-table-cell-functions
          (list (lambda (text _be info)
                  (unless adopted
                    (setq adopted t)
                    (let* ((tbl (org-element-map (plist-get info :parse-tree)
                                    'table #'identity info t))
                           (row2 (nth 1 (org-element-contents tbl)))
                           (extra (org-element-create 'table-cell nil "extra")))
                      (org-element-adopt row2 extra)))
                  text)))
         (html (org-export-string-as "| a | b |\n| c | d |\n" 'html t)))
    (should (string-match-p ">extra<" html))
    (should-not (string-match-p "org-nil" html))
    (should (string-match-p "class=\"org-left\">extra" html))))

(ert-deftest perf2-ox-filter-paragraph-delq-ignore-list ()
  "Paragraph filter `delq' on interior `:ignore-list' entry exports that cell."
  (let* ((done nil)
         (org-export-with-author nil) (org-export-with-date nil)
         (org-export-with-creator nil) (org-html-validation-link nil)
         (org-export-time-stamp-file nil) (org-export-use-babel nil)
         (doc (concat
               "Trigger paragraph.\n\n"
               "| # | r1 |\n| # | r2 |\n| # | r3 |\n| # | r4 |\n| # | r5 |\n"
               "| # | r6 |\n| # | r7 |\n| # | r8 |\n| # | r9 |\n| # | r10 |\n"))
         (org-export-filter-paragraph-functions
          (list (lambda (text _be info)
                  (unless done
                    (setq done t)
                    (let ((ig (plist-get info :ignore-list)))
                      (when (nth 4 ig) (delq (nth 4 ig) ig))))
                  text)))
         (html (org-export-string-as doc 'html t)))
    (should (string-match-p ">#<" html))))

(ert-deftest perf2-ox-filter-ordinal-predicate-options ()
  "Paragraph filter changing `:html-inline-image-rules' updates ordinal immediately."
  (let* ((observed nil)
         (org-export-with-author nil) (org-export-with-date nil)
         (org-export-with-creator nil) (org-html-validation-link nil)
         (org-export-time-stamp-file nil) (org-export-use-babel nil)
         (org-export-filter-paragraph-functions
          (list (lambda (text _be info)
                  (unless observed
                    (let ((lnk (org-element-map (plist-get info :parse-tree)
                                   'link #'identity info t)))
                      (let ((o1 (org-export-get-ordinal
                                 lnk info nil #'org-html-standalone-image-p)))
                        (plist-put info :html-inline-image-rules
                                   '(("file" . "\\.jpg\\'")))
                        (let ((o2 (org-export-get-ordinal
                                   lnk info nil #'org-html-standalone-image-p)))
                          (setq observed (list o1 o2))))))
                  text))))
    (org-export-string-as "[[file:pic.png]]\n" 'html t)
    (should (equal observed '(1 nil)))))

(ert-deftest perf2-ox-filter-plain-text-table-adopt-mid-alignment ()
  "Plain-text filter adopting a cell onto row 3 mid-alignment updates col 2 alignment."
  (let* ((adopted nil)
         (org-export-with-author nil) (org-export-with-date nil)
         (org-export-with-creator nil) (org-html-validation-link nil)
         (org-export-time-stamp-file nil) (org-export-use-babel nil)
         (org-export-filter-plain-text-functions
          (list (lambda (text _be info)
                  (when (and (not adopted) (equal text "2"))
                    (setq adopted t)
                    (let* ((tbl (org-element-map (plist-get info :parse-tree)
                                    'table #'identity info t))
                           (row3 (nth 2 (org-element-contents tbl))))
                      (org-element-adopt
                          row3 (org-element-create 'table-cell nil "text"))))
                  text)))
         (html (org-export-string-as "| a | x |\n| b | 2 |\n| c |\n" 'html t)))
    (should (string-match-p ">text<" html))
    (should-not (string-match-p "org-right" html))
    (should (string-match-p "class=\"org-left\">x<" html))
    (should (string-match-p "class=\"org-left\">2<" html))
    (should (string-match-p "class=\"org-left\">text<" html))))

(ert-deftest perf2-ox-filter-plain-text-table-adopt-earlier-ragged-row ()
  "Plain-text filter filling an earlier ragged row retains memoized alignment."
  (let* ((adopted nil)
         (org-export-with-author nil) (org-export-with-date nil)
         (org-export-with-creator nil) (org-html-validation-link nil)
         (org-export-time-stamp-file nil) (org-export-use-babel nil)
         (org-export-filter-plain-text-functions
          (list (lambda (text _be info)
                  (when (and (not adopted) (equal text "2"))
                    (setq adopted t)
                    (let* ((tbl (org-element-map (plist-get info :parse-tree)
                                    'table #'identity info t))
                           (row2 (nth 1 (org-element-contents tbl))))
                      (org-element-adopt
                          row2 (org-element-create 'table-cell nil "3"))))
                  text)))
         (html (org-export-string-as "| a | x |\n| b |\n| c | 2 |\n" 'html t)))
    (should (string-match-p ">3<" html))
    (should-not (string-match-p "org-right" html))
    (should (string-match-p "class=\"org-left\">x<" html))
    (should (string-match-p "class=\"org-left\">3<" html))
    (should (string-match-p "class=\"org-left\">2<" html))))

(ert-deftest perf2-ox-filter-nested-alignment-query-grows-vector ()
  "Nested alignment query on column 3 does not detach outer column 2 write."
  (let* ((adopted nil)
         (org-export-with-author nil) (org-export-with-date nil)
         (org-export-with-creator nil) (org-html-validation-link nil)
         (org-export-time-stamp-file nil) (org-export-use-babel nil)
         (org-export-filter-plain-text-functions
          (list (lambda (text _be info)
                  (when (and (not adopted) (equal text "2"))
                    (setq adopted t)
                    (let* ((tbl (org-element-map (plist-get info :parse-tree)
                                    'table #'identity info t))
                           (row1 (car (org-element-contents tbl)))
                           (row2 (nth 1 (org-element-contents tbl))))
                      (org-element-adopt
                          row2 (org-element-create 'table-cell nil "3"))
                      (org-export-table-cell-alignment
                       (nth 2 (org-element-contents row1)) info)))
                  text)))
         (html (org-export-string-as "| a | x | z |\n| b |\n| c | 2 |\n" 'html t)))
    (should (string-match-p ">3<" html))
    (should-not (string-match-p "org-right" html))
    (should (string-match-p "class=\"org-left\">x<" html))
    (should (string-match-p "class=\"org-left\">3<" html))
    (should (string-match-p "class=\"org-left\">2<" html))))

(ert-deftest perf2-ox-filter-nested-alignment-query-ragged-wider-row ()
  "Nested alignment query on a wider later row matches GNU's vector-growth semantics."
  (let* ((adopted nil)
         (org-export-with-author nil) (org-export-with-date nil)
         (org-export-with-creator nil) (org-html-validation-link nil)
         (org-export-time-stamp-file nil) (org-export-use-babel nil)
         (org-export-filter-plain-text-functions
          (list (lambda (text _be info)
                  (when (and (not adopted) (equal text "2"))
                    (setq adopted t)
                    (let* ((tbl (org-element-map (plist-get info :parse-tree)
                                    'table #'identity info t))
                           (row2 (nth 1 (org-element-contents tbl)))
                           (row3 (nth 2 (org-element-contents tbl))))
                      (org-element-adopt
                          row2 (org-element-create 'table-cell nil "3"))
                      (org-export-table-cell-alignment
                       (nth 2 (org-element-contents row3)) info)))
                  text)))
         (html (org-export-string-as "| a | x |\n| b |\n| c | 2 | z |\n" 'html t)))
    (should (string-match-p "class=\"org-left\">x<" html))
    (should (string-match-p "class=\"org-right\">3<" html))
    (should (string-match-p "class=\"org-right\">2<" html))))

(ert-deftest perf2-ox-ast-map-live-delq-ignore ()
  "Callback mutating IGNORE list via `delq' mid-traversal is observed live."
  (let* ((doc (mapconcat (lambda (i) (format "P%d.\n" i))
                         (number-sequence 1 11) "\n"))
         (pair (perf2-ox--parse-info doc))
         (tree (car pair))
         (ps (org-element-map tree 'paragraph #'identity))
         (ig (cl-subseq ps 2 11))
         (p7 (nth 6 ps))
         (visited nil))
    (org-element-ast-map tree 'paragraph
      (lambda (p)
        (push p visited)
        (when (eq p (nth 1 ps))
          (delq p7 ig)))
      ig)
    (should (memq p7 visited))))

(provide 'perf2-org-export-tests)
;;; perf2-org-export-tests.el ends here
