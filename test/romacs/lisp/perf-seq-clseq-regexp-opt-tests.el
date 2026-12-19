;;; perf-seq-clseq-regexp-opt-tests.el --- Parity & edge-case tests for seq, cl-seq, regexp-opt -*- lexical-binding: t -*-

;;; Commentary:
;; Tests covering hash-table fast paths, threshold boundaries, non-hashable
;; fallback predicates, nil/bignum/float/identity semantics, non-mutation,
;; and sorted-vector radix-trie regexp-opt equivalence.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'seq)
(require 'regexp-opt)

;;; Helpers

(defun perf-seq-test--range (start count)
  "Return a list of COUNT consecutive integers starting at START."
  (let (res)
    (dotimes (i count)
      (push (+ start i) res))
    (nreverse res)))

(defun perf-seq-test--fresh-strings (n prefix)
  "Return a list of N freshly allocated strings with PREFIX."
  (let (res)
    (dotimes (i n)
      (push (format "%s-%d" prefix i) res))
    (nreverse res)))

;;; seq.el tests

(ert-deftest perf-seq-uniq-threshold-and-types ()
  "Verify `seq-uniq' across types, thresholds, tests, nil, and bignums."
  (dolist (n '(0 1 5 32 33 120))
    (let* ((base (perf-seq-test--range 0 n))
           (dups (append base (reverse base)))
           (vec (vconcat dups)))
      (should (equal (seq-uniq dups) base))
      (should (equal (seq-uniq vec) base))
      (should (equal (seq-uniq dups #'eq) base))
      (should (equal (seq-uniq vec #'eq) base))
      (should (equal (seq-uniq dups #'eql) base))
      (should (equal (seq-uniq vec #'equal) base))))
  ;; Strings
  (let ((s (concat (apply #'string (perf-seq-test--range ?a 26))
                   (apply #'string (perf-seq-test--range ?A 26))
                   (apply #'string (perf-seq-test--range ?a 26)))))
    (should (equal (seq-uniq s)
                   (append (perf-seq-test--range ?a 26)
                           (perf-seq-test--range ?A 26)))))
  ;; nil elements above threshold
  (let* ((base (cons nil (perf-seq-test--range 1 50)))
         (dups (append base (list nil 1 2 nil))))
    (should (equal (seq-uniq dups) base))
    (should (equal (seq-uniq (vconcat dups)) base)))
  ;; eq vs equal on distinct strings above threshold
  (let* ((s1 (perf-seq-test--fresh-strings 45 "item"))
         (s2 (perf-seq-test--fresh-strings 45 "item"))
         (both (append s1 s2)))
    (should (equal (seq-uniq both #'equal) s1))
    (should (equal (seq-uniq both #'eq) both))
    (should (equal (seq-uniq (vconcat both) #'eq) both)))
  ;; eql on bignums, floats, and 1 vs 1.0 above threshold
  (let* ((b1 (+ most-positive-fixnum 7))
         (b2 (+ most-positive-fixnum 7))
         (pad (perf-seq-test--range 10 50))
         (lst (append (list b1 1 1.0 0.0 -0.0 1.5) pad (list b2 (+ 1.0 0.5) 1))))
    (should (equal (seq-uniq lst #'eql)
                   (append (list b1 1 1.0 0.0 -0.0 1.5) pad))))
  ;; Custom non-hashable predicate above threshold
  (let ((lst (perf-seq-test--range 0 60)))
    (should (equal (seq-uniq lst (lambda (a b) (= (mod a 7) (mod b 7))))
                   '(0 1 2 3 4 5 6)))))

(ert-deftest perf-seq-union-parity ()
  "Verify `seq-union' order, dedup, mixed types, nil, and custom tests."
  (dolist (n '(0 5 32 33 80))
    (let* ((a (append (perf-seq-test--range 0 n) (perf-seq-test--range 0 (min 5 n))))
           (b (append (perf-seq-test--range (/ n 2) n) (perf-seq-test--range (/ n 2) (min 5 n))))
           (expected (perf-seq-test--range 0 (+ (/ n 2) n))))
      (should (equal (seq-union a b) expected))
      (should (equal (seq-union (vconcat a) (vconcat b)) expected))
      (should (equal (seq-union a (vconcat b) #'eq) expected))
      (should (equal (seq-union (vconcat a) b #'eql) expected))))
  ;; nil and distinct-identity strings
  (let* ((s1 (cons nil (perf-seq-test--fresh-strings 40 "u")))
         (s2 (cons nil (perf-seq-test--fresh-strings 40 "u"))))
    (should (equal (seq-union s1 s2 #'equal) s1))
    (should (= (length (seq-union s1 s2 #'eq)) 81)))
  ;; Custom predicate
  (should (equal (seq-union '("a" "b") '("A" "c") #'string-equal-ignore-case)
                 '("a" "b" "c"))))

(ert-deftest perf-seq-intersection-and-difference-parity ()
  "Verify `seq-intersection' and `seq-difference' preserve order & duplicates."
  (dolist (n '(5 15 60))
    (let* ((a (append (perf-seq-test--range 0 n) (list 0 nil 1 nil)))
           (b (append (list nil) (perf-seq-test--range (/ n 2) n) (list 0)))
           (want-inter (append (list 0)
                               (perf-seq-test--range (/ n 2) (- n (/ n 2)))
                               (list 0 nil nil)))
           (want-diff (append (perf-seq-test--range 1 (max 0 (1- (/ n 2))))
                              (list 1))))
      (should (equal (seq-intersection a b) want-inter))
      (should (equal (seq-intersection (vconcat a) (vconcat b)) want-inter))
      (should (equal (seq-difference a b) want-diff))
      (should (equal (seq-difference (vconcat a) (vconcat b)) want-diff))))
  ;; Empty sequence2 in seq-difference returns fresh copy
  (let* ((orig (list 1 2 3))
         (diff (seq-difference orig nil)))
    (should (equal diff '(1 2 3)))
    (should-not (eq diff orig)))
  ;; Empty inputs
  (should (null (seq-intersection nil '(1 2 3))))
  (should (null (seq-intersection '(1 2 3) nil)))
  (should (null (seq-difference nil '(1 2 3))))
  ;; Custom predicate
  (should (equal (seq-intersection '("a" "B" "a") '("A") #'string-equal-ignore-case)
                 '("a" "a")))
  (should (equal (seq-difference '("a" "B" "c") '("A") #'string-equal-ignore-case)
                 '("B" "c"))))

(ert-deftest perf-seq-group-by-order-and-nil ()
  "Verify `seq-group-by' preserves exact GNU last-seen key order and element order."
  (dolist (n '(4 16 17 80))
    (let* ((items (let (r)
                    (dotimes (i n)
                      (push (cons (mod i 7) i) r))
                    (nreverse r)))
           ;; Reference: GNU's assoc-based reverse fold
           (expected (seq-reduce
                      (lambda (acc elt)
                        (let* ((k (car elt))
                               (cell (assoc k acc)))
                          (if cell
                              (setcdr cell (cons elt (cdr cell)))
                            (push (list k elt) acc))
                          acc))
                      (reverse items)
                      nil)))
      (should (equal (seq-group-by #'car items) expected))
      (should (equal (seq-group-by #'car (vconcat items)) expected))))
  ;; nil keys and nil elements above threshold
  (let* ((items (append (list nil 1 nil 2) (perf-seq-test--range 3 40)))
         (groups (seq-group-by (lambda (x) (and x (cl-evenp x))) items)))
    (should (equal (cdr (assoc nil groups))
                   (cons nil (cons 1 (cons nil (cl-remove-if-not #'cl-oddp (perf-seq-test--range 3 40)))))))
    (should (equal (cdr (assoc t groups))
                   (cons 2 (cl-remove-if-not #'cl-evenp (perf-seq-test--range 3 40)))))))

(ert-deftest perf-seq-set-equal-p-parity ()
  "Verify `seq-set-equal-p' above and below threshold."
  (should (seq-set-equal-p nil nil))
  (should (seq-set-equal-p [] nil))
  (dolist (n '(1 5 16 17 80))
    (let* ((a (append (list nil) (perf-seq-test--range 0 n) (list 0 nil)))
           (b (reverse (append (perf-seq-test--range 0 n) (list nil))))
           (c (cons 'extra b)))
      (should (seq-set-equal-p a b))
      (should (seq-set-equal-p (vconcat a) b))
      (should-not (seq-set-equal-p a c))
      (should-not (seq-set-equal-p c a)))))

;;; cl-seq.el tests

(ert-deftest perf-cl-remove-and-delete-duplicates-parity ()
  "Verify `cl-remove-duplicates' and `cl-delete-duplicates' semantics."
  ;; Default (:from-end nil) keeps LAST; :from-end t keeps FIRST
  (dolist (n '(10 32 33 80))
    (let* ((pairs (append (mapcar (lambda (i) (cons i 'first)) (perf-seq-test--range 0 n))
                          (mapcar (lambda (i) (cons i 'second)) (perf-seq-test--range 0 n))))
           (orig (copy-sequence pairs))
           (want-last (mapcar (lambda (i) (cons i 'second)) (perf-seq-test--range 0 n)))
           (want-first (mapcar (lambda (i) (cons i 'first)) (perf-seq-test--range 0 n))))
      (should (equal (cl-remove-duplicates pairs :key #'car) want-last))
      (should (equal pairs orig))
      (should (equal (cl-remove-duplicates pairs :key #'car :from-end t) want-first))
      (should (equal (cl-remove-duplicates (vconcat pairs) :key #'car) (vconcat want-last)))
      (should (equal (cl-remove-duplicates (vconcat pairs) :key #'car :from-end t) (vconcat want-first)))
      (should (equal (cl-delete-duplicates (copy-sequence pairs) :key #'car) want-last))
      (should (equal (cl-delete-duplicates (copy-sequence pairs) :key #'car :from-end t) want-first))))
  ;; :start and :end preserve prefix and suffix untouched
  (let* ((mid (append (perf-seq-test--range 1 40) (perf-seq-test--range 1 40)))
         (seq (append '(1 2 3) mid '(1 2 3)))
         (vec (vconcat seq))
         (str (concat "abc" (make-string 40 ?x) "abc")))
    (should (equal (cl-remove-duplicates seq :start 3 :end (+ 3 (length mid)))
                   (append '(1 2 3) (perf-seq-test--range 1 40) '(1 2 3))))
    (should (equal (cl-remove-duplicates vec :start 3 :end (+ 3 (length mid)))
                   (vconcat (append '(1 2 3) (perf-seq-test--range 1 40) '(1 2 3)))))
    (should (equal (cl-remove-duplicates str :start 3 :end 43) "abcxabc"))
    (should (equal (cl-remove-duplicates str :start 3 :end 43 :from-end t) "abcxabc")))
  ;; Default :test is eql (NOT equal!), bignums/floats work
  (let* ((s1 (perf-seq-test--fresh-strings 40 "dup"))
         (s2 (perf-seq-test--fresh-strings 40 "dup"))
         (both (append s1 s2))
         (b1 (+ most-positive-fixnum 11))
         (b2 (+ most-positive-fixnum 11))
         (nums (append (list b1 1 1.0 0.0 -0.0 nil)
                       (perf-seq-test--range 10 40)
                       (list b2 1 nil))))
    (should (= (length (cl-remove-duplicates both)) 80))
    (should (= (length (cl-remove-duplicates both :test #'equal)) 40))
    (should (equal (cl-remove-duplicates nums)
                   (append (list 1.0 0.0 -0.0)
                           (perf-seq-test--range 10 40)
                           (list b2 1 nil)))))
  ;; :test-not and bad keyword error
  (let ((lst (perf-seq-test--range 1 45)))
    (should (equal (cl-remove-duplicates lst :test-not #'>) '(45)))
    (should-error (cl-remove-duplicates lst :bogus-key t))))

(ert-deftest perf-cl-set-ops-parity ()
  "Verify `cl-union', `cl-intersection', `cl-set-difference', `cl-set-exclusive-or', `cl-subsetp'."
  (let* ((a (cons nil (perf-seq-test--range 0 60)))
         (b (cons nil (perf-seq-test--range 30 60)))
         (a-copy (copy-sequence a))
         (b-copy (copy-sequence b)))
    ;; cl-union: exact order (longer list + reversed unseen from shorter)
    (should (equal (cl-union a b)
                   (append (nreverse (perf-seq-test--range 60 30)) a)))
    ;; cl-intersection: exact order (reversed matches from shorter list)
    (should (equal (cl-intersection a b)
                   (append (nreverse (perf-seq-test--range 30 30)) (list nil))))
    ;; cl-set-difference: preserves list1 order
    (should (equal (cl-set-difference a b)
                   (perf-seq-test--range 0 30)))
    ;; cl-set-exclusive-or
    (should (equal (cl-set-exclusive-or a b)
                   (append (perf-seq-test--range 0 30)
                           (perf-seq-test--range 60 30))))
    ;; cl-subsetp
    (should (cl-subsetp (perf-seq-test--range 30 30) b))
    (should-not (cl-subsetp a b))
    ;; Non-mutation
    (should (equal a a-copy))
    (should (equal b b-copy)))
  ;; Default test is eql (distinct equal strings stay distinct), :test #'equal merges them
  (let* ((s1 (perf-seq-test--fresh-strings 40 "k"))
         (s2 (nreverse (perf-seq-test--fresh-strings 40 "k"))))
    (should (= (length (cl-union s1 s2)) 80))
    (should (= (length (cl-union s1 s2 :test #'eql)) 80))
    (should (= (length (cl-union s1 s2 :test #'equal)) 40))
    (should (null (cl-intersection s1 s2)))
    (should (null (cl-intersection s1 s2 :test #'eql)))
    (should (= (length (cl-intersection s1 s2 :test #'equal)) 40))
    (should (= (length (cl-set-difference s1 s2)) 40))
    (should (= (length (cl-set-difference s1 s2 :test #'eql)) 40))
    (should (null (cl-set-difference s1 s2 :test #'equal)))
    (should-not (cl-subsetp s1 s2))
    (should-not (cl-subsetp s1 s2 :test #'eql))
    (should (cl-subsetp s1 s2 :test #'equal)))
  ;; :key support above threshold
  (let* ((al1 (mapcar (lambda (i) (cons i 'a)) (perf-seq-test--range 0 50)))
         (al2 (mapcar (lambda (i) (cons i 'b)) (perf-seq-test--range 25 50))))
    (should (= (length (cl-union al1 al2 :key #'car)) 75))
    (should (= (length (cl-intersection al1 al2 :key #'car)) 25))
    (should (equal (cl-set-difference al1 al2 :key #'car)
                   (mapcar (lambda (i) (cons i 'a)) (perf-seq-test--range 0 25))))
    (should (cl-subsetp (mapcar (lambda (i) (cons i 'x)) (perf-seq-test--range 25 25))
                        al2 :key #'car)))
  ;; Bounded unibyte string preserves high bytes as chars and drops outside text properties.
  (let* ((u (apply #'unibyte-string (append (list 233) (make-list 33 234) (list 235))))
         (r (cl-remove-duplicates u :start 1 :end 34)))
    (should (equal (append r nil) '(233 234 235))))
  (let* ((p (propertize (concat "a" (make-string 33 ?b) "c") 'face 'bold))
         (r (cl-remove-duplicates p :start 1 :end 34)))
    (should (equal-including-properties r "abc")))
  ;; Bounded dotted lists protect their dotted tail both below and above hash threshold.
  (should (equal (cl-remove-duplicates (cons 1 (cons 1 (cons 2 'tail))) :end 3)
                 '(1 2 . tail)))
  (should (equal (cl-remove-duplicates (cons 1 (cons 1 'tail)) :end 2)
                 '(1 . tail)))
  (should (equal (cl-remove-duplicates (cons 1 (cons 1 'tail)) :end 2 :from-end t)
                 '(1 . tail)))
  (should (equal (cl-remove-duplicates (cons 1 'tail) :end 1)
                 '(1 . tail)))
  (let* ((dotted (append (make-list 35 1) (cons 2 'tail))))
    (should (equal (cl-remove-duplicates dotted :end 36)
                   '(1 2 . tail))))
  ;; Arbitrary :key preserves GNU traversal order and short-circuiting.
  (let ((seen nil))
    (should (cl-subsetp (number-sequence 1 9) (number-sequence 1 17)
                        :key (lambda (x) (push x seen) x)))
    (should (= (apply #'max seen) 9)))
  ;; :test-not fallback and bad keyword errors above threshold
  (let ((x (perf-seq-test--range 0 40))
        (y (perf-seq-test--range 1 40)))
    (should (null (cl-set-difference x y :test-not #'eql)))
    (should-error (cl-union x y :bogus 1))
    (should-error (cl-intersection x y :bogus 1))
    (should-error (cl-set-difference x y :bogus 1))
    (should-error (cl-subsetp x y :bogus 1))))

;;; regexp-opt.el tests

(ert-deftest perf-regexp-opt-gnu-parity ()
  "Verify `regexp-opt' matches GNU semantics, longest matches, and capture depth."
  ;; Famous commentary example: verify exact matched set, non-matches, longest match, and depth.
  (let* ((strings '("cond" "if" "when" "unless" "while"
                    "let" "let*" "progn" "prog1" "prog2"
                    "save-restriction" "save-excursion" "save-window-excursion"
                    "save-current-buffer" "save-match-data"
                    "catch" "throw" "unwind-protect" "condition-case"))
         (opt (regexp-opt strings t))
         (re (concat "\\`" opt "\\'")))
    (should (= (regexp-opt-depth opt) 1))
    (dolist (s strings)
      (should (string-match re s))
      (should (equal (match-string 1 s) s))
      ;; Verify longest match when followed by trailing text (e.g. "let*" over "let").
      (should (string-match (concat "\\`" opt) (concat s " ")))
      (should (equal (match-string 1 (concat s " ")) s)))
    (dolist (bad '("condi" "save-" "let**" "prog3" "un" "wh"))
      (should-not (string-match-p re bad))))
  ;; Mixed unibyte and Unicode strings terminate cleanly and match every input.
  (let* ((u (unibyte-string 233 ?a))
         (m "éb")
         (re (concat "\\`" (regexp-opt (list u m)) "\\'")))
    (should (string-match-p re (string-to-multibyte u)))
    (should (string-match-p re m))
    (should-not (string-match-p re "éa"))
    (should (stringp (regexp-opt-group (list u m)))))
  ;; All paren modes including empty list
  (should (equal (regexp-opt nil) (concat "\\(?:" regexp-unmatchable "\\)")))
  (should (equal (regexp-opt nil t) (concat "\\(" regexp-unmatchable "\\)")))
  (should (equal (regexp-opt nil 'words) (concat "\\<\\(" regexp-unmatchable "\\)\\>")))
  (should (equal (regexp-opt nil 'symbols) (concat "\\_<\\(" regexp-unmatchable "\\)\\_>")))
  (should (equal (regexp-opt nil "\\(?1:") (concat "\\(?1:" regexp-unmatchable "\\)")))
  (should (equal (regexp-opt '("foo") 'words) "\\<\\(foo\\)\\>"))
  (should (equal (regexp-opt '("foo") 'symbols) "\\_<\\(foo\\)\\_>"))
  (should (equal (regexp-opt '("foo") "\\(?1:") "\\(?1:foo\\)"))
  (should (equal (regexp-opt '("a")) "a"))
  (should (equal (regexp-opt '("a") t) "\\(a\\)"))
  (should (equal (regexp-opt '("abc")) "\\(?:abc\\)"))
  ;; Empty string and suffix inversion ("ad" "d")
  (should (equal (regexp-opt '("ad" "d")) "\\(?:a?d\\)"))
  (should (equal (regexp-opt '("" "a" "b")) "[ab]?"))
  (should (equal (regexp-opt '("a" "ab" "b" "bc" "c")) "\\(?:ab\\|bc\\|[abc]\\)"))
  (should (equal (regexp-opt '("a" "ab" "b" "bc" "c" "d")) "\\(?:ab\\|bc\\|[a-d]\\)"))
  ;; Special regexp metacharacters
  (let* ((metas '("." "*" "+" "?" "\\" "[" "]" "^" "$" "(" ")" "a.b" "a*b"))
         (re (concat "\\`" (regexp-opt metas) "\\'")))
    (dolist (m metas)
      (should (string-match-p re m)))
    (should-not (string-match-p re "axb"))
    (should-not (string-match-p re "aa")))
  ;; Propertized strings and non-mutation of input list
  (let* ((orig (list (propertize "beta" 'face 'bold)
                     (propertize "alpha" 'face 'italic)
                     "beta"))
         (snap (copy-sequence orig))
         (re (regexp-opt orig)))
    (should (equal orig snap))
    (should (null (text-properties-at 0 re)))
    (should (string-match-p (concat "\\`" re "\\'") "alpha"))
    (should (string-match-p (concat "\\`" re "\\'") "beta")))
  ;; Direct `regexp-opt-group' calls
  (should (equal (regexp-opt-group nil) ""))
  (should (equal (regexp-opt-group '("x") t t) "x"))
  (should (equal (regexp-opt-group '("x") t nil) "\\(?:x\\)"))
  (should (equal (regexp-opt-group '("bar" "foo") t t) "\\(?:bar\\|foo\\)")))

(ert-deftest perf-regexp-opt-large-ascii-unicode-and-charset ()
  "Verify `regexp-opt' and `regexp-opt-charset' on large ASCII/Unicode inputs."
  ;; Large ASCII with common suffix
  (let* ((words (let (r)
                  (dotimes (i 400)
                    (push (format "tok_%02d_%03d_end" (mod i 17) i) r))
                  r))
         (re (concat "\\`" (regexp-opt words) "\\'")))
    (dolist (w words)
      (should (string-match-p re w)))
    (should-not (string-match-p re "tok_00_999_end")))
  ;; Large Unicode with distinct leading chars
  (let* ((uwords (let (r)
                   (dotimes (i 300)
                     (push (format "%c_item_%d" (+ #x0100 i) i) r))
                   r))
         (re (concat "\\`" (regexp-opt uwords) "\\'")))
    (dolist (w uwords)
      (should (string-match-p re w)))
    (should-not (string-match-p re "z_item_0")))
  ;; Large sparse & contiguous charset
  (let* ((case-fold-search nil)
         (chars (let (r)
                  (dotimes (i 400)
                    (push (+ #x0100 (* i 2)) r))
                  r))
         (re (concat "\\`" (regexp-opt-charset chars) "\\'")))
    (dolist (c chars)
      (should (string-match-p re (char-to-string c)))
      (should-not (string-match-p re (char-to-string (1+ c)))))))

(ert-deftest perf-bool-vector-seq-and-cl-seq-parity ()
  "Verify `bool-vector' support across `seq.el' and `cl-seq.el' fast paths."
  (let ((bv-t (make-bool-vector 50 t))
        (bv-nil (make-bool-vector 50 nil))
        (bv-mix (make-bool-vector 50 nil))
        (bv-small (make-bool-vector 10 t)))
    (dotimes (i 25)
      (aset bv-mix (* i 2) t))
    ;; seq.el on bool-vector (above and below threshold)
    (should (equal (seq-uniq bv-t) '(t)))
    (should (equal (seq-uniq bv-nil) '(nil)))
    (should (equal (seq-uniq bv-mix) '(t nil)))
    (should (equal (seq-uniq bv-mix #'eq) '(t nil)))
    (should (equal (seq-uniq bv-small) '(t)))
    (should (equal (seq-union bv-t bv-nil) '(t nil)))
    (should (equal (seq-union bv-small '(nil)) '(t nil)))
    (should (equal (seq-intersection bv-mix bv-t) (make-list 25 t)))
    (should (equal (seq-intersection bv-small '(t)) (make-list 10 t)))
    (should (equal (seq-difference bv-mix bv-t) (make-list 25 nil)))
    (should (null (seq-difference bv-t bv-mix)))
    (should (equal (seq-group-by #'identity bv-mix)
                   (list (cons t (make-list 25 t))
                         (cons nil (make-list 25 nil)))))
    (should (equal (seq-group-by #'identity bv-small)
                   (list (cons t (make-list 10 t)))))
    (should (seq-set-equal-p bv-mix '(nil t)))
    (should-not (seq-set-equal-p bv-t bv-mix))
    ;; cl-seq.el on bool-vector with and without :start/:end and :from-end
    (should (equal (cl-remove-duplicates bv-t) [t]))
    (should (equal (cl-remove-duplicates bv-mix) [t nil]))
    (should (equal (cl-remove-duplicates bv-mix :from-end t) [t nil]))
    (should (equal (cl-remove-duplicates bv-t :start 5 :end 45)
                   (make-vector 11 t)))
    (should (equal (cl-delete-duplicates bv-t :start 5 :end 45 :from-end t)
                   (make-vector 11 t)))
    (should (equal (cl-remove-duplicates bv-mix :start 4 :end 46)
                   (vconcat [t nil t nil] [t nil] [t nil t nil])))
    ;; Negative :start safely falls back rather than indexing negative offset
    (let ((v (vconcat (perf-seq-test--range 0 40) (perf-seq-test--range 0 40))))
      (should (equal (cl-remove-duplicates v :start -5)
                     (vconcat (cl-remove-duplicates (append v nil) :start -5)))))))

(provide 'perf-seq-clseq-regexp-opt-tests)
;;; perf-seq-clseq-regexp-opt-tests.el ends here
