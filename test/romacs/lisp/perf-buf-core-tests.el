;;; perf-buf-core-tests.el --- Tests for undo markers, compare-buffer-substrings, translate-region-internal -*- lexical-binding: t; -*-

;;; Commentary:
;; Edge-case and GNU-parity tests covering:
;; 1. Undo marker adjustments on deletion (boundaries, biases, indirect buffers,
;;    marker moves, GC, and `buffer-swap-text').
;; 2. Streaming `compare-buffer-substrings' (same/mixed multibyte/unibyte,
;;    overlapping same-buffer spans, UTF-8/raw bytes, `case-fold-search',
;;    custom case tables, narrowing, and errors).
;; 3. Single-pass `translate-region-internal' (in-place, length-changing,
;;    mixed edits, sequences, empty replacements, text properties, markers,
;;    point, narrowing, overlays, and indirect buffers).

;;; Code:

(require 'ert)

(ert-deftest perf-buf-core-undo-markers-boundaries-and-restore ()
  "Boundary and interior markers adjust and undo identically to GNU."
  (with-temp-buffer
    (insert "abcdefghij")
    (let ((m-a-left (copy-marker 3 nil))
          (m-a-right (copy-marker 3 t))
          (m-mid-left (copy-marker 5 nil))
          (m-mid-right (copy-marker 6 t))
          (m-z-left (copy-marker 8 nil))
          (m-z-right (copy-marker 8 t)))
      (setq buffer-undo-list nil)
      (delete-region 3 8)
      (should (equal (buffer-string) "abhij"))
      ;; Stationary boundary markers (left at a, right at z) need no undo entry.
      (let ((recorded (delq nil (mapcar (lambda (e) (and (consp e) (markerp (car e)) (car e)))
                                        buffer-undo-list))))
        (should-not (memq m-a-left recorded))
        (should-not (memq m-z-right recorded))
        (should (equal recorded (list m-z-left m-mid-right m-mid-left m-a-right))))
      (primitive-undo 1 buffer-undo-list)
      (should (equal (buffer-string) "abcdefghij"))
      (should (equal (mapcar #'marker-position
                             (list m-a-left m-a-right m-mid-left m-mid-right m-z-left m-z-right))
                     '(3 3 5 6 8 8))))))

(ert-deftest perf-buf-core-undo-markers-indirect-gc-and-move ()
  "Markers moved across indirect buffers and surviving GC undo accurately."
  (let* ((base (generate-new-buffer " *pbc-base*"))
         (ind (make-indirect-buffer base " *pbc-ind*")))
    (unwind-protect
        (with-current-buffer base
          (insert "0123456789abcdef")
          (let ((m1 (copy-marker 5 nil))
                (m2 (with-current-buffer ind (copy-marker 7 t)))
                (m3 (copy-marker 9 nil)))
            (set-marker m1 6 ind)
            (set-marker m3 nil)
            (set-marker m3 8 base)
            (garbage-collect)
            (setq buffer-undo-list nil)
            (delete-region 4 11)
            (let ((recorded (delq nil (mapcar (lambda (e) (and (consp e) (markerp (car e)) e))
                                              buffer-undo-list))))
              (should (= (length recorded) 3))
              (should (equal (cdr (assq m1 recorded)) -2))
              (should (equal (cdr (assq m2 recorded)) 4))
              (should (equal (cdr (assq m3 recorded)) -4)))
            (primitive-undo 1 buffer-undo-list)
            (should (equal (buffer-string) "0123456789abcdef"))
            (should (= (marker-position m3) 8))))
      (when (buffer-live-p ind) (kill-buffer ind))
      (when (buffer-live-p base) (kill-buffer base)))))

(ert-deftest perf-buf-core-undo-markers-buffer-swap-text ()
  "Markers retargeted by `buffer-swap-text' adjust and undo properly."
  (let ((b1 (generate-new-buffer " *pbc-swap1*"))
        (b2 (generate-new-buffer " *pbc-swap2*")))
    (unwind-protect
        (progn
          (with-current-buffer b1 (insert "abcdef"))
          (with-current-buffer b2 (insert "123456"))
          (let ((m1 (with-current-buffer b1 (copy-marker 4 nil))))
            (with-current-buffer b1 (buffer-swap-text b2))
            (should (eq (marker-buffer m1) b2))
            (with-current-buffer b2
              (setq buffer-undo-list nil)
              (delete-region 2 6)
              (primitive-undo 1 buffer-undo-list)
              (should (equal (buffer-string) "abcdef"))
              (should (= (marker-position m1) 4)))))
      (when (buffer-live-p b1) (kill-buffer b1))
      (when (buffer-live-p b2) (kill-buffer b2)))))

(ert-deftest perf-buf-core-compare-substrings-multibyte-and-overlap ()
  "Streaming `compare-buffer-substrings' matches GNU across UTF-8 and overlaps."
  (with-temp-buffer
    (insert "αβγ" (make-string 5000 ?a) "λ中🦀x")
    (let ((b1 (current-buffer)))
      (with-temp-buffer
        (insert "αβγ" (make-string 5000 ?a) "λ中🦀y")
        (let ((case-fold-search nil))
          (should (= (compare-buffer-substrings b1 nil nil nil nil nil) -5007))
          (should (= (compare-buffer-substrings nil nil nil b1 nil nil) 5007))
          (should (= (compare-buffer-substrings b1 1 5007 nil 1 5007) 0))
          ;; Reversed bounds and prefix length difference.
          (should (= (compare-buffer-substrings b1 5007 1 nil 1 5006) 5006))
          (should (= (compare-buffer-substrings b1 1 5005 nil 1 5007) -5005))
          ;; Same-buffer overlapping ranges.
          (should (= (compare-buffer-substrings b1 4 4500 b1 5 4501) 0))
          (should (= (compare-buffer-substrings b1 4 5005 b1 5 5006) -5000)))))))

(ert-deftest perf-buf-core-compare-substrings-case-fold-and-unibyte ()
  "Case folding, custom case tables, raw bytes, and mixed unibyte match GNU."
  (let ((b1 (generate-new-buffer " *pbc-cmp1*"))
        (b2 (generate-new-buffer " *pbc-cmp2*")))
    (unwind-protect
        (progn
          (with-current-buffer b1 (insert (make-string 4500 ?a) "Éx"))
          (with-current-buffer b2 (insert (make-string 4500 ?A) "éy"))
          (let ((case-fold-search t))
            (should (= (compare-buffer-substrings b1 nil nil b2 nil nil) -4502))
            (should (= (compare-buffer-substrings b1 1 4502 b2 1 4502) 0)))
          (let ((case-fold-search nil))
            (should (= (compare-buffer-substrings b1 nil nil b2 nil nil) 1)))
          ;; Unibyte vs multibyte high bytes and raw bytes.
          (with-current-buffer b1
            (erase-buffer)
            (set-buffer-multibyte nil)
            (insert "a\200\377"))
          (with-current-buffer b2
            (erase-buffer)
            (set-buffer-multibyte t)
            (insert "a" (string-to-multibyte (unibyte-string 128 254))))
          (let ((case-fold-search nil))
            (should (= (compare-buffer-substrings b1 nil nil b2 nil nil) 3))
            (should (= (compare-buffer-substrings b1 1 3 b2 1 3) 0)))
          ;; Raw byte 0x3FFF80 > Unicode U+00E9 (é).
          (with-current-buffer b2
            (erase-buffer)
            (insert "aé"))
          (let ((case-fold-search nil))
            (should (= (compare-buffer-substrings b1 1 3 b2 1 3) 2))))
      (kill-buffer b1)
      (kill-buffer b2))))

(ert-deftest perf-buf-core-translate-region-unibyte-table ()
  "Compare a byte with the input character before turning it into raw text."
  (with-temp-buffer
    (insert "aéÿ")
    (let ((table (make-string 256 0)))
      (dotimes (i 256) (aset table i i))
      (aset table ?a ?A)
      (aset table ?ÿ 233)
      (should-not (multibyte-string-p table))
      (should (= (translate-region 1 4 table) 2))
      (should (equal (string-to-list (buffer-string)) (list ?A ?é (unibyte-char-to-multibyte 233)))))))

(ert-deftest perf-buf-core-translate-region-undo-without-hooks ()
  "Undo ROT13 or normalization without crossing into the preceding insertion."
  (require 'ucs-normalize)
  (dolist (case '((rot13-region "Secret text" "Frperg grkg")
                  (ucs-normalize-NFC-region "Cafe\u0301 \u212b" "Café Å")))
    (with-temp-buffer
      (buffer-enable-undo)
      (insert "Keep. ")
      (undo-boundary)
      (insert (nth 1 case))
      (undo-boundary)
      (let ((inhibit-modification-hooks t))
        (funcall (car case) 7 (point-max)))
      (should (equal (buffer-string) (concat "Keep. " (nth 2 case))))
      (primitive-undo 1 buffer-undo-list)
      (should (equal (buffer-string) (concat "Keep. " (nth 1 case)))))))

(ert-deftest perf-buf-core-translate-region-change-order-and-undo ()
  "Hooks see each edit in order and undo restores only this translation."
  (with-temp-buffer
    (buffer-enable-undo)
    (insert (propertize "Ωabcdfg!" 'face 'bold))
    (narrow-to-region 2 8)
    (goto-char 6)
    (set-buffer-modified-p nil)
    (undo-boundary)
    (let* ((table (make-char-table 'translation-table))
           (log nil)
           (first-change-hook (list (lambda () (push 'first log))))
           (before-change-functions (list (lambda (a z) (push (list 'before a z) log))))
           (after-change-functions
            (list (lambda (a z old)
                    (push (list 'after a z old (buffer-string) (point)) log)))))
      (aset table ?a ?A)
      (aset table ?b ?λ)
      (aset table ?c [?C ?D])
      (aset table ?d [])
      (aset table ?f '(([?f ?g] . ?X)))
      (should (= 5 (translate-region-internal 8 2 table)))
      (should (equal (nreverse log)
                     '(first (before 2 8) (after 2 3 1 "Abcdfg" 6)
                       (before 3 4) (after 3 4 1 "Aλcdfg" 6)
                       (before 4 5) (after 4 6 1 "AλCDdfg" 7)
                       (before 6 7) (after 6 6 1 "AλCDfg" 6)
                       (before 6 8) (after 6 7 2 "AλCDX" 6)))))
    (primitive-undo 1 buffer-undo-list)
    (should-not (buffer-modified-p))
    (should (equal-including-properties (buffer-string) (propertize "abcdfg" 'face 'bold)))))

(ert-deftest perf-buf-core-translate-region-hook-error ()
  "A hook can change later mappings and leave an undoable prefix on error."
  (with-temp-buffer
    (insert "abc")
    (buffer-enable-undo)
    (let* ((table (make-char-table 'translation-table))
           (after-change-functions
            (list (lambda (beg _end _old)
                    (if (= beg 1) (aset table ?b ?B) (error "Stop"))))))
      (aset table ?a ?A)
      (aset table ?c ?C)
      (should-error (translate-region-internal 1 4 table))
      (should-not after-change-functions)
      (should (equal (buffer-string) "ABc")))
    (primitive-undo 1 buffer-undo-list)
    (should (equal (buffer-string) "abc"))))

(ert-deftest perf-buf-core-translate-region-mixed-props-markers-point ()
  "Single-pass `translate-region-internal' keeps GNU props, markers, point."
  (let ((tt (make-translation-table-from-alist
             '((?a . ?A)
               (?b . [?X ?Y])
               (?c . [?C])
               (?d . [])
               ([?e ?f] . [?1 ?2 ?3])))))
    (with-temp-buffer
      (insert (propertize "abzcd ef!" 'face 'bold))
      (goto-char 7) ; before ?e
      (let ((m1 (copy-marker 2 nil))  ; at ?b start
            (m2 (copy-marker 3 t))    ; at ?z (end of ?b)
            (m3 (copy-marker 8 nil))  ; inside ef (between e and f)
            (m4 (copy-marker 9 t)))   ; after f (at !)
        (let ((cnt (translate-region-internal 1 (point-max) tt)))
          ;; a->A(1), b->XY(2), c->C(1), d->[](0), ef->123(3) => 7
          (should (= cnt 7))
          (should (equal (buffer-string) "AXYzC 123!"))
          ;; In-place (?a->?A) and unchanged (?z, ?\s, ?!) keep 'face;
          ;; non-scalar/length-changing (XY, C, 123) lose 'face.
          (should (eq (get-text-property 1 'face) 'bold))
          (should-not (get-text-property 2 'face))
          (should-not (get-text-property 3 'face))
          (should (eq (get-text-property 4 'face) 'bold))
          (should-not (get-text-property 5 'face))
          (should (eq (get-text-property 6 'face) 'bold))
          (should-not (get-text-property 7 'face))
          (should (eq (get-text-property 10 'face) 'bold))
          (should (= (point) 7))
          (should (equal (mapcar #'marker-position (list m1 m2 m3 m4)) '(2 4 7 10))))))))

(ert-deftest perf-buf-core-translate-region-overlays-narrowing-indirect ()
  "Translation handles overlays, evaporation, narrowing, and indirect buffers."
  (let ((tt (make-translation-table-from-alist '((?a . [?x ?y]) (?b . ?B) (?d . [])))))
    (with-temp-buffer
      (insert "012abd6")
      (narrow-to-region 3 7) ; "2abd"
      (let ((ov-grow (make-overlay 4 5))
            (ov-evap (make-overlay 6 7)))
        (overlay-put ov-evap 'evaporate t)
        (should (= (translate-region-internal (point-min) (point-max) tt) 3))
        (should (equal (buffer-string) "2xyB"))
        (should (eq (overlay-buffer ov-grow) (current-buffer)))
        (should (= (overlay-start ov-grow) 4))
        (should (= (overlay-end ov-grow) 6))
        (should-not (overlay-buffer ov-evap)))
      (widen)
      (should (equal (buffer-string) "012xyB6")))
    ;; Indirect buffer path.
    (let* ((base (generate-new-buffer " *pbc-tr-base*"))
           (ind (make-indirect-buffer base " *pbc-tr-ind*")))
      (unwind-protect
          (progn
            (with-current-buffer base (insert "aabb"))
            (with-current-buffer ind (goto-char 4))
            (with-current-buffer base
              (should (= (translate-region-internal 1 5 tt) 6))
              (should (equal (buffer-string) "xyxyBB")))
            (with-current-buffer ind
              (should (equal (buffer-string) "xyxyBB"))
              (should (= (point) 6))))
        (when (buffer-live-p ind) (kill-buffer ind))
        (when (buffer-live-p base) (kill-buffer base))))))

(ert-deftest perf-buf-core-transpose-regions-markers-and-overlays ()
  "`transpose-regions' moves markers and preserves overlays across the span."
  (with-temp-buffer
    (insert "0123456789")
    (let ((m-in1 (copy-marker 3))
          (m-mid (copy-marker 5))
          (m-in2 (copy-marker 8))
          (m-out (copy-marker 10))
          (ov-in (make-overlay 3 6))
          (ov-out (make-overlay 9 11)))
      (transpose-regions 2 4 7 9)
      ;; "0" + "67" + "345" + "12" + "89" => "0673451289"
      (should (equal (buffer-string) "0673451289"))
      (should (equal (mapcar #'marker-position (list m-in1 m-mid m-in2 m-out))
                     '(8 5 3 10)))
      (should (equal (list (overlay-start ov-in) (overlay-end ov-in)
                           (overlay-start ov-out) (overlay-end ov-out))
                     '(3 6 9 11))))))

(ert-deftest perf-buf-core-translate-region-partial-error-and-max-len ()
  "Translation commits valid prefix before a later mapping error and rejects >MAX_LEN without OOM."
  (with-temp-buffer
    (insert "ab")
    (let ((tt (make-char-table 'translation-table)))
      (aset tt ?a ?x)
      (aset tt ?b [bad])
      (should-error (translate-region-internal 1 3 tt) :type 'wrong-type-argument)
      (should (equal (buffer-string) "xb"))))
  (with-temp-buffer
    (insert (make-string 65536 ?a))
    (let ((tt (make-char-table 'translation-table)))
      (aset tt ?a (make-vector 65536 ?x))
      (should-error (translate-region-internal (point-min) (point-max) tt))))
  ;; Context-dependent sequence fallback must not be cached across subsequent sequence matches.
  (with-temp-buffer
    (insert (make-string 129 ?a))
    (dotimes (_ 65536) (insert "ab"))
    (let ((tt (make-char-table 'translation-table)))
      (aset tt ?a (list (cons [?a ?b] [?y])
                        (cons [?a] (make-vector 65536 ?x))))
      (should (= (translate-region-internal (point-min) (point-max) tt)
                 (+ (* 129 65536) 65536)))
      (should (= (buffer-size) (+ (* 129 65536) 65536))))))

(provide 'perf-buf-core-tests)
;;; perf-buf-core-tests.el ends here
