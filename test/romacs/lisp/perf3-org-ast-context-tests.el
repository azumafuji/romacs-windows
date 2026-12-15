;;; perf3-org-ast-context-tests.el --- Parity tests for Org AST, emphasis & context cache -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; Verifies 100% GNU Emacs parity for:
;; - Precomputed emphasis regexps in `org-element--parse-generic-emphasis'
;; - `org-element--property-idx', `org-element-create', `org-element-properties-resolve'
;; - `org-element--object-lex' bitmask dispatch across all object types
;; - `org-element-context' incremental span cache (order-independence, mutation
;;   isolation, custom ELEMENT, edit/syntax-var/indirect-buffer invalidation,
;;   and `last'-at-end convenience rule)
;; - `org-element--cache-shift-positions' direct parray shifting
;; - `org-footnote-sort', `org-footnote--collect-definitions', `org-footnote-all-labels'

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'org)
(require 'org-element)
(require 'org-footnote)

(defun perf3-org--ctx-sig (datum)
  "Return a comparable structural signature for DATUM from `org-element-context'."
  (when datum
    (let ((p (org-element-property :parent datum)))
      (list (org-element-type datum)
            (org-element-property :begin datum)
            (org-element-property :end datum)
            (org-element-property :contents-begin datum)
            (org-element-property :contents-end datum)
            (org-element-property :post-blank datum)
            (org-element-property :label datum)
            (org-element-property :type datum)
            (when p
              (list (org-element-type p)
                    (org-element-property :begin p)
                    (org-element-property :end p)))))))

(defun perf3-org--gnu-emphasis-regexps (mark)
  "Compute reference GNU (OPENING . CLOSING) emphasis regexps for MARK."
  (cons
   (rx-to-string
    `(seq (or line-start (any space ?- ?\( ?' ?\" ?\{)) ,mark (not space)))
   (rx-to-string
    `(seq (not space) (group ,mark)
          (or (any space ?- ?. ?, ?\; ?: ?! ?? ?' ?\" ?\) ?\} ?\\ ?\[)
              line-end)))))

(ert-deftest perf3-org-emphasis-regexp-parity ()
  "Precomputed emphasis regexps match GNU `rx-to-string' and parse identically."
  (when (fboundp 'org-element--emphasis-regexps)
    (dolist (mark '("*" "/" "_" "~" "=" "+" "!" "**"))
      (should (equal (org-element--emphasis-regexps mark)
                     (perf3-org--gnu-emphasis-regexps mark)))))
  (with-temp-buffer
    (insert "*bold* /italic/ _under_ ~code~ =verb= +strike+ (*b*).\n"
            "Not * a * or a*b*c or *x*y.\n")
    (org-mode)
    (let* ((tree (org-element-parse-buffer))
           (objs (org-element-map tree
                     '(bold italic underline code verbatim strike-through)
                   (lambda (o)
                     (list (org-element-type o)
                           (org-element-property :begin o)
                           (org-element-property :end o)
                           (org-element-property :post-blank o)
                           (org-element-property :value o))))))
      (should (equal (mapcar #'car objs)
                     '(bold italic underline code verbatim strike-through bold)))
      (should (equal (nth 4 (nth 3 objs)) "code"))
      (should (equal (nth 4 (nth 4 objs)) "verb")))))

(ert-deftest perf3-org-property-idx-parity ()
  "Standard property lookup matches both constant and dynamic keys."
  (let ((idx 0))
    (dolist (prop org-element--standard-properties)
      (should (eq (org-element--property-idx prop) idx))
      (should (eq (funcall #'org-element--property-idx prop) idx))
      (setq idx (1+ idx))))
  (should (eq (org-element--property-idx :begin) 0))
  (should (eq (org-element--property-idx :parent)
              (1- (length org-element--standard-properties))))
  (dolist (other '(:label :value :standard-properties :unknown foo nil 42))
    (should-not (org-element--property-idx other))
    (should-not (funcall #'org-element--property-idx other))))

(ert-deftest perf3-org-element-create-edge-cases ()
  "`org-element-create' preserves GNU semantics for duplicates, types and children."
  ;; Duplicate standard keys: first wins, even when first value is nil.
  (let* ((raw (list :begin nil :begin 99 :end 10 :foo 1 :end 20 :bar 2 :foo 3))
         (el (org-element-create 'bold raw)))
    (should (null (org-element-property :begin el)))
    (should (equal (org-element-property :end el) 10))
    (should (equal (org-element-property :foo el) 1))
    (should (equal (org-element-property :bar el) 2))
    (should (equal (cddr (cadr el)) '(:foo 1 :bar 2 :foo 3))))
  ;; Non-keyword keys preserved in order alongside standard keys.
  (let ((el (org-element-create 'paragraph '(foo 1 :begin 5 bar 2 :end 9))))
    (should (equal (org-element-property :begin el) 5))
    (should (equal (org-element-property :end el) 9))
    (should (equal (org-element-property 'foo el) 1))
    (should (equal (org-element-property 'bar el) 2)))
  ;; Nil props, plain-text, string type, anonymous unwrapping & nil filtering.
  (should (equal (org-element-create 'section nil) '(section nil)))
  (let ((pt (org-element-create 'plain-text '(:k 7) (copy-sequence "hi"))))
    (should (equal pt "hi"))
    (should (equal (org-element-property :k pt) 7)))
  (let ((s (org-element-create (copy-sequence "raw") '(:k 8))))
    (should (equal s "raw"))
    (should (equal (org-element-property :k s) 8)))
  (let* ((c1 (org-element-create 'bold '(:begin 1)))
         (c2 (org-element-create 'italic '(:begin 5)))
         (anon (list c1 nil c2))
         (sec (org-element-create 'section nil anon)))
    (should (equal (length (org-element-contents sec)) 2))
    (should (eq (org-element-property :parent c1) sec))
    (should (eq (org-element-property :parent c2) sec)))
  (should-error (org-element-create 'bold '(:begin)))
  (should-error (org-element-create nil '(:begin 1)))
  (should-error (org-element-create 'anonymous '(:begin 1))))

(ert-deftest perf3-org-properties-resolve-parity ()
  "`org-element-properties-resolve' handles deferred, retry, force and plain-text."
  ;; Auto-undefer vs non-auto-undefer vs force-undefer.
  (let* ((n1 0) (n2 0)
         (el (org-element-create
              'paragraph
              (list :begin 1 :vec [not-deferred 1 2 3]
                    :auto (org-element-deferred-create t (lambda (_) (setq n1 (1+ n1)) 'a))
                    :dyn (org-element-deferred-create nil (lambda (_) (setq n2 (1+ n2)) 'd))))))
    (should (eq (org-element-properties-resolve el) el))
    (should (eq (org-element-property-raw :auto el) 'a))
    (should (org-element-deferred-p (org-element-property-raw :dyn el)))
    (should (equal (org-element-property :vec el) [not-deferred 1 2 3]))
    (org-element-properties-resolve el 'force)
    (should (eq (org-element-property-raw :dyn el) 'd))
    (should (= n1 1))
    (should (= n2 2)))
  ;; :deferred side effect + :org-element-deferred-retry + nested deferred.
  (let* ((retried nil)
         (el (org-element-create
              'paragraph
              (list :begin 1
                    :deferred
                    (org-element-deferred-create
                     t (lambda (node)
                         (org-element-put-property
                          node :added
                          (org-element-deferred-create
                           t (lambda (_)
                               (org-element-deferred-create t (lambda (_) 42)))))
                         nil))
                    :retry
                    (org-element-deferred-create
                     t (lambda (node)
                         (unless retried
                           (setq retried t)
                           (org-element-put-property node :retry 99)
                           (throw :org-element-deferred-retry nil))
                         0))))))
    (org-element-properties-resolve el)
    (should (equal (org-element-property-raw :added el) 42))
    (should (equal (org-element-property-raw :retry el) 99)))
  ;; Plain-text node and node without parray.
  (let ((pt (org-add-props (copy-sequence "txt") nil
              :x (org-element-deferred-create t (lambda (_) 'ok))))
        (raw (list 'paragraph
                   (list :y (org-element-deferred-create t (lambda (_) 'yes))))))
    (org-element-properties-resolve pt)
    (org-element-properties-resolve raw)
    (should (eq (org-element-property-raw :x pt) 'ok))
    (should (eq (org-element-property-raw :y raw) 'yes))
    (should (null (org-element-properties-resolve nil)))))

(ert-deftest perf3-org-object-lex-all-types ()
  "Object lexing recognizes all Org object types and respects empty restriction."
  (with-temp-buffer
    (insert "*bold* /it/ _un_ ~cd~ =vb= +st+ a^2 a_i \\alpha $x$ "
            "[[https://example.com][ex]] https://example.org <https://orgmode.org> "
            "<<tgt>> <<<rad>>> [fn:1] [cite:@k1;@k2] @@html:x@@ {{{m(1)}}} "
            "[1/2] [50%] <2026-01-01 Thu> [2026-01-01 Thu] "
            "call_f(x=1) CALL_g() src_elisp{1} SRC_elisp{2} \\\\\n")
    (org-mode)
    (let* ((tree (org-element-parse-buffer))
           (types (delete-dups (org-element-map tree org-element-all-objects
                                 #'org-element-type))))
      (dolist (expected '(bold italic underline code verbatim strike-through
                               superscript subscript entity latex-fragment
                               link target radio-target footnote-reference
                               citation export-snippet macro statistics-cookie
                               timestamp inline-babel-call inline-src-block
                               line-break))
        (should (memq expected types))))
    (goto-char (point-min))
    (should (null (org-element--object-lex nil)))))

(ert-deftest perf3-org-context-exhaustive-order-parity ()
  "`org-element-context' returns identical results in forward, backward & random order."
  (with-temp-buffer
    (insert "#+CAPTION[short *s*]: long /l/\n"
            "* Head *bold* [fn:h]\n"
            "<<<rad>>>\n\n"
            "Lead *bold /it ~cd~/* [fn:1][fn:2] *a*   *b* *x*tail "
            "[[https://example.com][*link* text]] [fn:in:body *b* [fn:sub]] "
            "rad a_1 b^2 \\alpha $y$ <2026-01-01 Thu> [cite:@k].\n\n"
            "| *c1* | [fn:t] |  |\n\n"
            "- tag *tb* :: item body\n\n"
            "#+begin_verse\nLine *v1* and /v2/\n#+end_verse\n")
    (org-mode)
    (org-update-radio-target-regexp)
    (let* ((n (point-max))
           (elems (make-vector (1+ n) nil))
           (fwd (make-vector (1+ n) nil))
           (bwd (make-vector (1+ n) nil))
           (rnd (make-vector (1+ n) nil))
           (positions (number-sequence 1 n)))
      (dolist (p positions)
        (goto-char p)
        (aset elems p (org-element-at-point)))
      (dolist (p positions)
        (goto-char p)
        (aset fwd p (perf3-org--ctx-sig (org-element-context (aref elems p)))))
      (dolist (p (reverse positions))
        (goto-char p)
        (aset bwd p (perf3-org--ctx-sig (org-element-context (aref elems p)))))
      ;; Deterministic permutation (LCG sort).
      (let* ((seed 17)
             (perm (mapcar #'cdr
                           (sort (mapcar (lambda (p)
                                           (setq seed (mod (+ (* seed 1103515245) 12345) 65536))
                                           (cons seed p))
                                         positions)
                                 (lambda (a b) (< (car a) (car b)))))))
        (dolist (p perm)
          (goto-char p)
          (aset rnd p (perf3-org--ctx-sig (org-element-context (aref elems p))))))
      (dolist (p positions)
        (should (equal (aref bwd p) (aref fwd p)))
        (should (equal (aref rnd p) (aref fwd p)))))))

(ert-deftest perf3-org-context-last-convenience-rule ()
  "`org-element-context' honors `last'-at-end, adjacent objects and eobp rules."
  (with-temp-buffer
    (insert "*(/a/)*xyz *b* tail [fn:1][fn:2] *end*")
    (org-mode)
    (let ((check (lambda (pos expected-type expected-beg)
                   (goto-char pos)
                   (let ((ctx (org-element-context)))
                     (should (eq (org-element-type ctx) expected-type))
                     (should (equal (org-element-property :begin ctx) expected-beg))))))
      ;; Forward pass, then reverse pass to exercise both extend & bsearch paths.
      (dotimes (_ 2)
        ;; Position 6 = `)' right after `/a/' inside `*(/a/)*' -> `last' returns italic.
        (funcall check 6 'italic 3)
        ;; Position 8 = `x' right after `*(/a/)*' (no space -> `last' returns bold, no descent).
        (funcall check 8 'bold 1)
        ;; Position 16 = `t' after `*b* ' (space before -> paragraph).
        (funcall check 16 'paragraph 1)
        ;; Position 27 = `[' of `[fn:2]' adjacent to `[fn:1]' -> returns [fn:2].
        (funcall check 27 'footnote-reference 27)
        ;; Position eobp right after `*end*' -> returns bold at 34.
        (funcall check (point-max) 'bold 34)))))

(ert-deftest perf3-org-context-cache-safety ()
  "Context cache isolates mutations, custom ELEMENT, edits, vars & indirect buffers."
  (with-temp-buffer
    (insert "Hello *bold* and /italic/.\n")
    (org-mode)
    ;; Mutation isolation.
    (goto-char 8)
    (let ((obj1 (org-element-context)))
      (should (eq (org-element-type obj1) 'bold))
      (org-element-put-property obj1 :custom-tag 'mutated)
      (let ((obj2 (org-element-context)))
        (should-not (eq obj1 obj2))
        (should (null (org-element-property :custom-tag obj2)))))
    ;; Custom ELEMENT becomes :parent.
    (let* ((el (org-element-copy (org-element-at-point)))
           (obj (org-element-context el)))
      (should (eq (org-element-property :parent obj) el)))
    ;; Narrowing still sees wide context.
    (save-restriction
      (narrow-to-region 7 13)
      (goto-char 8)
      (should (eq (org-element-type (org-element-context)) 'bold)))
    ;; Edit invalidation (including `with-silent-modifications').
    (goto-char 7)
    (delete-char 1)
    (goto-char 8)
    (should (eq (org-element-type (org-element-context)) 'paragraph))
    (with-silent-modifications
      (goto-char 7)
      (insert "*"))
    (goto-char 8)
    (should (eq (org-element-type (org-element-context)) 'bold))
    ;; Indirect buffer edit invalidation.
    (let ((ind (make-indirect-buffer (current-buffer) " *perf3-ind*" t)))
      (unwind-protect
          (progn
            (with-current-buffer ind
              (goto-char 7)
              (delete-char 1))
            (goto-char 8)
            (should (eq (org-element-type (org-element-context)) 'paragraph)))
        (kill-buffer ind)))))

(ert-deftest perf3-org-context-syntax-var-invalidation ()
  "Context cache invalidates when dynamic syntax variables change."
  (with-temp-buffer
    (insert "Visit target here.\n")
    (org-mode)
    (goto-char 8)
    (should (eq (org-element-type (org-element-context)) 'paragraph))
    (let ((org-target-link-regexp "\\(?:^\\|[^[:alnum:]]\\)\\(target\\)\\(?:[^[:alnum:]]\\|$\\)")
          (org-target-link-regexps nil))
      (goto-char 8)
      (let ((ctx (org-element-context)))
        (should (eq (org-element-type ctx) 'link))
        (should (equal (org-element-property :type ctx) "radio"))))
    (goto-char 8)
    (should (eq (org-element-type (org-element-context)) 'paragraph))))

(ert-deftest perf3-org-context-radio-target-relex-parity ()
  "Cached re-lex preserves BOL 1-char radio-target start-position semantics."
  (with-temp-buffer
    (insert "<<<a>>> <<<*foo*>>>\n\na-*foo* bar\n")
    (org-mode)
    (org-update-radio-target-regexp)
    (goto-char 25)
    (let* ((c1 (org-element-context))
           (c2 (org-element-context)))
      (should (equal (perf3-org--ctx-sig c1) (perf3-org--ctx-sig c2)))
      (should (eq (org-element-type c2) 'bold))
      (should (equal (org-element-property :begin c2) 24))
      (should (equal (org-element-property :end c2) 30))
      (should (eq (org-element-type (org-element-property :parent c2)) 'paragraph))))
  ;; Also verify `last'-at-end re-lex path (no trailing space after `*foo*').
  (with-temp-buffer
    (insert "<<<a>>> <<<*foo*>>>\n\na-*foo*,bar\n")
    (org-mode)
    (org-update-radio-target-regexp)
    (goto-char 29)
    (let ((c1 (org-element-context))
          (c2 (org-element-context)))
      (should (equal (perf3-org--ctx-sig c1) (perf3-org--ctx-sig c2)))
      (should (eq (org-element-type c2) 'bold))
      (should (eq (org-element-type (org-element-property :parent c2)) 'paragraph))))
  ;; Span cache is listed in `org-element--cache-variables' so export won't copy it.
  (when (boundp 'org-element--context-span-cache)
    (should (memq 'org-element--context-span-cache org-element--cache-variables))))

(ert-deftest perf3-org-cache-shift-positions-parity ()
  "`org-element--cache-shift-positions' shifts parray, subset props and fallback."
  (let ((el (org-element-create
             'paragraph
             '(:begin 10 :post-affiliated 12 :contents-begin 12 :contents-end 30
                      :end 35 :robust-begin 14 :robust-end 28 :fragile-cache t))))
    (org-element--cache-shift-positions el 5)
    (should (equal (mapcar (lambda (p) (org-element-property p el))
                           '(:begin :post-affiliated :contents-begin :contents-end
                                    :end :robust-begin :robust-end))
                   '(15 17 17 35 40 19 33)))
    (org-element--cache-shift-positions el -3 '(:end :contents-end :robust-end))
    (should (equal (mapcar (lambda (p) (org-element-property p el))
                           '(:begin :end :contents-end :robust-end :fragile-cache))
                   '(15 37 32 30 nil))))
  ;; Fallback node without parray.
  (let ((raw (list 'paragraph (list :begin 1 :post-affiliated 1 :end 10))))
    (org-element--cache-shift-positions raw 4)
    (should (equal (org-element-property :begin raw) 5))
    (should (equal (org-element-property :end raw) 14))))

(ert-deftest perf3-org-footnote-sort-and-labels-parity ()
  "`org-footnote-sort' and `org-footnote-all-labels' preserve GNU behavior."
  (with-temp-buffer
    (insert "[fn:top] Top def at bob.\n\n"
            "* Sec 1\n"
            "Text[fn:2] and[fn:1] and[fn:inline:body] and[fn:top].\n"
            "#+begin_src text\n[fn:fake]\n#+end_src\n\n"
            "* Sec 2\n"
            "More[fn:3] and missing[fn:miss].\n\n"
            "[fn:2] Def 2.\n\n"
            "[fn:2] Duplicate Def 2.\n\n"
            "* Footnotes\n\n"
            "[fn:3] Def 3.\n\n\n"
            "[fn:1] Def 1 with nested[fn:n1].\n\n"
            "[fn:n1] Nested def.\n\n"
            "[fn:unused] Unused def.\n")
    (org-mode)
    (let ((labels (sort (org-footnote-all-labels) #'string<)))
      (should (equal labels '("1" "2" "3" "inline" "miss" "n1" "top" "unused"))))
    (let ((org-footnote-section "Footnotes"))
      (org-footnote-sort))
    (let ((text (buffer-string)))
      (should (string-match-p "\\[fn:2\\] Duplicate Def 2\\." text))
      (should (string-match-p "\\[fn:miss\\] DEFINITION NOT FOUND\\." text))
      (let* ((fn-pos (string-match "^\\* Footnotes" text))
             (tail (substring text fn-pos))
             (pos2 (string-match "^\\[fn:2\\] Def 2\\." tail))
             (pos1 (string-match "^\\[fn:1\\] Def 1" tail))
             (posn (string-match "^\\[fn:n1\\] Nested" tail))
             (post (string-match "^\\[fn:top\\] Top def" tail))
             (pos3 (string-match "^\\[fn:3\\] Def 3\\." tail))
             (posm (string-match "^\\[fn:miss\\]" tail))
             (posu (string-match "^\\[fn:unused\\]" tail)))
        (should (and pos2 pos1 posn post pos3 posm posu))
        (should (< pos2 pos1 posn post pos3 posm posu)))))
  ;; Local section sorting (`org-footnote-section' = nil).
  (with-temp-buffer
    (insert "* A\nRef[fn:b] and[fn:a].\n\n* B\nRef[fn:c].\n\n"
            "[fn:c] C.\n\n[fn:a] A.\n\n[fn:b] B.\n")
    (org-mode)
    (let ((org-footnote-section nil))
      (org-footnote-sort))
    (let* ((text (buffer-string))
           (sec-b (string-match "^\\* B" text))
           (pos-b (string-match "^\\[fn:b\\] B\\." text))
           (pos-a (string-match "^\\[fn:a\\] A\\." text))
           (pos-c (string-match "^\\[fn:c\\] C\\." text)))
      (should (and sec-b pos-b pos-a pos-c))
      (should (< pos-b pos-a sec-b pos-c)))))

(ert-deftest perf3-org-context-modify-syntax-entry-invalidation ()
  "In-place `modify-syntax-entry' invalidates `org-element-context' span cache."
  (with-temp-buffer
    (insert "xhttps://example.org\n")
    (org-mode)
    (set-syntax-table (copy-syntax-table))
    (goto-char 8)
    (should (eq (org-element-type (org-element-context)) 'paragraph))
    (modify-syntax-entry ?x ".")
    (let ((ctx (org-element-context)))
      (should (eq (org-element-type ctx) 'link))
      (should (equal (org-element-property :type ctx) "https")))))

(ert-deftest perf3-org-context-syntax-descriptor-setcar-and-prop-invalidation ()
  "In-place `setcar' on syntax descriptors and `parse-sexp-lookup-properties' invalidate cache."
  ;; 1. Mutating syntax-table cons descriptor via `setcar'.
  (with-temp-buffer
    (insert "xhttps://example.org\n")
    (org-mode)
    (set-syntax-table (copy-syntax-table))
    (let ((entry (list 2)))
      (aset (syntax-table) ?x entry)
      (goto-char 8)
      (should (eq (org-element-type (org-element-context)) 'paragraph))
      (setcar entry 1)
      (should (eq (org-element-type (org-element-context)) 'link))))
  ;; 2. `parse-sexp-lookup-properties' toggle + `syntax-table' text property + `setcar'.
  (with-temp-buffer
    (insert "xhttps://example.org\n")
    (org-mode)
    (let ((entry (list 1)))
      (put-text-property 1 2 'syntax-table entry)
      (goto-char 8)
      (let ((parse-sexp-lookup-properties nil))
        (should (eq (org-element-type (org-element-context)) 'paragraph)))
      (let ((parse-sexp-lookup-properties t))
        (should (eq (org-element-type (org-element-context)) 'link))
        (setcar entry 2)
        (should (eq (org-element-type (org-element-context)) 'paragraph))
        (put-text-property 1 2 'syntax-table (list 1))
        (should (eq (org-element-type (org-element-context)) 'link)))))
  ;; 3. Unibyte buffer with `parse-sexp-lookup-properties' and `setcar'.
  (with-temp-buffer
    (set-buffer-multibyte nil)
    (insert "xhttps://example.org\n")
    (org-mode)
    (let ((entry (list 2))
          (parse-sexp-lookup-properties t))
      (put-text-property 1 2 'syntax-table entry)
      (goto-char 8)
      (let ((element (org-element-at-point)))
        (should (eq (org-element-type (org-element-context element)) 'paragraph))
        (setcar entry 1)
        (should (eq (org-element-type (org-element-context element)) 'link))))))

(provide 'perf3-org-ast-context-tests)
;;; perf3-org-ast-context-tests.el ends here
