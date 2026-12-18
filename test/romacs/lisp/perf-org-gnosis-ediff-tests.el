;;; perf-org-gnosis-ediff-tests.el --- Parity tests for Org, Gnosis, Ediff & Eshell perf overhauls -*- lexical-binding: t; -*-

;;; Commentary:
;; Unit and parity tests covering algorithmic optimizations in:
;; - lisp/org/org-list.el, org-table.el, org-agenda.el
;; - lisp/packages/gnosis/gnosis-dashboard-{table,core,themata}.el,
;;   gnosis-export-import.el, gnosis-agent.el
;; - lisp/vc/ediff/ediff-diff.el
;; - lisp/terminal/eshell/em-cmpl.el, em-ls.el

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'org)
(require 'org-list)
(require 'org-table)
(require 'org-agenda)
(require 'ediff-diff)
(require 'em-cmpl)
(require 'em-ls)
(require 'gnosis-dashboard-table)
(require 'gnosis-dashboard-core)
(require 'gnosis-dashboard-themata)
(require 'gnosis-export-import)
(require 'gnosis-agent)

;;; Org Lists

(ert-deftest perf-org-list-prevs-and-bottom-point ()
  "Test `org-list-prevs-alist' and `org-list-get-bottom-point' on nested structs."
  (let ((struct '((1 0 "1. " nil nil nil 30)
                  (10 3 "- " nil nil nil 20)
                  (20 3 "- " nil nil nil 30)
                  (30 0 "2. " nil nil nil 55)
                  (40 3 "- " nil nil nil 55))))
    (should (equal (org-list-prevs-alist struct)
                   '((1 . nil) (10 . nil) (20 . 10) (30 . 1) (40 . nil))))
    (should (= (org-list-get-bottom-point struct) 55)))
  ;; Duplicate end preserves first-match rassq semantics.
  (let ((dup '((1 0 "- " nil nil nil 20)
               (10 2 "- " nil nil nil 20)
               (20 0 "- " nil nil nil 30))))
    (should (equal (org-list-prevs-alist dup)
                   '((1 . nil) (10 . nil) (20 . 1))))))

(ert-deftest perf-org-list-fix-bul-numeric-and-alpha ()
  "Test `org-list-struct-fix-bul' with numeric, alpha, counters, and overflow."
  (let ((org-list-allow-alphabetical t)
        (struct (copy-tree '((1 0 "9. " nil nil nil 10)
                             (10 0 "9. " "5" nil nil 20)
                             (20 0 "9. " nil nil nil 30)))))
    (org-list-struct-fix-bul struct (org-list-prevs-alist struct))
    (should (equal (mapcar (lambda (e) (nth 2 e)) struct)
                   '("1. " "5. " "6. "))))
  ;; Alphabetical list with counter.
  (let ((org-list-allow-alphabetical t)
        (struct (copy-tree '((1 0 "z) " "b" nil nil 10)
                             (10 0 "a) " nil nil nil 20)
                             (20 0 "a) " "f" nil nil 30)))))
    (org-list-struct-fix-bul struct (org-list-prevs-alist struct))
    (should (equal (mapcar (lambda (e) (nth 2 e)) struct)
                   '("b) " "c) " "f) "))))
  ;; Over 26 items falls back to numeric even when org-list-allow-alphabetical is t.
  (let* ((org-list-allow-alphabetical t)
         (struct (cl-loop for i from 0 below 27
                          collect (list (1+ (* i 10)) 0 "a. " nil nil nil (+ 11 (* i 10))))))
    (org-list-struct-fix-bul struct (org-list-prevs-alist struct))
    (should (equal (nth 2 (car struct)) "1. "))
    (should (equal (nth 2 (nth 26 struct)) "27. "))))

(ert-deftest perf-org-list-fix-ind-nested-and-nil-parents ()
  "Test `org-list-struct-fix-ind' with nil parents fallback and custom bullet-size."
  (let ((org-list-indent-offset 0)
        (struct (copy-tree '((1 2 "1. " nil nil nil 40)
                             (10 8 "- " nil nil nil 30)
                             (20 12 "+ " nil nil nil 30)
                             (30 4 "2. " nil nil nil 40)))))
    (org-list-struct-fix-ind struct nil)
    (should (equal (mapcar (lambda (e) (nth 1 e)) struct) '(2 5 7 2))))
  (let ((org-list-indent-offset 1)
        (struct (copy-tree '((1 0 "10. " nil nil nil 20)
                             (10 4 "- " nil nil nil 20)))))
    (org-list-struct-fix-ind struct (org-list-parents-alist struct) 2)
    (should (equal (mapcar (lambda (e) (nth 1 e)) struct) '(0 3)))))

(ert-deftest perf-org-list-fix-box-nested-and-ordered ()
  "Test `org-list-struct-fix-box' bottom-up aggregation and ordered blocking."
  (let* ((struct (copy-tree '((1 0 "- " nil "[ ]" nil 60)
                              (10 2 "- " nil "[ ]" nil 40)
                              (20 4 "- " nil "[X]" nil 30)
                              (30 4 "- " nil "[X]" nil 40)
                              (40 2 "- " nil "[ ]" nil 60)
                              (50 4 "- " nil "[ ]" nil 60))))
         (parents (org-list-parents-alist struct))
         (prevs (org-list-prevs-alist struct)))
    (should-not (org-list-struct-fix-box struct parents prevs nil))
    (should (equal (mapcar (lambda (e) (nth 4 e)) struct)
                   '("[-]" "[X]" "[X]" "[X]" "[ ]" "[ ]"))))
  ;; Ordered mode blocks and unchecks items after first unchecked box.
  (let* ((struct (copy-tree '((1 0 "- " nil "[X]" nil 10)
                              (10 0 "- " nil "[ ]" nil 20)
                              (20 0 "- " nil "[X]" nil 30))))
         (parents (org-list-parents-alist struct))
         (prevs (org-list-prevs-alist struct)))
    (should (eql (org-list-struct-fix-box struct parents prevs t) 10))
    (should (equal (mapcar (lambda (e) (nth 4 e)) struct)
                   '("[X]" "[ ]" "[ ]")))))

(ert-deftest perf-org-list-write-struct-buffer-parity ()
  "Test full `org-list-write-struct' pipeline on a nested buffer list."
  (with-temp-buffer
    (org-mode)
    (insert "10. [ ] top one\n"
            "     continuation\n"
            "     - [X] child a\n"
            "     - [ ] child b\n"
            "10. [X] top two\n")
    (goto-char (point-min))
    (let* ((struct (org-list-struct))
           (parents (org-list-parents-alist struct)))
      (org-list-write-struct struct parents)
      (should (equal (buffer-string)
                     (concat "1. [-] top one\n"
                             "    continuation\n"
                             "   - [X] child a\n"
                             "   - [ ] child b\n"
                             "2. [X] top two\n")))
      (should (looking-at-p "\\[-\\]")))))

(ert-deftest perf-org-list-assoc-end-nested ()
  "Test `org-list-struct-assoc-end' with nested indents and duplicate positions."
  (let ((struct (copy-tree '((1 0 "- " nil nil nil)
                             (10 2 "- " nil nil nil)
                             (20 4 "- " nil nil nil)
                             (30 0 "- " nil nil nil))))
        (end-list '((0 . 1) (2 . 10) (4 . 20) (2 . 30) (0 . 30) (0 . 50))))
    (org-list-struct-assoc-end struct end-list)
    (should (equal (mapcar (lambda (e) (nth 6 e)) struct)
                   '(30 30 30 50)))))

;;; Org Table

(ert-deftest perf-org-table-align-wide-and-ragged ()
  "Test `org-table-align' with ragged rows, alignment cookies, numbers, and hlines."
  (with-temp-buffer
    (org-mode)
    (insert "| <l> | <c> | num | wide |\n"
            "|-----+-----+-----+------|\n"
            "| 10 | a | 123 |\n"
            "| 20 | longer | 4.5 | hello |\n"
            "| 30 | b | 67 | world |\n")
    (goto-char (point-min))
    (org-table-align)
    (should (equal org-table-last-alignment '("l" "c" "r" "l")))
    (should (equal org-table-last-column-widths '(3 6 3 5)))
    (should (equal (buffer-string)
                   (concat "| <l> |  <c>   | num | wide  |\n"
                           "|-----+--------+-----+-------|\n"
                           "| 10  |   a    | 123 |       |\n"
                           "| 20  | longer | 4.5 | hello |\n"
                           "| 30  |   b    |  67 | world |\n")))))

;;; Org Agenda

(ert-deftest perf-org-agenda-concat-chunks-nondestructive ()
  "Test `org-agenda--concat-chunks' order and non-mutation of input chunks."
  (let* ((c1 (list 'a 'b))
         (c2 (list 'c))
         (c3 (list 'd 'e 'f))
         (c1-copy (copy-sequence c1))
         (c2-copy (copy-sequence c2))
         (c3-copy (copy-sequence c3))
         (chunks nil))
    (push c1 chunks)
    (push nil chunks)
    (push c2 chunks)
    (push c3 chunks)
    (should (equal (org-agenda--concat-chunks chunks) '(a b c d e f)))
    (should (equal c1 c1-copy))
    (should (equal c2 c2-copy))
    (should (equal c3 c3-copy))
    (should-not (org-agenda--concat-chunks nil))))

(ert-deftest perf-org-agenda-multi-file-views ()
  "Test `org-todo-list', `org-tags-view', and `org-search-view' across files."
  (let* ((dir (make-temp-file "perf-agenda-" t))
         (f1 (expand-file-name "a.org" dir))
         (f2 (expand-file-name "b.org" dir))
         (org-agenda-files (list f1 f2))
         (org-agenda-window-setup 'current-window))
    (unwind-protect
        (progn
          (with-temp-file f1 (insert "* TODO First alpha :work:\n"))
          (with-temp-file f2 (insert "* TODO Second alpha :work:\n"))
          (save-window-excursion
            (org-todo-list)
            (let ((text (buffer-string)))
              (should (string-search "First alpha" text))
              (should (string-search "Second alpha" text)))
            (org-tags-view nil "work")
            (let ((text (buffer-string)))
              (should (string-search "First alpha" text))
              (should (string-search "Second alpha" text)))
            (org-search-view nil "alpha")
            (let ((text (buffer-string)))
              (should (string-search "First alpha" text))
              (should (string-search "Second alpha" text)))))
      (dolist (f (list f1 f2))
        (when-let* ((buf (find-buffer-visiting f)))
          (kill-buffer buf)))
      (when-let* ((buf (get-buffer "*Org Agenda*")))
        (kill-buffer buf))
      (delete-directory dir t))))

;;; Gnosis Dashboard Table & Core

(ert-deftest perf-gnosis-dashboard-replace-and-delete-many ()
  "Test batch `gnosis-dashboard-table-replace-many' and `-delete-many'."
  (with-temp-buffer
    (gnosis-dashboard-themata-mode)
    (setq tabulated-list-format [("Name" 16 t) ("Val" 8 t)]
          tabulated-list-entries
          (cl-loop for i from 1 to 10
                   collect (list i (vector (format "Row %d" i) (number-to-string i)))))
    (gnosis-dashboard-table-print)
    (setq gnosis-dashboard--selected-ids '(2 5 8))
    (gnosis-dashboard--project-marks (point-min) (point-max))
    ;; Move cursor onto row 5 (middle of a replaced run) to verify cursor preservation.
    (gnosis-dashboard-table-goto 5)
    (let ((hook-calls 0)
          (repl (make-hash-table :test 'equal)))
      (add-hook 'gnosis-dashboard-table-after-insert-functions
                (lambda (_b _e) (cl-incf hook-calls)) nil t)
      (dolist (id '(4 5 6 8 999))
        (puthash id (vector (format "Updated %d" id) "OK") repl))
      (gnosis-dashboard-table-replace-many repl)
      (should (= hook-calls 1))
      (should (= 5 (tabulated-list-get-id)))
      (should (equal "Updated 5" (aref (tabulated-list-get-entry) 0)))
      ;; Marks on rows 2, 5, 8 remain intact.
      (let (marked)
        (save-excursion
          (goto-char (point-min))
          (while (not (eobp))
            (when (seq-some (lambda (ov) (overlay-get ov 'gnosis-mark))
                            (overlays-at (point)))
              (push (tabulated-list-get-id) marked))
            (forward-line 1)))
        (should (equal (nreverse marked) '(2 5 8))))
      ;; External setq invalidates cached selected hash table.
      (setq gnosis-dashboard--selected-ids '(1 9))
      (should (gethash 1 (gnosis-dashboard--selected-table)))
      (should-not (gethash 5 (gnosis-dashboard--selected-table)))
      ;; Delete contiguous + scattered + missing IDs.
      (let ((del (make-hash-table :test 'equal)))
        (dolist (id '(1 2 5 9 10 999)) (puthash id t del))
        (gnosis-dashboard-table-delete-many del))
      (should (equal '(3 4 6 7 8)
                     (mapcar (lambda (row) (plist-get row :id))
                             (romacs-list-shown-rows)))))))

;;; Gnosis Export/Import & Agent

(ert-deftest perf-gnosis-import-change-plan-parity ()
  "Test `gnosis-import--change-plan' with new, unchanged, and changed rows."
  (let* ((current '((1 "basic" "Q1" ("H1") ("A1") "P1" nil ("t1") nil nil)
                    (2 "basic" "Q2" ("H2") ("A2") "P2" nil ("t2") nil nil)))
         (incoming '((1 "basic" "Q1" ("H1") ("A1") "P1" nil ("t1") nil nil)
                     (2 "basic" "Q2-edit" ("H2") ("A2") "P2" nil ("t2" "t3") nil nil)
                     (3 "basic" "Q3" ("H3") ("A3") "" nil nil nil nil)))
         (plan (gnosis-import--change-plan incoming current)))
    (should (equal (car plan) '((3 "basic" "Q3"))))
    (should (equal (cadr plan)
                   '((2 "basic" "Q2-edit"
                        (("keimenon" "Q2" "Q2-edit")
                         ("tags" ("t2") ("t2" "t3")))))))))

(ert-deftest perf-gnosis-export-insert-and-agent-groups ()
  "Test batched `gnosis-export--insert-themata' and `gnosis-agent--group-selection'."
  (let* ((dir (make-temp-file "perf-gnosis-db-" t))
         (gnosis-dir dir)
         (gnosis-db nil))
    (unwind-protect
        (progn
          (gnosis--ensure-db)
          (gnosis-add-thema-fields "basic" "Q one" '("H1") '("A1") "P1" '("alpha" "beta") 0 nil nil 101)
          (gnosis-add-thema-fields "basic" "Q two" '("H2") '("A2") "" '("beta") 1 nil nil 102)
          (gnosis-add-thema-fields "basic" "Q three" '("H3") '("A3") "P3" '("gamma") 0 nil nil 103)
          ;; Batched insert handles duplicates and preserves order & tags.
          (with-temp-buffer
            (gnosis-export--insert-themata '(101 103 101))
            (let ((text (buffer-string)))
              (should (string-search ":GNOSIS_ID: 101" text))
              (should (string-search ":GNOSIS_ID: 103" text))
              (should (string-search ":alpha:beta:" text))
              (should (string-search ":gamma:" text))))
          ;; Group selection with overlaps, duplicates, suspended, missing, and limit.
          (let* ((sel (gnosis-agent--group-selection
                       nil '((101 101 102) (102 103 999) ()) 1 nil))
                 (groups (plist-get sel :groups)))
            (should (= (plist-get sel :candidates) 4))
            (should (= (plist-get sel :eligible) 2))
            (should (= (plist-get sel :selected) 1))
            (should (equal (plist-get sel :excluded-ids) [102 999]))
            (should (equal (plist-get (aref groups 0) :selected-ids) [101]))
            (should (equal (plist-get (aref groups 0) :excluded-ids) [102]))
            (should (equal (plist-get (aref groups 1) :overlap-ids) [102]))
            (should (equal (plist-get (aref groups 1) :omitted-ids) [103]))
            (should (equal (plist-get (aref groups 1) :excluded-ids) [999]))
            (should (equal (plist-get (aref groups 2) :requested-ids) []))))
      (when (and gnosis-db (gnosis-sqlite-live-p gnosis-db))
        (sqlite-close gnosis-db))
      (delete-directory dir t))))

;;; Ediff

(ert-deftest perf-ediff-extract-diffs-and-overlays-parity ()
  "Test `ediff-extract-diffs' and `ediff-set-diff-overlays-in-one-buffer'."
  (let ((buf-a (generate-new-buffer " *ediff-a*"))
        (buf-b (generate-new-buffer " *ediff-b*"))
        (buf-d (generate-new-buffer " *ediff-d*"))
        (ctl (generate-new-buffer " *ediff-ctl*")))
    (unwind-protect
        (progn
          (with-current-buffer buf-a (insert "a1\na2\na3\na4\n"))
          (with-current-buffer buf-b (insert "a1\nb2\na3\nb4\nb5\n"))
          (with-current-buffer buf-d (insert "2c2\n< a2\n---\n> b2\n4c4,5\n< a4\n---\n> b4\n> b5\n"))
          (with-current-buffer ctl
            (let* ((ediff-buffer-A buf-a)
                   (ediff-buffer-B buf-b)
                   (ediff-buffer-C nil)
                   (ediff-control-buffer ctl)
                   (ediff-default-variant 'default-A)
                   (ediff-use-faces nil)
                   (ediff-highlight-all-diffs nil)
                   (ediff-narrow-bounds
                    (list (with-current-buffer buf-a (make-overlay (point-min) (point-max)))
                          (with-current-buffer buf-b (make-overlay (point-min) (point-max)))
                          nil nil))
                   (ediff-difference-vector-A nil)
                   (ediff-difference-vector-B nil)
                   (diffs (ediff-extract-diffs buf-d nil)))
              (should (eq (car diffs) 'points))
              (should (= (length (cdr diffs)) 2))
              (should (= (aref (nth 1 diffs) 0) 4))
              (should (= (aref (nth 2 diffs) 0) 10))
              (ediff-set-diff-overlays-in-one-buffer 'A diffs)
              (ediff-set-diff-overlays-in-one-buffer 'B diffs)
              (should (= (length ediff-difference-vector-A) 2))
              (should (= (overlay-start (aref (aref ediff-difference-vector-A 0) 0)) 4))
              (should (= (overlay-start (aref (aref ediff-difference-vector-A 1) 0)) 10)))))
      (dolist (b (list buf-a buf-b buf-d ctl))
        (when (buffer-live-p b) (kill-buffer b))))))

(ert-deftest perf-ediff-extract-diffs3-parity ()
  "Test `ediff-extract-diffs3' preserves hunk order and vectors."
  (let ((buf-a (generate-new-buffer " *ediff3-a*"))
        (buf-b (generate-new-buffer " *ediff3-b*"))
        (buf-c (generate-new-buffer " *ediff3-c*"))
        (buf-d (generate-new-buffer " *ediff3-d*")))
    (unwind-protect
        (progn
          (with-current-buffer buf-a (insert "l1\na2\nl3\na4\n"))
          (with-current-buffer buf-b (insert "l1\nb2\nl3\nb4\n"))
          (with-current-buffer buf-c (insert "l1\nc2\nl3\nc4\n"))
          (with-current-buffer buf-d
            (insert "====\n1:2c\n  a2\n2:2c\n  b2\n3:2c\n  c2\n"
                    "====\n1:4c\n  a4\n2:4c\n  b4\n3:4c\n  c4\n"))
          (let* ((ediff-buffer-A buf-a)
                 (ediff-buffer-B buf-b)
                 (ediff-buffer-C buf-c)
                 (ediff-ancestor-buffer nil)
                 (ediff-default-variant 'default-A)
                 (diffs (ediff-extract-diffs3 buf-d nil t)))
            (should (eq (car diffs) 'points))
            (should (= (length (cdr diffs)) 2))
            (should (= (aref (nth 1 diffs) 0) 4))
            (should (= (aref (nth 2 diffs) 0) 10))))
      (dolist (b (list buf-a buf-b buf-c buf-d))
        (when (buffer-live-p b) (kill-buffer b))))))

;;; Eshell

(ert-deftest perf-eshell-complete-commands-dedup ()
  "Test `eshell--complete-commands-list' deduplicates across PATH dirs."
  (let* ((dir1 (make-temp-file "eshell-p1-" t))
         (dir2 (make-temp-file "eshell-p2-" t))
         (default-directory dir1))
    (unwind-protect
        (progn
          (dolist (pair (list (cons dir1 "cmd-dup")
                              (cons dir1 "cmd-one")
                              (cons dir2 "cmd-dup")
                              (cons dir2 "cmd-two")))
            (let ((f (expand-file-name (cdr pair) (car pair))))
              (with-temp-file f (insert "#!/bin/sh\n"))
              (set-file-modes f #o755)))
          (let ((noexec (expand-file-name "cmd-noexec" dir2)))
            (with-temp-file noexec (insert "plain\n"))
            (set-file-modes noexec #o644))
          (cl-letf (((symbol-function 'eshell-get-path) (lambda () (list dir1 dir2)))
                    ((symbol-function 'pcomplete-arg) (lambda (&optional _i _o) "cmd-")))
            (let* ((pcomplete-stub "cmd-")
                   (eshell-show-lisp-completions nil)
                   (eshell-show-lisp-alternatives nil)
                   (eshell-force-execution nil)
                   (table (eshell--complete-commands-list))
                   (res (sort (all-completions "cmd-" table) #'string<)))
              (should (equal res '("cmd-dup" "cmd-one" "cmd-two"))))))
      (delete-directory dir1 t)
      (delete-directory dir2 t))))

(ert-deftest perf-eshell-ls-dir-recursive-filter ()
  "Test `eshell-ls-dir' recursive listing skips `.' and `..' in order."
  (let* ((root (make-temp-file "eshell-ls-" t))
         (sub (expand-file-name "sub" root)))
    (unwind-protect
        (progn
          (make-directory sub)
          (with-temp-file (expand-file-name "alpha.txt" root) (insert "a"))
          (with-temp-file (expand-file-name ".hidden" root) (insert "h"))
          (with-temp-file (expand-file-name "beta.txt" sub) (insert "b"))
          (let* ((out (with-temp-buffer
                        (dlet ((eshell-ls-use-in-dired nil)
                               (eshell-ls-use-colors nil)
                               (eshell-ls-initial-args nil)
                               (insert-func (lambda (&rest args)
                                              (dolist (a args)
                                                (when a (insert a)))))
                               (error-func #'error)
                               (default-directory root))
                          (eshell-do-ls (list "-aR" root)))
                        (buffer-string))))
            (should (string-search "alpha.txt" out))
            (should (string-search ".hidden" out))
            (should (string-search "beta.txt" out))))
      (delete-directory root t))))

(ert-deftest perf-gnosis-dashboard-table-duplicate-ids-bulk-ops ()
  "Bulk delete and replace visit every displayed row even when IDs repeat."
  (require 'gnosis-dashboard-table)
  (with-temp-buffer
    (tabulated-list-mode)
    (setq tabulated-list-format [("Col" 10 nil)])
    (tabulated-list-init-header)
    (setq tabulated-list-entries
          '((101 ["a"]) (102 ["b"]) (101 ["a2"]) (103 ["c"])))
    (tabulated-list-print t)
    ;; Replace 101 and 103: both 101 rows AND 103 must be updated.
    (let ((reps (make-hash-table :test 'eql)))
      (puthash 101 ["A"] reps)
      (puthash 103 ["C"] reps)
      (gnosis-dashboard-table-replace-many reps))
    (let ((rows nil))
      (goto-char (point-min))
      (while (not (eobp))
        (push (cons (tabulated-list-get-id) (aref (tabulated-list-get-entry) 0)) rows)
        (forward-line 1))
      (should (equal (nreverse rows) '((101 . "A") (102 . "b") (101 . "A") (103 . "C")))))
    ;; Delete 101 and 103: both 101 rows AND 103 must be removed, leaving only 102.
    (let ((ids (make-hash-table :test 'eql)))
      (puthash 101 t ids)
      (puthash 103 t ids)
      (gnosis-dashboard-table-delete-many ids))
    (let ((remaining nil))
      (goto-char (point-min))
      (while (not (eobp))
        (push (tabulated-list-get-id) remaining)
        (forward-line 1))
      (should (equal (nreverse remaining) '(102))))))

(provide 'perf-org-gnosis-ediff-tests)
;;; perf-org-gnosis-ediff-tests.el ends here
