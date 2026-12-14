;;; perf2-org-core-undo-align-tests.el --- Parity tests for Lane 2C -*- lexical-binding: t; -*-

;;; Commentary:
;; Comprehensive behavioral parity and differential fuzz tests for:
;;   - org-id (org-id-hash-to-alist, org-id-add-location)
;;   - org-footnote (all-labels, unique-label, renumber-fn:N, sort, normalize)
;;   - org-agenda (remove-marked-text, bulk-toggle-all, bulk-action)
;;   - org (org-map-entries)
;;   - align (align-region with exclude-areas and repeat columns)
;;   - simple (undo-make-selective-list / undo-adjust-pos piecewise-affine treap)
;;   - project (project-subtract-directories, vc-git-project-list-files)

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'org)
(require 'org-id)
(require 'org-footnote)
(require 'org-agenda)
(require 'align)
(require 'project)
(require 'vc-git)

(declare-function undo--delta-index-from-list "simple" (deltas))
(declare-function undo--delta-index-push "simple" (index p delta))

;;; 1. org-id parity & external mutation safety

(defun perf2-test--ref-hash-to-alist (hash)
  "Reference `org-id-hash-to-alist' using linear `assoc'."
  (let (res x)
    (maphash
     (lambda (k v)
       (if (setq x (assoc v res))
           (setcdr x (cons k (cdr x)))
         (push (list v k) res)))
     hash)
    res))

(ert-deftest perf2-org-id-hash-to-alist-parity ()
  "Verify `org-id-hash-to-alist' matches reference order for small & large hashes."
  (dolist (spec '((0 . 1) (5 . 3) (8 . 4) (9 . 3) (200 . 40)))
    (let* ((n-ids (car spec))
           (n-files (cdr spec))
           (h (make-hash-table :test #'equal)))
      (dotimes (i n-ids)
        (puthash (format "id-%04d" i)
                 (format "/tmp/vault/file-%03d.org" (mod i n-files))
                 h))
      (should (equal (org-id-hash-to-alist h)
                     (perf2-test--ref-hash-to-alist h))))))

(ert-deftest perf2-org-id-add-location-mutations ()
  "Verify `org-id-add-location' tracks external mutations of `org-id-files'."
  (let ((org-id-track-globally t)
        (org-id-locations (make-hash-table :test #'equal))
        (org-id-files nil))
    (should-error (org-id-add-location "id-err" nil))
    (let ((r1 (org-id-add-location "id-1" "/tmp/a.org"))
          (r2 (org-id-add-location "id-2" "/tmp/a.org"))
          (r3 (org-id-add-location "id-3" "/tmp/b.org"))
          (r4 (org-id-add-location "id-4" "/tmp/c.org")))
      (should (equal r1 '("/tmp/a.org")))
      (should (null r2))
      (should (equal r3 '("/tmp/b.org" "/tmp/a.org")))
      (should (equal r4 '("/tmp/c.org" "/tmp/b.org" "/tmp/a.org"))))
    ;; External middle-element deletion via setq + delete.
    (setq org-id-files (delete "/tmp/b.org" org-id-files))
    (should (equal (org-id-add-location "id-5" "/tmp/b.org")
                   '("/tmp/b.org" "/tmp/c.org" "/tmp/a.org")))
    ;; External in-place head replacement.
    (setcar org-id-files "/tmp/x.org")
    (should (equal (org-id-add-location "id-6" "/tmp/b.org")
                   '("/tmp/b.org" "/tmp/x.org" "/tmp/c.org" "/tmp/a.org")))
    ;; Dynamic let-binding isolation and unwinding.
    (let ((org-id-files '("/tmp/local.org")))
      (should (null (org-id-add-location "id-7" "/tmp/local.org")))
      (should (equal (org-id-add-location "id-8" "/tmp/a.org")
                     '("/tmp/a.org" "/tmp/local.org"))))
    ;; Outer `org-id-files' must still recognize existing & missing entries.
    (should (null (org-id-add-location "id-9" "/tmp/a.org")))
    (should (equal (car (org-id-add-location "id-10" "/tmp/local.org"))
                   "/tmp/local.org"))
    ;; Promote past 8 files into hash-backed mode and test external mutations again.
    (dotimes (i 12)
      (org-id-add-location (format "bulk-%d" i) (format "/tmp/bulk-%d.org" i)))
    (should (null (org-id-add-location "bulk-dup" "/tmp/bulk-5.org")))
    ;; In-place mutations WITHOUT setq: `delete' middle element and `nconc' tail.
    (delete "/tmp/bulk-5.org" org-id-files)
    (should (equal (car (org-id-add-location "bulk-readd" "/tmp/bulk-5.org"))
                   "/tmp/bulk-5.org"))
    (nconc org-id-files (list "/tmp/tail-nconc.org"))
    (should (null (org-id-add-location "bulk-tail" "/tmp/tail-nconc.org")))
    (setcar org-id-files "/tmp/head-replaced.org")
    (should (equal (car (org-id-add-location "bulk-readd2" "/tmp/bulk-5.org"))
                   "/tmp/bulk-5.org"))))

;;; 2. org-footnote parity

(ert-deftest perf2-org-footnote-unique-label-edges ()
  "Verify `org-footnote-unique-label' matches GNU on numeric and tricky labels."
  (should (equal (org-footnote-unique-label '("a" "b")) "1"))
  (should (equal (org-footnote-unique-label '("1" "02" "3")) "2"))
  (should (equal (org-footnote-unique-label '("1" "2" "3")) "4"))
  (should (equal (org-footnote-unique-label '("1" "1" "2" "999999999999999999999")) "3"))
  (should (equal (org-footnote-unique-label (list (propertize "1" 'face 'bold) "2")) "3"))
  (let ((labels (cl-loop for i from 1 to 250 collect (number-to-string i))))
    (should (equal (org-footnote-unique-label labels) "251"))
    (should (equal (org-footnote-unique-label (delete "137" (copy-sequence labels))) "137"))))

(ert-deftest perf2-org-footnote-all-labels-renumber-sort-normalize ()
  "Verify all-labels, renumber-fn:N, sort (first-wins + nested), and normalize."
  ;; all-labels ignores narrowing and keeps reverse first-appearance order.
  (with-temp-buffer
    (org-mode)
    (insert "A[fn:beta] B[fn:alpha] C[fn:beta]\n\n[fn:alpha] def a\n[fn:gamma] def g\n")
    (narrow-to-region 1 12)
    (should (equal (org-footnote-all-labels) '("gamma" "alpha" "beta"))))
  ;; renumber-fn:N with duplicate refs and unreferenced numeric definitions.
  (with-temp-buffer
    (org-mode)
    (insert "X[fn:10] Y[fn:2] Z[fn:10] W[fn:named]\n\n"
            "[fn:2] d2\n[fn:99] orphan1\n[fn:10] d10\n[fn:99] orphan2\n[fn:named] dn\n")
    (org-footnote-renumber-fn:N)
    (should (equal (buffer-string)
                   (concat "X[fn:1] Y[fn:2] Z[fn:1] W[fn:named]\n\n"
                           "[fn:2] d2\n[fn:3] orphan1\n[fn:1] d10\n[fn:4] orphan2\n[fn:named] dn\n"))))
  ;; sort: duplicate definitions (first wins), nested refs, unreferenced order.
  (with-temp-buffer
    (org-mode)
    (let ((org-footnote-section "Footnotes"))
      (insert "Top[fn:a] Next[fn:b] Inline[fn:inl:text] Missing[fn:miss]\n\n"
              "* Footnotes\n\n"
              "[fn:b] def b\n\n"
              "[fn:a] def a with nested[fn:n1]\n\n"
              "[fn:a] duplicate a ignored\n\n"
              "[fn:n1] def n1\n\n"
              "[fn:u1] unref 1\n\n"
              "[fn:u2] unref 2\n")
      (org-footnote-sort)
      (let ((s (buffer-string)))
        (should (string-match-p "\\[fn:a\\] def a with nested\\[fn:n1\\]" s))
        (should-not (string-match-p "duplicate a ignored" s))
        (should (string-match-p "\\[fn:miss\\] DEFINITION NOT FOUND\\." s))
        (should (< (string-match "^\\[fn:a\\]" s) (string-match "^\\[fn:n1\\]" s)))
        (should (< (string-match "^\\[fn:n1\\]" s) (string-match "^\\[fn:b\\]" s)))
        (should (< (string-match "^\\[fn:u2\\]" s) (string-match "^\\[fn:u1\\]" s))))))
  ;; normalize: named, anonymous, inline, duplicate ref, unreferenced def.
  (with-temp-buffer
    (org-mode)
    (let ((org-footnote-section "Footnotes"))
      (insert "P[fn:foo] Q[fn::anon body] R[fn:foo] S[fn:inl:inline body]\n\n"
              "* Footnotes\n\n"
              "[fn:foo] foo def\n\n"
              "[fn:unused] unused def\n")
      (org-footnote-normalize)
      (let ((s (buffer-string)))
        (should (string-match-p "^P\\[fn:1\\] Q\\[fn:2\\] R\\[fn:1\\] S\\[fn:3\\]" s))
        (should (string-match-p "\\[fn:1\\] foo def" s))
        (should (string-match-p "\\[fn:2\\] anon body" s))
        (should (string-match-p "\\[fn:3\\] inline body" s))
        (should (string-match-p "\\[fn:4\\] unused def" s))))))

;;; 3. org-agenda & org-map-entries parity

(ert-deftest perf2-org-agenda-remove-marked-text-parity ()
  "Verify `org-agenda-remove-marked-text' matches full rescan across edge cases."
  (with-temp-buffer
    (insert (propertize "A" 'mark t)
            "keep1"
            (propertize "BB" 'mark t)
            (propertize "CC" 'mark t)
            "keep2"
            (propertize "DD" 'mark 'other)
            (propertize "E" 'mark t))
    (org-agenda-remove-marked-text 'mark)
    (should (equal (buffer-string) "keep1keep2DD")))
  (with-temp-buffer
    (insert (propertize "x" 'tag 'drop) "mid" (propertize "y" 'tag 'keep)
            (propertize "z" 'tag 'drop))
    (org-agenda-remove-marked-text 'tag 'drop)
    (should (equal (buffer-string) "midy"))))

(defun perf2-test--make-agenda-fixture (n)
  "Create (SRC-BUF AGENDA-BUF MARKERS) with N Org tasks and agenda lines."
  (let ((src (generate-new-buffer " *perf2-org-src*"))
        (ag (generate-new-buffer " *perf2-org-ag*"))
        markers)
    (with-current-buffer src
      (org-mode)
      (dotimes (i n)
        (let ((p (point)))
          (insert (format "* TODO Task %03d\n" i))
          (push (copy-marker p) markers))))
    (setq markers (nreverse markers))
    (with-current-buffer ag
      (insert "Week-agenda:\n")
      (dotimes (i n)
        (let ((m (nth i markers)))
          (insert (propertize (format "  cat:  TODO Task %03d" i)
                              'org-hd-marker m
                              'txt (format "Task %03d" i))
                  "\n"))))
    (list src ag markers)))

(ert-deftest perf2-org-agenda-bulk-toggle-all-parity ()
  "Verify `org-agenda-bulk-toggle-all' preserves exact order, overlays, external marks."
  (cl-destructuring-bind (src ag markers) (perf2-test--make-agenda-fixture 8)
    (unwind-protect
        (with-current-buffer ag
          (let ((ext (with-current-buffer src (copy-marker (point-max))))
                (org-agenda-bulk-marked-entries nil))
            (goto-char (point-min))
            (forward-line 1) (org-agenda-bulk-mark)
            (forward-line 1) (org-agenda-bulk-mark)
            (forward-line 1) (org-agenda-bulk-mark)
            (setq org-agenda-bulk-marked-entries
                  (append org-agenda-bulk-marked-entries (list ext)))
            (let ((before (copy-sequence org-agenda-bulk-marked-entries)))
              (org-agenda-bulk-toggle-all)
              (should (equal org-agenda-bulk-marked-entries
                             (list (nth 7 markers) (nth 6 markers)
                                   (nth 5 markers) (nth 3 markers)
                                   (nth 1 markers) ext)))
              (org-agenda-bulk-toggle-all)
              (should (equal org-agenda-bulk-marked-entries before)))))
      (dolist (m markers) (set-marker m nil))
      (kill-buffer ag)
      (kill-buffer src))))

(ert-deftest perf2-org-agenda-bulk-toggle-all-equal-and-diary ()
  "Verify `org-agenda-bulk-toggle-all' removes equal-not-eq marks and skips diary links."
  (cl-destructuring-bind (src ag markers) (perf2-test--make-agenda-fixture 4)
    (unwind-protect
        (with-current-buffer ag
          (let* ((eq-copy (with-current-buffer src
                            (copy-marker (marker-position (nth 0 markers)))))
                 (diary-m (with-current-buffer src (copy-marker (point-max))))
                 (org-agenda-bulk-marked-entries nil))
            (unwind-protect
                (progn
                  ;; Add a diary-link line with `org-hd-marker' + `org-agenda-diary-link'.
                  (goto-char (point-max))
                  (insert (propertize "  diary: Event"
                                      'org-hd-marker diary-m
                                      'org-agenda-diary-link t
                                      'txt "Event")
                          "\n")
                  ;; Mark entry 0, then replace its stored marker with an equal-not-eq copy.
                  (goto-char (point-min))
                  (forward-line 1)
                  (org-agenda-bulk-mark)
                  (setq org-agenda-bulk-marked-entries (list eq-copy))
                  (org-agenda-bulk-toggle-all)
                  ;; Entry 0 must be unmarked via `equal', entries 1..3 marked, diary skipped.
                  (should-not (member eq-copy org-agenda-bulk-marked-entries))
                  (should-not (member diary-m org-agenda-bulk-marked-entries))
                  (should (equal org-agenda-bulk-marked-entries
                                 (list (nth 3 markers) (nth 2 markers) (nth 1 markers)))))
              (set-marker eq-copy nil)
              (set-marker diary-m nil))))
      (dolist (m markers) (set-marker m nil))
      (kill-buffer ag)
      (kill-buffer src))))

(ert-deftest perf2-org-agenda-bulk-action-indexed-and-fallback ()
  "Verify `org-agenda-bulk-action' works with source edits, deletions, and non-eq copies."
  (cl-destructuring-bind (src ag markers) (perf2-test--make-agenda-fixture 15)
    (unwind-protect
        (with-current-buffer ag
          (let* ((visited nil)
                 (copy-m (with-current-buffer src
                           (copy-marker (marker-position (nth 12 markers)))))
                 (org-agenda-bulk-marked-entries
                  (cl-loop for i in '(0 1 2 3 4 5 6 7 8 9 10 11 13 14)
                           collect (nth i markers)))
                 (org-agenda-persistent-marks nil)
                 (org-agenda-bulk-custom-functions
                  (list (list ?x (lambda ()
                                   (let ((m (get-text-property (point) 'org-hd-marker))
                                         (txt (get-text-property (point) 'txt)))
                                     (push txt visited)
                                     ;; Mutate source buffer to shift all later markers!
                                     (with-current-buffer (marker-buffer m)
                                       (save-excursion
                                         (goto-char m)
                                         (insert ";; shifted\n")))
                                     ;; When visiting Task 004, delete Task 005 line
                                     ;; and relocate Task 012 line to the end!
                                     (when (equal txt "Task 004")
                                       (save-excursion
                                         (forward-line 1)
                                         (delete-region (line-beginning-position)
                                                        (1+ (line-end-position))))
                                       (save-excursion
                                         (goto-char (point-min))
                                         (when (re-search-forward "Task 012" nil t)
                                           (let ((line (delete-and-extract-region
                                                        (line-beginning-position)
                                                        (1+ (line-end-position)))))
                                             (goto-char (point-max))
                                             (insert line)))))))))))
            ;; Include all 15 real markers plus a non-eq copy (which must skip like GNU).
            (setq org-agenda-bulk-marked-entries (cons copy-m (copy-sequence markers)))
            (cl-letf (((symbol-function 'read-char-exclusive) (lambda () ?x))
                      ((symbol-function 'org-agenda-redo) #'ignore))
              (org-agenda-bulk-action))
            (setq visited (nreverse visited))
            ;; Task 005 was deleted; Task 012 was relocated (exercises fallback); copy-m skipped.
            (should (= (length visited) 14))
            (should-not (member "Task 005" visited))
            (should (member "Task 012" visited))
            (should (equal (car visited) "Task 000"))
            (should (equal (car (last visited)) "Task 014"))
            (set-marker copy-m nil)))
      (dolist (m markers) (set-marker m nil))
      (kill-buffer ag)
      (kill-buffer src))))

(ert-deftest perf2-org-map-entries-multifile-order ()
  "Verify `org-map-entries' preserves exact entry order across multiple files."
  (let* ((dir (make-temp-file "perf2-org-map-" t))
         (files (cl-loop for i from 1 to 6
                         collect (expand-file-name (format "f%d.org" i) dir)))
         bufs)
    (unwind-protect
        (progn
          (cl-loop for f in files for i from 1 do
                   (with-temp-file f
                     (unless (= i 3) ; empty file in the middle
                       (insert (format "* H%d-a :t:\n* H%d-b :t:\n" i i)))))
          (let ((res (org-map-entries (lambda () (org-get-heading t t t t))
                                      "+t" files)))
            (setq bufs (delq nil (mapcar #'get-file-buffer files)))
            (should (equal res '("H1-a" "H1-b" "H2-a" "H2-b"
                                 "H4-a" "H4-b" "H5-a" "H5-b" "H6-a" "H6-b")))))
      (dolist (b bufs) (when (buffer-live-p b) (kill-buffer b)))
      (delete-directory dir t))))

;;; 4. align-region parity

(ert-deftest perf2-align-region-repeat-and-excludes ()
  "Verify `align-region' with repeat columns, overlapping excludes, touching excludes."
  ;; Multi-column repeat alignment.
  (with-temp-buffer
    (let ((indent-tabs-mode nil)
          (align-to-tab-stop nil))
      (insert "a,bb,ccc,d\n"
              "eeee,f,g,hhhh\n"
              "ii,jjjj,k,ll\n")
      (align-region (point-min) (point-max) 'entire
                    '((csv (regexp . ",\\(\\s-*\\)") (repeat . t) (spacing . 1)))
                    nil)
      (should (equal (buffer-string)
                     (concat "a,    bb,   ccc, d\n"
                             "eeee, f,    g,   hhhh\n"
                             "ii,   jjjj, k,   ll\n")))))
  ;; Overlapping and touching exclude areas (comments + strings).
  (with-temp-buffer
    (let ((indent-tabs-mode nil)
          (align-to-tab-stop nil))
      (insert "short = 1 # a = 2 \"x = 3\"\n"
              "very_long = 4 # \"y = 5\" z = 6\n"
              "m = \"a = b\" # c = d\n")
      (align-region (point-min) (point-max) 'entire
                    '((eq (regexp . "\\(\\s-*\\)=") (repeat . t) (spacing . 1)))
                    '((str (regexp . "\"\\([^\"]*\\)\""))
                      (cmt (regexp . "#\\(.*\\)$"))))
      (should (equal (buffer-string)
                     (concat "short     = 1 # a = 2 \"x = 3\"\n"
                             "very_long = 4 # \"y = 5\" z = 6\n"
                             "m         = \"a = b\" # c = d\n")))))
  ;; Touching exclude intervals with zero-width match at boundary.
  (with-temp-buffer
    (let ((indent-tabs-mode nil)
          (align-to-tab-stop nil))
      (insert "[aa][bb] x = 1\n[cc][dd] long = 2\n")
      (align-region (point-min) (point-max) 'entire
                    '((eq (regexp . "\\(\\s-*\\)=") (spacing . 1)))
                    '((br (regexp . "\\(\\[[^]]*\\]\\)") (repeat . t))))
      (should (equal (buffer-string)
                     "[aa][bb] x    = 1\n[cc][dd] long = 2\n"))))
  ;; Empty and single-line regions.
  (with-temp-buffer
    (align-region (point-min) (point-max) 'entire
                  '((eq (regexp . "\\(\\s-*\\)="))) nil)
    (should (equal (buffer-string) "")))
  (with-temp-buffer
    (let ((indent-tabs-mode nil)
          (align-to-tab-stop nil))
      (insert "a = 1\n")
      (align-region (point-min) (point-max) 'entire
                    '((eq (regexp . "\\(\\s-*\\)=") (spacing . 1))) nil)
      (should (equal (buffer-string) "a = 1\n")))))

(ert-deftest perf2-align-region-midline-regfunc-and-reversed-groups ()
  "Verify mid-line section breaks, backward-jumping regfunc, and reversed groups."
  ;; Mid-line section separator ";" with repeat t (GNU parity repro).
  (with-temp-buffer
    (let ((indent-tabs-mode t)
          (align-to-tab-stop t)
          (tab-width 8))
      (insert "a = 1 ; b = 2\nccc = 3 ; d = 4\n")
      (align-region (point-min) (point-max) ";"
                    '((r (regexp . "\\(\\s-*\\)=") (repeat . t)))
                    nil)
      (should (equal (buffer-string) "a\t= 1 ; b = 2\nccc\t\t= 3 ; d = 4\n"))))
  ;; Backward-jumping regfunc: hits 2nd exclude, jumps back into 1st exclude
  ;; (verifying excl-cursor resets), then aligns unexcluded matches.
  (with-temp-buffer
    (let ((indent-tabs-mode nil)
          (align-to-tab-stop nil)
          (step 0))
      (insert "\"a = 1\" x = 2 \"b = 3\"\nlongname = 4\n")
      (let* ((find-eq (lambda (n)
                        (save-excursion
                          (goto-char (point-min))
                          (dotimes (_ n) (re-search-forward "\\(\\s-*\\)="))
                          (match-data))))
             (m1 (funcall find-eq 1))
             (m2 (funcall find-eq 2))
             (m3 (funcall find-eq 3))
             (m4 (funcall find-eq 4))
             (regfunc (lambda (_bound _noerr)
                        (setq step (1+ step))
                        (let ((md (pcase step (1 m3) (2 m1) (3 m2) (4 m4))))
                          (when md
                            (set-match-data md)
                            (goto-char (match-end 0))
                            t)))))
        (align-region (point-min) (point-max) 'entire
                      `((r (regexp . ,regfunc) (repeat . t) (spacing . 1)))
                      '((str (regexp . "\"\\([^\"]*\\)\"") (repeat . t))))
        (should (equal (buffer-string)
                       "\"a = 1\" x = 2 \"b = 3\"\nlongname  = 4\n")))))
  ;; Reversed group order (2 1) where match-beginning(2) > match-end(1) with excludes.
  (with-temp-buffer
    (let ((indent-tabs-mode nil)
          (align-to-tab-stop nil))
      (insert "a = 1 : x # c = 2 : y\nlong = 3 : z\n")
      (align-region (point-min) (point-max) 'entire
                    '((r (regexp . "\\(\\s-*\\)=[^:\n]*\\(\\s-*\\):")
                         (group . (2 1))
                         (spacing . 1)))
                    '((cmt (regexp . "#\\(.*\\)$"))))
      (should (equal (buffer-string)
                     "a    = 1     : x # c = 2 : y\nlong = 3  : z\n")))))

;;; 5. simple.el selective undo differential fuzz tests

(defun perf2-test--ref-adjust-pos (pos deltas &optional use-<)
  "Reference O(N) `undo-adjust-pos' for differential verification."
  (dolist (d deltas pos)
    (when (if use-< (< (car d) pos) (<= (car d) pos))
      (setq pos (max (car d) (- pos (cdr d)))))))

(defun perf2-test--ref-selective-list (start end)
  "Reference `undo-make-selective-list' using pure list `undo-deltas'."
  (let ((ulist buffer-undo-list)
        (selective-list (list nil))
        undo-deltas undo-elt)
    (while ulist
      (when undo-no-redo
        (while (consp (gethash ulist undo-equiv-table))
          (setq ulist (gethash ulist undo-equiv-table))))
      (setq undo-elt (car ulist))
      (cond
       ((null undo-elt)
        (when (car selective-list) (push nil selective-list)))
       ((and (consp undo-elt) (eq (car undo-elt) t))
        (when (not undo-deltas) (push undo-elt selective-list)))
       ((markerp (car-safe undo-elt)) nil)
       (t
        (let ((adj (undo-adjust-elt undo-elt undo-deltas)))
          (if (undo-elt-in-region adj start end)
              (progn
                (setq end (+ end (cdr (undo-delta adj))))
                (push adj selective-list)
                (when (and (stringp (car-safe adj)) (integerp (cdr-safe adj)))
                  (let ((list-i (cdr ulist)))
                    (while (markerp (car-safe (car list-i)))
                      (push (pop list-i) selective-list)))))
            (setq undo-deltas
                  (if (fboundp 'undo--add-deltas)
                      (undo--add-deltas undo-elt undo-deltas)
                    (let ((d (undo-delta undo-elt)))
                      (if (= 0 (cdr d)) undo-deltas (cons d undo-deltas)))))))))
      (pop ulist))
    (nreverse selective-list)))

(defun perf2-test--lcg-next (state-cell)
  "Deterministic 30-bit LCG PRNG updating STATE-CELL."
  (let ((v (logand (+ (* 1103515245 (car state-cell)) 12345) #x3fffffff)))
    (setcar state-cell v)
    v))

(ert-deftest perf2-undo-treap-differential-fuzz ()
  "Fuzz piecewise-affine treap vs reference `undo-adjust-pos' across 1000 sequences."
  (let ((rng (list 424242)))
    (dotimes (trial 1000)
      (let* ((len (+ 1 (mod (perf2-test--lcg-next rng) 60)))
             (list-deltas nil)
             (idx (when (fboundp 'undo--delta-index-from-list)
                    (undo--delta-index-from-list nil))))
        (dotimes (_ len)
          (let* ((p (+ 1 (mod (perf2-test--lcg-next rng) 40)))
                 (mag (+ 1 (mod (perf2-test--lcg-next rng) 12)))
                 (d (if (zerop (mod (perf2-test--lcg-next rng) 2)) mag (- mag))))
            (push (cons p d) list-deltas)
            (when idx
              (undo--delta-index-push idx p d))))
        (when idx
          (dotimes (x 45)
            (should (= (undo-adjust-pos x idx nil)
                       (perf2-test--ref-adjust-pos x list-deltas nil)))
            (should (= (undo-adjust-pos x idx t)
                       (perf2-test--ref-adjust-pos x list-deltas t)))))
        ;; Also verify legacy list compatibility on `undo-adjust-pos'.
        (when (< trial 20)
          (should (= (undo-adjust-pos 15 list-deltas nil)
                     (perf2-test--ref-adjust-pos 15 list-deltas nil)))
          (should (= (undo-adjust-pos 15 list-deltas t)
                     (perf2-test--ref-adjust-pos 15 list-deltas t))))))))

(ert-deftest perf2-undo-make-selective-list-buffer-fuzz ()
  "Differential fuzz `undo-make-selective-list' on 150 random buffer edit histories."
  (let ((rng (list 987654)))
    (dotimes (_ 150)
      (with-temp-buffer
        (setq buffer-undo-list nil)
        (insert "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ\n")
        (undo-boundary)
        (let ((n-edits (+ 20 (mod (perf2-test--lcg-next rng) 45)))
              (m (copy-marker 15)))
          (unwind-protect
              (progn
                (dotimes (_ n-edits)
                  (let* ((sz (max 1 (- (point-max) (point-min))))
                         (pos (+ (point-min) (mod (perf2-test--lcg-next rng) sz)))
                         (op (mod (perf2-test--lcg-next rng) 5)))
                    (goto-char pos)
                    (cond
                     ((< op 2) ; insert
                      (insert (make-string (+ 1 (mod (perf2-test--lcg-next rng) 6)) ?a)))
                     ((< op 4) ; delete
                      (let ((end (min (point-max)
                                      (+ pos 1 (mod (perf2-test--lcg-next rng) 6)))))
                        (when (> end pos) (delete-region pos end))))
                     (t ; text property
                      (let ((end (min (point-max) (+ pos 3))))
                        (when (> end pos) (put-text-property pos end 'face 'bold)))))
                    (when (zerop (mod (perf2-test--lcg-next rng) 3))
                      (undo-boundary))))
                (when (> (- (point-max) (point-min)) 4)
                  (let* ((len (- (point-max) (point-min)))
                         (a (+ (point-min) (mod (perf2-test--lcg-next rng) (/ len 2))))
                         (b (+ a 1 (mod (perf2-test--lcg-next rng)
                                        (max 1 (- (point-max) a))))))
                    (should (equal (undo-make-selective-list a b)
                                   (perf2-test--ref-selective-list a b))))))
            (set-marker m nil)))))))

(ert-deftest perf2-undo-treap-random-isolation-and-group-promotion ()
  "Verify selective undo leaves global `random' state untouched and promotes groups."
  (random "perf2-undo-seed")
  (let ((expected-rand (random)))
    (with-temp-buffer
      (let (ul)
        (dotimes (i 30)
          (push (if (zerop (mod i 2))
                    (cons (+ 1 (* i 2)) (+ 3 (* i 2)))
                  (cons "ab" (+ 1 (* i 2))))
                ul))
        (push '(500 . 502) ul)
        (setq buffer-undo-list ul)
        (random "perf2-undo-seed")
        (let ((res (undo-make-selective-list 450 550)))
          (should (= (random) expected-rand))
          (should (equal res (perf2-test--ref-selective-list 450 550)))))))
  ;; Single combine-change-calls group adding >16 deltas promotes immediately.
  (with-temp-buffer
    (let* ((sub (cl-loop for i from 1 to 25 collect (cons (* i 2) (+ (* i 2) 2))))
           (group `(apply -50 (2 . 52) undo--wrap-and-run-primitive-undo 2 52 ,sub))
           (ul (list '(300 . 305) nil group '(400 . 405))))
      (setq buffer-undo-list ul)
      (should (equal (undo-make-selective-list 250 500)
                     (perf2-test--ref-selective-list 250 500))))))

;;; 6. project.el parity

(ert-deftest perf2-project-subtract-directories-parity ()
  "Verify `project-subtract-directories' handles symlinks, prefixes, missing dirs."
  (let* ((root (make-temp-file "perf2-proj-" t))
         (d1 (expand-file-name "dir/" root))
         (d2 (expand-file-name "dir2/" root))
         (d3 (expand-file-name "sub/nested/" root))
         (d-link (expand-file-name "link-to-dir" root))
         (d-missing (expand-file-name "nonexistent/" root)))
    (unwind-protect
        (progn
          (make-directory d1 t)
          (make-directory d2 t)
          (make-directory d3 t)
          (make-symbolic-link d1 d-link)
          (let* ((f-in-d1 (expand-file-name "a.el" d1))
                 (f-in-d2 (expand-file-name "b.el" d2))
                 (f-in-d3 (expand-file-name "c.el" d3))
                 (f-via-link (expand-file-name "a.el" d-link))
                 (f-dir-self (directory-file-name d1))
                 (files (list f-in-d1 f-in-d2 f-in-d3 f-via-link f-dir-self))
                 (dirs (list d1 d-missing)))
            (should (equal (project-subtract-directories files dirs)
                           (cl-set-difference files dirs :test #'file-in-directory-p)))
            (should (equal (project-subtract-directories files (list d-link))
                           (cl-set-difference files (list d-link)
                                              :test #'file-in-directory-p)))
            (should (equal (project-subtract-directories files (list d-missing))
                           files))
            (should (equal (project-subtract-directories files nil) files))
            (should (null (project-subtract-directories nil dirs)))))
      (delete-directory root t))))

(ert-deftest perf2-vc-git-project-list-files-submodules ()
  "Verify `vc-git-project-list-files' filters multiple submodules accurately."
  (let* ((root (make-temp-file "perf2-git-" t))
         (default-directory (file-name-as-directory root)))
    (unwind-protect
        (progn
          (should (zerop (call-process "git" nil nil nil "init" "-q")))
          (with-temp-file (expand-file-name "a.el" root) (insert "a\n"))
          (with-temp-file (expand-file-name "b.el" root) (insert "b\n"))
          (with-temp-file (expand-file-name "sub1" root) (insert "s1\n"))
          (with-temp-file (expand-file-name "sub2" root) (insert "s2\n"))
          (with-temp-file (expand-file-name ".gitmodules" root)
            (insert "[submodule \"s1\"]\n\tpath = sub1\n"
                    "[submodule \"s2\"]\n\tpath = sub2\n"))
          (should (zerop (call-process "git" nil nil nil "add"
                                       "a.el" "b.el" "sub1" "sub2" ".gitmodules")))
          (let* ((project-files-relative-names t)
                 (project-vc-merge-submodules nil)
                 (files (vc-git-project-list-files root nil)))
            (should (member "a.el" files))
            (should (member "b.el" files))
            (should-not (member "sub1" files))
            (should-not (member "sub2" files))))
      (delete-directory root t))))

(provide 'perf2-org-core-undo-align-tests)
;;; perf2-org-core-undo-align-tests.el ends here
