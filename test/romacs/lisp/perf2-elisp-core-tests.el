;;; perf2-elisp-core-tests.el --- Parity tests for core Elisp overhauls -*- lexical-binding: t; -*-

(require 'cl-lib)
(require 'dired)
(require 'dired-aux)
(require 'dom)
(require 'ert)
(require 'ibuf-ext)
(require 'ibuffer)
(require 'minibuffer)
(require 'tabulated-list)
(require 'xml)

(defun perf2-test--touch (dir name &optional content)
  "Create file NAME in DIR with CONTENT and return its full path."
  (let ((path (expand-file-name name dir)))
    (write-region (or content "") nil path nil 'silent)
    path))

(defun perf2-test--marked-names (buf &optional char)
  "Return sorted non-directory names marked with CHAR (default ?D) in BUF."
  (let ((mark (or char dired-del-marker))
        res)
    (with-current-buffer buf
      (save-excursion
        (goto-char (point-min))
        (while (not (eobp))
          (when (eq (following-char) mark)
            (let ((fn (dired-get-filename 'no-dir t)))
              (when fn (push fn res))))
          (forward-line 1))))
    (sort res #'string<)))

(ert-deftest perf2-dired-clean-directory-parity ()
  "Verify `dired-clean-directory' across versions, subdirs, and retention args."
  (let* ((dir (make-temp-file "perf2-clean-" t))
         (sub (expand-file-name "sub" dir))
         buf)
    (unwind-protect
        (progn
          (make-directory sub)
          (perf2-test--touch dir "foo")
          (dotimes (i 8)
            (perf2-test--touch dir (format "foo.~%d~" (1+ i))))
          (perf2-test--touch dir "foo.~bad~")
          (perf2-test--touch dir "plain.txt")
          (perf2-test--touch sub "bar")
          (dotimes (i 6)
            (perf2-test--touch sub (format "bar.~%d~" (1+ i))))
          (setq buf (dired-noselect dir))
          (with-current-buffer buf
            (dired-insert-subdir sub)
            (let ((dired-kept-versions 2)
                  (kept-old-versions 2))
              (dired-clean-directory nil))
            (should (equal (perf2-test--marked-names buf)
                           '("bar.~3~" "bar.~4~"
                             "foo.~2~" "foo.~3~" "foo.~4~" "foo.~5~" "foo.~6~")))
            (dired-unmark-all-marks)
            (let ((dired-kept-versions 1)
                  (kept-old-versions 1))
              (dired-clean-directory -3))
            (should (equal (perf2-test--marked-names buf)
                           '("bar.~4~" "bar.~5~"
                             "foo.~3~" "foo.~4~" "foo.~5~" "foo.~6~" "foo.~7~")))))
      (when (buffer-live-p buf) (kill-buffer buf))
      (delete-directory dir t))))

(ert-deftest perf2-dired-clean-directory-large-keep-and-zero ()
  "Verify `dired-clean-directory' with retention > 16 and retention = 0."
  (let ((dir (make-temp-file "perf2-clean-big-" t))
        buf)
    (unwind-protect
        (progn
          (perf2-test--touch dir "item")
          (dotimes (i 25)
            (perf2-test--touch dir (format "item.~%d~" (1+ i))))
          (setq buf (dired-noselect dir))
          (with-current-buffer buf
            (let ((dired-kept-versions 10)
                  (kept-old-versions 10))
              (dired-clean-directory nil))
            (should (equal (perf2-test--marked-names buf)
                           '("item.~11~" "item.~12~" "item.~13~"
                             "item.~14~" "item.~15~")))
            (dired-unmark-all-marks)
            (let ((dired-kept-versions 0)
                  (kept-old-versions 0))
              (dired-clean-directory 0))
            (should (= (length (perf2-test--marked-names buf)) 25))))
      (when (buffer-live-p buf) (kill-buffer buf))
      (delete-directory dir t))))

(ert-deftest perf2-dired-compare-and-set-difference ()
  "Verify `dired-file-set-difference' and `dired-compare-directories'."
  (let ((d1 (make-temp-file "perf2-cmp1-" t))
        (d2 (make-temp-file "perf2-cmp2-" t))
        b1 b2)
    (unwind-protect
        (progn
          (perf2-test--touch d1 "same" "abc")
          (perf2-test--touch d2 "same" "abc")
          (perf2-test--touch d1 "diffsize" "12345")
          (perf2-test--touch d2 "diffsize" "1")
          (perf2-test--touch d1 "only1" "x")
          (perf2-test--touch d2 "only2" "y")
          (setq b1 (dired-noselect d1)
                b2 (dired-noselect d2))
          (with-current-buffer b1
            (dired-compare-directories d2 nil))
          (should (equal (perf2-test--marked-names b1 ?*) '("only1")))
          (should (equal (perf2-test--marked-names b2 ?*) '("only2")))
          (with-current-buffer b1 (dired-unmark-all-marks))
          (with-current-buffer b2 (dired-unmark-all-marks))
          (with-current-buffer b1
            (dired-compare-directories d2 '(not (= size1 size2))))
          (should (equal (perf2-test--marked-names b1 ?*) '("diffsize" "only1")))
          (should (equal (perf2-test--marked-names b2 ?*) '("diffsize" "only2"))))
      (when (buffer-live-p b1) (kill-buffer b1))
      (when (buffer-live-p b2) (kill-buffer b2))
      (delete-directory d1 t)
      (delete-directory d2 t))))

(ert-deftest perf2-dired-file-set-difference-duplicates ()
  "Verify `dired-file-set-difference' with duplicate names in LIST2."
  (let* ((fa-s1 (list nil 1 0 0 '(0 0) '(0 0) '(0 0) 10 "-rw-r--r--" nil 1 1))
         (fa-s2 (list nil 1 0 0 '(0 0) '(0 0) '(0 0) 20 "-rw-r--r--" nil 2 1))
         (l1 (list (list "a" "/a" fa-s1) (list "b" "/b" fa-s1)))
         (l2 (list (list "a" "/a" fa-s2) (list "a" "/a" fa-s1))))
    (should (equal (mapcar #'car (dired-file-set-difference l1 l2 nil)) '("b")))
    (should (equal (mapcar #'car (dired-file-set-difference
                                  l1 l2 '(not (= size1 size2))))
                   '("b")))
    (should (equal (mapcar #'car (dired-file-set-difference
                                  l1 l2 '(= size1 size2)))
                   '("b")))))

(ert-deftest perf2-dired-mark-remembered-parity ()
  "Verify `dired-mark-remembered' for small and large alists and edge cases."
  (let ((dir (make-temp-file "perf2-rem-" t))
        buf files)
    (unwind-protect
        (progn
          (dotimes (i 20)
            (push (perf2-test--touch dir (format "f%02d.txt" i)) files))
          (setq files (nreverse files)
                buf (dired-noselect dir))
          (with-current-buffer buf
            (let ((inhibit-read-only t)
                  (alist (list (cons (nth 0 files) ?*)
                               (cons (nth 1 files) ?D)
                               (cons (nth 0 files) ?A))))
              (dired-mark-remembered alist))
            (should (equal (perf2-test--marked-names buf ?A) '("f00.txt")))
            (should (equal (perf2-test--marked-names buf ?D) '("f01.txt")))
            (dired-unmark-all-marks)
            (let ((inhibit-read-only t)
                  (alist (append
                          (mapcar (lambda (f) (cons f ?*)) (cl-subseq files 0 15))
                          (list (cons (concat (nth 2 files) "/") ?D)
                                (cons (expand-file-name "missing" dir) ?*)))))
              (dired-mark-remembered alist))
            (should (= (length (perf2-test--marked-names buf ?*)) 14))
            (should (equal (perf2-test--marked-names buf ?D) '("f02.txt")))
            (should-error (dired-mark-remembered '(("relative.txt" . ?*))))))
      (when (buffer-live-p buf) (kill-buffer buf))
      (delete-directory dir t))))

(ert-deftest perf2-dired-bulk-deletions-two-buffers ()
  "Verify `dired-internal-do-deletions' updates current and secondary buffers."
  (let ((dir (make-temp-file "perf2-del-" t))
        b1 b2)
    (unwind-protect
        (progn
          (dotimes (i 16)
            (perf2-test--touch dir (format "d%02d.txt" i)))
          (setq b1 (dired-noselect dir))
          (setq b2 (let ((dired-buffers nil))
                     (dired-noselect dir)))
          (push (cons (with-current-buffer b2 (expand-file-name default-directory)) b2)
                dired-buffers)
          (with-current-buffer b1
            (dotimes (i 12)
              (dired-goto-file (expand-file-name (format "d%02d.txt" i) dir))
              (dired-flag-file-deletion 1))
            (cl-letf (((symbol-function 'yes-or-no-p) (lambda (&rest _) t)))
              (dired-do-flagged-delete)))
          (dotimes (i 12)
            (should-not (file-exists-p
                         (expand-file-name (format "d%02d.txt" i) dir))))
          (dolist (buf (list b1 b2))
            (with-current-buffer buf
              (should-not (dired-goto-file (expand-file-name "d00.txt" dir)))
              (should-not (dired-goto-file (expand-file-name "d11.txt" dir)))
              (should (dired-goto-file (expand-file-name "d12.txt" dir)))
              (should (dired-goto-file (expand-file-name "d15.txt" dir))))))
      (when (buffer-live-p b1) (kill-buffer b1))
      (when (buffer-live-p b2) (kill-buffer b2))
      (delete-directory dir t))))

(ert-deftest perf2-dired-create-files-bulk ()
  "Verify `dired-create-files' bulk copy and rename with marks preserved."
  (let ((src (make-temp-file "perf2-src-" t))
        (dst (make-temp-file "perf2-dst-" t))
        buf files)
    (unwind-protect
        (progn
          (dotimes (i 15)
            (push (perf2-test--touch src (format "c%02d.txt" i) "hi") files))
          (setq files (nreverse files)
                buf (dired-noselect src))
          (with-current-buffer buf
            (dolist (f files)
              (dired-goto-file f)
              (dired-mark 1))
            (dired-create-files
             #'dired-rename-file "Move" files
             (lambda (from)
               (expand-file-name (file-name-nondirectory from) dst))
             t)
            (dolist (f files)
              (should-not (file-exists-p f))
              (should (file-exists-p
                       (expand-file-name (file-name-nondirectory f) dst)))
              (should-not (dired-goto-file f)))))
      (when (buffer-live-p buf) (kill-buffer buf))
      (delete-directory src t)
      (delete-directory dst t))))

(ert-deftest perf2-xml-substitution-parity ()
  "Verify XML entity and numeric substitution edge cases."
  (should (equal (xml-substitute-special "&lt;&gt;&amp;&apos;&quot;")
                 "<>&'\""))
  (should (equal (xml-substitute-special "&amp;lt;") "&lt;"))
  (should (equal (xml-substitute-special "a&#65;b&#x42;c") "aAbBc"))
  (should (equal (xml-substitute-special "no-entities") "no-entities"))
  (should (equal (xml-substitute-special "&unknown;") "?"))
  (let ((xml-validating-parser t))
    (should-error (xml-substitute-special "&unknown;")))
  (let ((xml-entity-alist (cons '("d" . "x&") xml-entity-alist)))
    (should (equal (xml-substitute-special "&d;lt;") "x<"))
    (should (equal (xml-substitute-special "&d; ;a;b;c;") "x& ;a;b;c;"))
    (should (equal (xml-substitute-special "&d;foo&lt;") "x&foo<")))
  (let ((xml-entity-alist (cons '("loop" . "&loop;&loop;") xml-entity-alist))
        (xml-entity-expansion-limit 100))
    (should-error (xml-substitute-special "&loop;")))
  (let ((s (concat (string-to-multibyte "α") "&lt;")))
    (should (multibyte-string-p (xml-substitute-special s)))
    (should (equal (xml-substitute-special s) "α<")))
  (let ((xml-parameter-entity-alist '(("pe" . "VAL"))))
    (should (equal (xml--entity-replacement-text "a&#65;&#x42;%pe;z") "aABVALz"))
    (should (equal (xml--entity-replacement-text "%missing;") "?"))))

(ert-deftest perf2-xml-numeric-entities-parity ()
  "Verify `xml-substitute-numeric-entities' edge cases including backslash."
  (should (equal (xml-substitute-numeric-entities "&#42;") "*"))
  (should (equal (xml-substitute-numeric-entities "&#92;") "&#92;"))
  (should (equal (xml-substitute-numeric-entities "&#38;#65;") "&#65;"))
  (should (equal (xml-substitute-numeric-entities "&#99999999;") "&#99999999;"))
  (should (equal (xml-substitute-numeric-entities "a&#955;b") "aλb"))
  (should (null (xml-substitute-numeric-entities nil)))
  (should (null (xml-substitute-numeric-entities 123)))
  (let ((res (xml-substitute-numeric-entities
              (propertize "a&#42;b" 'face 'bold))))
    (should (equal res "a*b"))
    (should (eq (get-text-property 0 'face res) 'bold))
    (should (null (get-text-property 1 'face res)))
    (should (eq (get-text-property 2 'face res) 'bold))))

(ert-deftest perf2-tabulated-list-groups-categorize-parity ()
  "Verify `tabulated-list-groups-categorize' order, dedup, and nested tries."
  (let* ((entries (cl-loop for i below 20 collect (list i (vector (format "%d" i)))))
         (res (tabulated-list-groups-categorize
               entries
               (lambda (e)
                 (let ((n (car e)))
                   (list (list (format "G%d" (mod n 7))
                               (if (cl-evenp n) "even" "odd"))
                         (list "All")
                         (list "All")))))))
    (should (equal (mapcar #'car res)
                   '("G0" "All" "G1" "G2" "G3" "G4" "G5" "G6")))
    (should (= (length (cdr (assoc "All" res))) 20))
    (should (vectorp (cdr (assoc "All" res))))
    (should (equal (mapcar #'car (cdr (assoc "G0" res))) '("even" "odd")))
    (should (equal (mapcar #'car (append (cdr (assoc "even" (cdr (assoc "G0" res)))) nil))
                   '(0 14)))))

(ert-deftest perf2-tabulated-list-prefix-and-nil-path-parity ()
  "Verify `tabulated-list-groups-categorize' on strict prefixes and nil paths."
  (dolist (case
           '((((e1 ("A")) (e2 ("A" "B"))) . (("A" ("B" . [e2]))))
             (((e1 ("A" "B")) (e2 ("A"))) . (("A" . [e2])))
             (((e1 ("A" "B")) (e2 ("A")) (e3 ("A" "B"))) . (("A" . [e2])))
             (((e1 ("A")) (e2 nil) (e3 ("B"))) . (("B" . [e3])))
             (((e1 ("A")) (e2 nil)) . nil)
             (((e1 ("A")) (e2 nil) (e3 ("B")) (e4 nil)) . (("B" . [e3])))
             (((e1 ("A" "B")) (e2 nil) (e3 ("A" "C")) (e4 ("A" "B")))
              . (("A" ("C" . [e3]))))
             (((e1 ("A")) (e2 nil) (e3 ("A" "B")) (e4 ("A")))
              . (("A" ("B" . [e3]))))
             (((e1 ("A" "B" "C")) (e2 ("A" "B")) (e3 ("A"))
               (e4 ("A" "B" "D")) (e5 ("A" "B")))
              . (("A" ("B" ("D" . [e4])))))))
    (let ((pairs (car case)))
      (should (equal (tabulated-list-groups-categorize
                      (mapcar #'car pairs)
                      (lambda (e) (cdr (assq e pairs))))
                     (cdr case))))))

(ert-deftest perf2-dom-traversal-parity ()
  "Verify `dom-by-tag', `dom-search', `dom-strings', `dom-elements', `dom-texts'."
  (let ((tree '(div ((class . "root"))
                    "head"
                    (p ((class . "a") (id . "p1")) "one" (span nil "two"))
                    (script nil "ignored")
                    (p ((class . "b")))
                    "tail")))
    (should (equal (mapcar #'dom-tag (dom-by-tag tree 'p)) '(p p)))
    (should (equal (dom-strings tree) '("head" "one" "two" "ignored" "tail")))
    (should (equal (mapcar #'dom-tag (dom-elements tree 'class "^[ab]$")) '(p p)))
    (should (equal (mapcar #'dom-tag
                           (dom-search tree (lambda (n) (dom-attr n 'id))))
                   '(p)))
    (with-suppressed-warnings ((obsolete dom-texts))
      (should (equal (dom-texts tree) "head one two   tail"))
      (should (equal (dom-texts tree "|") "head|one|two|||tail"))
      (should (equal (dom-texts '(script nil "x")) ""))))
  (let ((deep '(leaf ((class . "hit")) "bottom")))
    (dotimes (_ 400)
      (setq deep (list 'div nil deep)))
    (should (= (length (dom-by-tag deep 'div)) 400))
    (should (equal (dom-strings deep) '("bottom")))
    (should (= (length (dom-by-class deep "hit")) 1))
    (with-suppressed-warnings ((obsolete dom-texts))
      (should (equal (dom-texts deep) "bottom")))))

(ert-deftest perf2-dom-post-order-predicate-and-match-data ()
  "Verify `dom-search' and `dom-elements' evaluate predicates in post-order."
  (let* ((tree '(div ((class . "r0"))
                     (p ((class . "c1")) (span ((class . "c2")) "x"))
                     (p ((class . "c3")) "y")))
         (calls nil)
         (res (dom-search tree (lambda (n) (push (dom-tag n) calls) t))))
    (should (equal (nreverse calls) '(span p p div)))
    (should (equal (mapcar #'dom-tag res) '(div p span p)))
    (let ((eres (dom-elements tree 'class "\\([rc][0-9]\\)")))
      (should (equal (mapcar #'dom-tag eres) '(div p span p)))
      (should (equal (match-string 1 (dom-attr (car eres) 'class)) "r0")))))

(ert-deftest perf2-dired-hidden-subdir-clean-parity ()
  "Verify `dired-clean-directory' with hidden-middle and hidden-last subdirs."
  (let* ((dir (make-temp-file "perf2-hclean-" t))
         (s1 (expand-file-name "s1" dir))
         (s2 (expand-file-name "s2" dir))
         buf)
    (unwind-protect
        (progn
          (make-directory s1)
          (make-directory s2)
          (dotimes (i 5)
            (perf2-test--touch s1 (format "a.~%d~" (1+ i)))
            (perf2-test--touch s2 (format "b.~%d~" (1+ i))))
          (setq buf (dired-noselect dir))
          (with-current-buffer buf
            (dired-insert-subdir s1)
            (dired-insert-subdir s2)
            (dired-goto-subdir s1)
            (dired-hide-subdir 1)
            (let ((dired-kept-versions 1) (kept-old-versions 1))
              (dired-clean-directory nil))
            (should-not (string-match-p "^D .*s2:" (buffer-string)))
            (should (equal (perf2-test--marked-names buf)
                           '("b.~2~" "b.~3~" "b.~4~")))
            (dired-goto-subdir s1)
            (dired-hide-subdir 1)
            (dired-unmark-all-marks)
            (dired-goto-subdir s2)
            (dired-hide-subdir 1)
            (let ((dired-kept-versions 1) (kept-old-versions 1))
              (dired-clean-directory nil))
            (should (equal (perf2-test--marked-names buf)
                           '("a.~2~" "a.~3~" "a.~4~")))))
      (when (buffer-live-p buf) (kill-buffer buf))
      (delete-directory dir t))))

(defun perf2-test--setup-hidden-fixture ()
  "Create temp dir with 10 files and two subdirs s1, s2; return (DIR S1 S2 FILES)."
  (let* ((dir (make-temp-file "perf2-hbulk-" t))
         (s1 (expand-file-name "s1" dir))
         (s2 (expand-file-name "s2" dir))
         files)
    (make-directory s1)
    (make-directory s2)
    (dotimes (i 10)
      (push (perf2-test--touch dir (format "f%02d.txt" i) "x") files))
    (perf2-test--touch s1 "h1.txt" "x")
    (perf2-test--touch s2 "h2.txt" "x")
    (list dir s1 s2 (nreverse files))))

(ert-deftest perf2-dired-hidden-subdir-mark-and-copy ()
  "Verify bulk `dired-mark-remembered' and `dired-create-files' with hidden subdirs."
  (pcase-let* ((`(,dir ,s1 ,s2 ,files) (perf2-test--setup-hidden-fixture))
               (dst1 (make-temp-file "perf2-hdst1-" t))
               (dst2 (make-temp-file "perf2-hdst2-" t))
               (buf (dired-noselect dir)))
    (unwind-protect
        (with-current-buffer buf
          (dired-insert-subdir s1)
          (dired-insert-subdir s2)
          (dolist (pair (list (cons s2 dst1) (cons s1 dst2)))
            (dired-unmark-all-marks)
            (dired-goto-subdir (car pair))
            (dired-hide-subdir 1)
            (let ((inhibit-read-only t)
                  (alist (append (mapcar (lambda (f) (cons f ?*)) files)
                                 (list (cons (expand-file-name "missing" dir) ?*)))))
              (dired-mark-remembered alist))
            (should (= (length (perf2-test--marked-names buf ?*)) 10))
            (dired-create-files
             #'dired-copy-file "Copy" files
             (lambda (f) (expand-file-name (file-name-nondirectory f) (cdr pair)))
             t)
            (should (= (length (directory-files (cdr pair) nil "^f")) 10))
            (dired-goto-subdir (car pair))
            (dired-hide-subdir 1)))
      (when (buffer-live-p buf) (kill-buffer buf))
      (delete-directory dir t)
      (delete-directory dst1 t)
      (delete-directory dst2 t))))

(ert-deftest perf2-dired-hidden-subdir-two-buffer-delete ()
  "Verify multi-buffer bulk delete flush with hidden-last and hidden-middle subdirs."
  (dolist (which '(last middle))
    (pcase-let* ((`(,dir ,s1 ,s2 ,files) (perf2-test--setup-hidden-fixture))
                 (b1 (dired-noselect dir))
                 (b2 (let ((dired-buffers nil)) (dired-noselect dir))))
      (unwind-protect
          (progn
            (push (cons (with-current-buffer b2 (expand-file-name default-directory)) b2)
                  dired-buffers)
            (with-current-buffer b2
              (dired-insert-subdir s1)
              (dired-insert-subdir s2)
              (dired-goto-subdir (if (eq which 'last) s2 s1))
              (dired-hide-subdir 1))
            (with-current-buffer b1
              (let ((inhibit-read-only t))
                (dired-mark-remembered (mapcar (lambda (f) (cons f ?*)) files)))
              (cl-letf (((symbol-function 'yes-or-no-p) (lambda (&rest _) t)))
                (dired-do-delete 'marked)))
            (with-current-buffer b2
              (should-not (dired-goto-file (nth 0 files)))
              (should-not (dired-goto-file (nth 9 files)))
              (should (dired-goto-file
                       (expand-file-name (if (eq which 'last) "h1.txt" "h2.txt")
                                         (if (eq which 'last) s1 s2))))))
        (when (buffer-live-p b1) (kill-buffer b1))
        (when (buffer-live-p b2) (kill-buffer b2))
        (delete-directory dir t)))))

(ert-deftest perf2-dired-deferred-flush-hidden-subdir-no-escape ()
  "Verify deleting 10 files from s1 while parent buffer hides s1 does not error."
  (let* ((dir (make-temp-file "perf2-hdefer-" t))
         (s1 (expand-file-name "s1" dir))
         (s2 (expand-file-name "s2" dir))
         parent sub files)
    (unwind-protect
        (progn
          (make-directory s1)
          (make-directory s2)
          (dotimes (i 10)
            (push (perf2-test--touch s1 (format "k%02d.txt" i) "x") files))
          (perf2-test--touch s2 "keep.txt" "x")
          (setq files (nreverse files)
                parent (dired-noselect dir))
          (with-current-buffer parent
            (dired-insert-subdir s1)
            (dired-insert-subdir s2)
            (dired-goto-subdir s1)
            (dired-hide-subdir 1))
          (setq sub (dired-noselect s1))
          (with-current-buffer sub
            (let ((inhibit-read-only t))
              (dired-mark-remembered (mapcar (lambda (f) (cons f ?*)) files)))
            (cl-letf (((symbol-function 'yes-or-no-p) (lambda (&rest _) t)))
              (dired-do-delete 'marked)))
          (dolist (f files)
            (should-not (file-exists-p f)))
          (with-current-buffer parent
            (should (dired-goto-file (expand-file-name "keep.txt" s2)))))
      (when (buffer-live-p sub) (kill-buffer sub))
      (when (buffer-live-p parent) (kill-buffer parent))
      (delete-directory dir t))))

(ert-deftest perf2-minibuffer-group-by-parity ()
  "Verify `minibuffer--group-by' on small, large, nil-key, and propertized inputs."
  (let* ((small '("b1" "a1" "nil1" "b2" "a2"))
         (gfun (lambda (s _t)
                 (cond ((string-prefix-p "nil" s) nil)
                       (t (substring s 0 1)))))
         (large (cl-loop for i below 60
                         collect (format "g%02d-item%02d" (mod i 12) i))))
    (should (equal (minibuffer--group-by gfun #'identity small)
                   '("b1" "b2" "a1" "a2" "nil1")))
    (should (equal (minibuffer--group-by
                    (lambda (s _t) (if (string-prefix-p "g00" s) nil (substring s 0 3)))
                    #'identity large)
                   (cl-loop for g below 12
                            nconc (cl-loop for i below 60
                                           when (= (mod i 12) g)
                                           collect (format "g%02d-item%02d" g i)))))
    (should (null (minibuffer--group-by gfun #'identity nil)))))

(ert-deftest perf2-ibuffer-marks-and-filter-groups-parity ()
  "Verify `ibuffer-current-buffers-with-marks' and `ibuffer-generate-filter-groups'."
  (let (bufs)
    (unwind-protect
        (progn
          (dotimes (i 15)
            (let ((b (generate-new-buffer (format " *perf2-ibuf-%02d*" i))))
              (with-current-buffer b
                (setq major-mode (intern (format "perf2-mode-%d" (mod i 5)))))
              (push b bufs)))
          (setq bufs (nreverse bufs))
          (let ((bmarks (mapcar (lambda (b) (cons b ?\s)) bufs))
                (ibuffer-filter-groups
                 '(("M0" (mode . perf2-mode-0))
                   ("M0-dup" (mode . perf2-mode-0))
                   ("M1-2" (or (mode . perf2-mode-1) (mode . perf2-mode-2)))
                   ("M3" (mode . perf2-mode-3))
                   ("Named-14" (name . "perf2-ibuf-14")))))
            (let ((res (ibuffer-generate-filter-groups bmarks)))
              (should (equal (mapcar #'car res)
                             '("Default" "Named-14" "M3" "M1-2" "M0-dup" "M0")))
              (should (= (length (cdr (assoc "M0" res))) 3))
              (should (= (length (cdr (assoc "M0-dup" res))) 0))
              (should (= (length (cdr (assoc "M1-2" res))) 6))
              (should (= (length (cdr (assoc "M3" res))) 3))
              (should (= (length (cdr (assoc "Named-14" res))) 1))
              (should (= (length (cdr (assoc "Default" res))) 2)))
            (let ((res-ne (ibuffer-generate-filter-groups bmarks t t)))
              (should (equal (mapcar #'car res-ne)
                             '("Named-14" "M3" "M1-2" "M0")))))
          (let ((state (list (cons (nth 0 bufs) ?*)
                             (cons (nth 0 bufs) ?D)
                             (cons (nth 1 bufs) ?D)
                             (cons (nth 2 bufs) ?*)
                             (cons (nth 3 bufs) ?*)
                             (cons (nth 4 bufs) ?*)
                             (cons (nth 5 bufs) ?*)
                             (cons (nth 6 bufs) ?*)
                             (cons (nth 7 bufs) ?*)
                             (cons (nth 8 bufs) ?*))))
            (cl-letf (((symbol-function 'ibuffer-current-state-list)
                       (lambda (&optional _pos) state)))
              (let ((merged (ibuffer-current-buffers-with-marks bufs)))
                (should (eq (car merged) (car state)))
                (should (eq (cdr (nth 0 merged)) ?*))
                (should (eq (cdr (nth 1 merged)) ?D))
                (should (eq (cdr (nth 9 merged)) ?\s))))))
      (dolist (b bufs)
        (when (buffer-live-p b) (kill-buffer b))))))

(provide 'perf2-elisp-core-tests)
;;; perf2-elisp-core-tests.el ends here
