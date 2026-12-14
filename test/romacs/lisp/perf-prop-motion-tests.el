;;; perf-prop-motion-tests.el --- Tests for string prop writes, next-single-char-property-change, and hidden-line motion -*- lexical-binding: t; -*-

;;; Commentary:
;; Edge-case and semantic-parity tests covering:
;; 1. Multibyte and unibyte string text-property writes via cursor indexing.
;; 2. `next-single-char-property-change' across unrelated runs, overlays,
;;    categories, aliases, defaults, narrowing, limits, and strings.
;; 3. Forward invisible-line motion (`line-move') across folded regions,
;;    multiple adjacent invisible specs, narrowing, and window overlays.

;;; Code:

(require 'ert)

(ert-deftest perf-prop-string-writes-multibyte-and-raw ()
  "Property writes on multibyte, raw-byte, and unibyte strings stay exact."
  (let ((s (make-string 120 ?λ)))
    (dotimes (i 60)
      (put-text-property (* 2 i) (+ 2 (* 2 i)) 'face (if (zerop (% i 2)) 'bold 'italic) s))
    (should (eq (get-text-property 0 'face s) 'bold))
    (should (eq (get-text-property 2 'face s) 'italic))
    (should (eq (get-text-property 118 'face s) 'italic))
    ;; Reversed bounds and empty range.
    (put-text-property 50 40 'mark 'rev s)
    (should (eq (get-text-property 40 'mark s) 'rev))
    (should (eq (get-text-property 49 'mark s) 'rev))
    (should-not (get-text-property 50 'mark s))
    (should-not (put-text-property 10 10 'mark 'empty s))
    ;; Remove properties on multibyte slice.
    (remove-text-properties 40 50 '(mark nil) s)
    (should-not (get-text-property 45 'mark s))
    ;; Out of range signals args-out-of-range.
    (should-error (put-text-property 0 121 'face 'bold s) :type 'args-out-of-range)
    (should-error (put-text-property -1 5 'face 'bold s) :type 'args-out-of-range))
  ;; Mixed ASCII, 2/3/4-byte UTF-8, and raw bytes in multibyte string.
  (let ((raw (string-to-multibyte (concat "a" (unibyte-string 255 128) "λ中🦀z"))))
    (put-text-property 1 5 'tag 'mid raw)
    (should-not (get-text-property 0 'tag raw))
    (should (eq (get-text-property 1 'tag raw) 'mid))
    (should (eq (get-text-property 4 'tag raw) 'mid))
    (should-not (get-text-property 5 'tag raw)))
  ;; Unibyte string upgraded on first property write.
  (let ((u (unibyte-string 65 200 255 66)))
    (put-text-property 1 3 'k 'v u)
    (should-not (get-text-property 0 'k u))
    (should (eq (get-text-property 1 'k u) 'v))
    (should (eq (get-text-property 2 'k u) 'v))
    (should-not (get-text-property 3 'k u))))

(ert-deftest perf-prop-nscpc-buffer-skips-unrelated-runs ()
  "Forward `next-single-char-property-change' skips unrelated runs and obeys limits."
  (with-temp-buffer
    (dotimes (i 200)
      (let ((p (point)))
        (insert "αβ\n")
        (put-text-property p (point) 'face (if (zerop (% i 2)) 'bold 'italic))))
    (let ((tail (point)))
      (insert "end\n")
      (put-text-property tail (point) 'invisible t)
      (should (= (next-single-char-property-change (point-min) 'invisible) tail))
      (should (= (next-single-char-property-change (point-min) 'invisible nil (+ (point-min) 30))
                 (+ (point-min) 30)))
      (should (= (next-single-char-property-change (+ (point-min) 30) 'invisible nil (+ (point-min) 10))
                 (+ (point-min) 10)))
      (should (= (next-single-char-property-change (point-max) 'invisible) (point-max)))
      (should (= (next-single-char-property-change (point-min) 'invisible nil 999999) tail))
      (should (= (next-single-char-property-change tail 'invisible nil 999999) (point-max))))))

(ert-deftest perf-prop-nscpc-category-alias-default-and-eq ()
  "Category, aliases, defaults, explicit nil shadowing, and eq semantics hold."
  (with-temp-buffer
    (insert "abcdefghij")
    (put 'perf-cat-a 'foo 'yes)
    (put 'perf-cat-b 'foo 'yes)
    (put 'perf-cat-c 'foo 'no)
    (put-text-property 1 4 'category 'perf-cat-a)
    (put-text-property 4 7 'category 'perf-cat-b)
    (put-text-property 7 10 'category 'perf-cat-c)
    ;; Different categories with the same `foo' value do not trigger a change.
    (should (= (next-single-char-property-change 1 'foo) 7))
    (should (= (next-single-char-property-change 7 'foo) 10)))
  ;; Alias + explicit nil shadowing + default-text-properties.
  (with-temp-buffer
    (insert "abcdef")
    (let ((char-property-alias-alist '((myprop myalias)))
          (default-text-properties '(myprop defval)))
      (put-text-property 1 3 'myalias 'aliased)
      (put-text-property 3 5 'myprop nil)
      (should (eq (get-char-property 1 'myprop) 'aliased))
      (should (eq (get-char-property 3 'myprop) nil))
      (should (eq (get-char-property 5 'myprop) 'defval))
      (should (= (next-single-char-property-change 1 'myprop) 3))
      (should (= (next-single-char-property-change 3 'myprop) 5))))
  ;; `eq' comparison: two equal but non-eq lists count as a change.
  (with-temp-buffer
    (insert "abcdef")
    (let ((a (list 1 2)) (b (list 1 2)))
      (put-text-property 1 4 'p a)
      (put-text-property 4 7 'p b)
      (should (= (next-single-char-property-change 1 'p) 4)))))

(ert-deftest perf-prop-nscpc-overlays-and-narrowing ()
  "Overlay priority, evaporation, narrowing, and unibyte buffers work accurately."
  (with-temp-buffer
    (insert "0123456789")
    (put-text-property 1 11 'p 'base)
    (let ((low (make-overlay 3 8))
          (high (make-overlay 5 7)))
      (overlay-put low 'p 'low)
      (overlay-put low 'priority 1)
      (overlay-put high 'p 'base)
      (overlay-put high 'priority 10)
      (should (= (next-single-char-property-change 1 'p) 3))
      (should (= (next-single-char-property-change 3 'p) 5))
      (should (= (next-single-char-property-change 5 'p) 7))
      (should (= (next-single-char-property-change 7 'p) 8)))
    (narrow-to-region 2 7)
    (should (= (next-single-char-property-change 5 'p) 7))
    (should (= (next-single-char-property-change 5 'p nil 99) 7)))
  ;; Unibyte buffer with text properties and overlays.
  (with-temp-buffer
    (set-buffer-multibyte nil)
    (insert "abcdef")
    (put-text-property 1 3 'face 'bold)
    (put-text-property 3 5 'face 'italic)
    (let ((ov (make-overlay 4 6)))
      (overlay-put ov 'invisible t))
    (should (= (next-single-char-property-change 1 'invisible) 4))
    (should (= (next-single-char-property-change 4 'invisible) 6))))

(ert-deftest perf-prop-nscpc-string-edge-cases ()
  "String `next-single-char-property-change' handles limits, empty strings, and aliases."
  (let ((s (copy-sequence "αβγδεζ")))
    (put-text-property 0 2 'face 'bold s)
    (put-text-property 2 4 'face 'italic s)
    (put-text-property 4 6 'invisible t s)
    (should (= (next-single-char-property-change 0 'invisible s) 4))
    (should (= (next-single-char-property-change 0 'invisible s 3) 3))
    (should (= (next-single-char-property-change 0 'invisible s 99) 4))
    (should (= (next-single-char-property-change 4 'invisible s 99) 99))
    (should (= (next-single-char-property-change 6 'invisible s 99) 99))
    (should (= (next-single-char-property-change 4 'invisible s 2) 2))
    (should (= (next-single-char-property-change 0 'missing "" 10) 10))
    (should (= (next-single-char-property-change 0 'missing "") 0)))
  ;; String with alias.
  (let ((s (copy-sequence "αβγδ"))
        (char-property-alias-alist '((face font-lock-face))))
    (put-text-property 2 4 'font-lock-face 'bold s)
    (should (= (next-single-char-property-change 0 'face s) 2))))

(ert-deftest perf-prop-motion-forward-hidden-lines ()
  "Forward `line-move' skips folded regions, adjacent specs, narrowing, and overlays."
  ;; Single folded region + adjacent different invisible specs.
  (with-temp-buffer
    (setq-local buffer-invisibility-spec '(a (b . t)))
    (insert "line-1\n")
    (let ((p1 (1- (point))))
      (dotimes (i 50) (insert (format "a-%d\n" i)))
      (put-text-property p1 (point) 'invisible 'a))
    (let ((p2 (point)))
      (dotimes (i 50) (insert (format "b-%d\n" i)))
      (put-text-property p2 (point) 'invisible 'b))
    (let ((p3 (point)))
      (dotimes (i 5) (insert (format "c-%d\n" i)))
      ;; `c' is NOT in `buffer-invisibility-spec', so these lines are visible!
      (put-text-property p3 (point) 'invisible 'c)
      (let ((line-move-ignore-invisible t)
            (line-move-visual nil))
        (goto-char (point-min))
        (line-move 1)
        (should (looking-at "c-1\n"))
        (line-move 1)
        (should (looking-at "c-2\n")))))
  ;; Hidden region running all the way to ZV (no trailing visible newline).
  (with-temp-buffer
    (insert "top\n")
    (let ((p (1- (point))))
      (dotimes (_ 30) (insert "hidden\n"))
      (put-text-property p (point) 'invisible t))
    (let ((line-move-ignore-invisible t)
          (line-move-visual nil))
      (goto-char (point-min))
      (condition-case nil (line-move 1) (end-of-buffer nil))
      (should (= (point) (point-max)))))
  ;; Narrowed region ending inside a hidden span.
  (with-temp-buffer
    (insert "top\n")
    (let ((p (1- (point))))
      (dotimes (_ 20) (insert "hidden\n"))
      (put-text-property p (point) 'invisible t))
    (insert "after\n")
    (narrow-to-region 1 60)
    (let ((line-move-ignore-invisible t)
          (line-move-visual nil))
      (goto-char (point-min))
      (condition-case nil (line-move 1) (end-of-buffer nil))
      (should (= (point) (point-max))))))

(ert-deftest perf-prop-motion-window-scoped-invisible-overlay ()
  "Window-scoped overlays for another window do not hide lines in the selected window."
  (let ((buf (generate-new-buffer " *perf-win-ov*"))
        (other-win (minibuffer-window)))
    (unwind-protect
        (progn
          (set-window-buffer (selected-window) buf)
          (with-current-buffer buf
            (insert "line-0\n")
            (let ((p1 (1- (point))))
              (dotimes (i 10) (insert (format "part1-%d\n" i)))
              (let ((mid (point)))
                (dotimes (i 10) (insert (format "part2-%d\n" i)))
                ;; `ov-other' covers part1+part2 for OTHER window only.
                (let ((ov-other (make-overlay p1 (point)))
                      (ov-mine (make-overlay p1 mid)))
                  (overlay-put ov-other 'invisible t)
                  (overlay-put ov-other 'window other-win)
                  (overlay-put ov-mine 'invisible t)
                  (overlay-put ov-mine 'window (selected-window))
                  (let ((line-move-ignore-invisible t)
                        (line-move-visual nil))
                    (goto-char (point-min))
                    (line-move 1)
                    ;; Must stop at part2-1 (after first visible newline at end of part2-0),
                    ;; NOT skip past part2!
                    (should (looking-at "part2-1\n"))))))))
      (kill-buffer buf))))

(provide 'perf-prop-motion-tests)
;;; perf-prop-motion-tests.el ends here
