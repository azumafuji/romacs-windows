;;; compile-known-locs-tests.el --- Reparses reuse compilation locations -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;; During `compilation-parse-errors', `compilation-internal-error-properties'
;; reuses a location the tree already holds (`compilation--known-locs') and
;; leaves every other case to its full path.  The behavior tests hold the
;; answers to the full path's and pass on GNU too; the tests named
;; `...-reuses-...' also count the reused locations.

(require 'cl-lib)
(require 'ert)
(require 'compile)
(require 'grep)

(defconst compile-known-locs-tests--rules
  '(("^\\([^:\n]+\\):\\([0-9]+\\)\\.\\([0-9]+\\)-\\([0-9]+\\)\\.\\([0-9]+\\): " 1 (2 . 4) (3 . 5))
    ("^\\([^:\n]+\\):\\([0-9]+\\)-\\([0-9]+\\): " 1 (2 . 3))
    ("^\\([^:\n]+\\):\\([0-9]+\\):\\([0-9]+\\)-\\([0-9]+\\): " 1 2 (3 . 4))
    ("^\\([^:\n]+\\):\\([0-9]+\\):\\([0-9]+\\): " 1 2 3)
    ("^\\([^:\n]+\\):\\([0-9]+\\): " 1 2)
    ("^\\([^:\n]+\\): note: " 1))
  "Rules for a start and end line and column, end column only, end line
only, line and column, line only, and no line.")

(defmacro compile-known-locs-tests--in-dir (&rest body)
  "Run BODY in a fresh temporary `default-directory'; kill its file buffers."
  `(let ((default-directory (file-name-as-directory (make-temp-file "known-locs" t))))
     (unwind-protect (progn ,@body)
       (dolist (buf (buffer-list))
         (when (string-prefix-p default-directory (or (buffer-file-name buf) ""))
           (kill-buffer buf)))
       (delete-directory default-directory t))))

(defun compile-known-locs-tests--file (name lines)
  "Write NAME with LINES numbered lines, each indented by two spaces."
  (with-temp-file (expand-file-name name)
    (dotimes (i lines) (insert (format "  line %d of %s\n" (1+ i) name)))))

(defmacro compile-known-locs-tests--compilation (text &rest body)
  "Run BODY in a Compilation buffer holding TEXT, parsed with the test rules."
  (declare (indent 1))
  `(with-temp-buffer
     (compilation-mode)
     (setq-local compilation-error-regexp-alist compile-known-locs-tests--rules)
     (let ((inhibit-read-only t)) (insert ,text))
     (compilation--ensure-parse (point-max))
     ,@body))

(defun compile-known-locs-tests--insert (text &optional line)
  "Insert TEXT at the start of the buffer's LINE (default: the end)."
  (save-excursion
    (if line (progn (goto-char (point-min)) (forward-line (1- line)))
      (goto-char (point-max)))
    (let ((inhibit-read-only t)) (insert text))))

(defun compile-known-locs-tests--messages ()
  "Each message's (LOC END-LOC MARKER END-MARKER), in buffer order."
  (let ((pos (point-min)) rows)
    (while (setq pos (text-property-not-all pos (point-max) 'compilation-message nil))
      (let* ((msg (get-text-property pos 'compilation-message))
             (loc (compilation--message->loc msg))
             (end (compilation--message->end-loc msg)))
        (when loc
          (push (list loc end (compilation--loc->marker loc)
                      (and end (compilation--loc->marker end)))
                rows))
        (setq pos (next-single-property-change pos 'compilation-message nil (point-max)))))
    (nreverse rows)))

(defun compile-known-locs-tests--same-p (old new)
  "Whether NEW's locations and markers are OLD's, eq."
  (and (= (length old) (length new))
       (cl-every (lambda (a b) (cl-every #'eq a b)) old new)))

(defun compile-known-locs-tests--mark ()
  "Give the first message's file live markers, as visiting a message does."
  (compilation--update-markers (caar (compile-known-locs-tests--messages))
                               (make-marker) nil 1))

(defun compile-known-locs-tests--place (marker)
  "MARKER's (LINE . COLUMN) in its buffer, or nil without a buffer."
  (when (and (markerp marker) (marker-buffer marker))
    (with-current-buffer (marker-buffer marker)
      (save-excursion (goto-char marker) (cons (line-number-at-pos) (current-column))))))

(defun compile-known-locs-tests--places ()
  "Each message's start and end places, in buffer order."
  (mapcar (lambda (m) (list (compile-known-locs-tests--place (nth 2 m))
                            (compile-known-locs-tests--place (nth 3 m))))
          (compile-known-locs-tests--messages)))

(defun compile-known-locs-tests--reparse (&optional line)
  "Reparse from the buffer's LINE (default the first) to the end.
Return how many locations were reused, or nil where nothing counts them."
  (let ((from (save-excursion (goto-char (point-min)) (forward-line (1- (or line 1))) (point))))
    (if (not (fboundp 'compilation--known-locs))
        (progn (compilation--flush-parse from nil) (compilation--ensure-parse (point-max)) nil)
      (let* ((hits 0)
             (known (symbol-function 'compilation--known-locs))
             (counted (lambda (&rest args)
                        (let ((locs (apply known args))) (when locs (cl-incf hits)) locs))))
        (cl-letf (((symbol-function 'compilation--known-locs) counted))
          (compilation--flush-parse from nil)
          (compilation--ensure-parse (point-max)))
        hits))))

(defun compile-known-locs-tests--should-reuse (expected hits)
  "HITS reused locations are EXPECTED, where they are counted."
  (when hits (should (= expected hits))))

(defun compile-known-locs-tests--lines (name lines &optional fmt)
  "A message about file NAME for each of LINES, in FMT (default line only)."
  (mapconcat (lambda (l) (format (or fmt "%s:%d: warning: w\n") name l)) lines ""))

(ert-deftest compile-known-locs-reuses-locations-and-markers ()
  "A whole reparse, before and after markers, reuses every location."
  (compile-known-locs-tests--in-dir
   (compile-known-locs-tests--file "a.c" 30)
   (compile-known-locs-tests--compilation
       (compile-known-locs-tests--lines "a.c" (number-sequence 1 30 2) "%s:%d:3: warning: w\n")
     (let ((old (compile-known-locs-tests--messages)))
       (compile-known-locs-tests--should-reuse 15 (compile-known-locs-tests--reparse))
       (should (compile-known-locs-tests--same-p old (compile-known-locs-tests--messages))))
     (compile-known-locs-tests--mark)
     (let ((old (compile-known-locs-tests--messages)) (places (compile-known-locs-tests--places)))
       (should (equal (car places) '((1 . 2) nil)))
       (compile-known-locs-tests--should-reuse 15 (compile-known-locs-tests--reparse))
       (should (compile-known-locs-tests--same-p old (compile-known-locs-tests--messages)))
       (should (equal places (compile-known-locs-tests--places)))
       (should (equal (get-text-property (point-min) 'help-echo)
                      "mouse-2: visit this file, line and column"))))))

(ert-deftest compile-known-locs-reuses-range-ends ()
  "Ranges reuse both ends: end line and column, end column only, end of line."
  (compile-known-locs-tests--in-dir
   (compile-known-locs-tests--file "r.c" 12)
   (compile-known-locs-tests--compilation
       (concat "r.c:3.2-5.4: error: both\n" "r.c:4-6: error: lines\n"
               "r.c:7:3-9: error: columns\n" "r.c:3.2-5.4: error: again\n")
     (compile-known-locs-tests--mark)
     (let ((old (compile-known-locs-tests--messages)) (places (compile-known-locs-tests--places)))
       (should (equal places '(((3 . 1) (5 . 4)) ((4 . 2) (6 . 15))
                               ((7 . 2) (7 . 9)) ((3 . 1) (5 . 4)))))
       (should (eq (car (nth 0 old)) (car (nth 3 old))))
       (should (eq (nth 1 (nth 0 old)) (nth 1 (nth 3 old))))
       (compile-known-locs-tests--should-reuse 4 (compile-known-locs-tests--reparse))
       (should (compile-known-locs-tests--same-p old (compile-known-locs-tests--messages)))
       (should (equal places (compile-known-locs-tests--places)))))))

(ert-deftest compile-known-locs-nil-line ()
  "A message without a line keeps the full path's answer, markers or not."
  (compile-known-locs-tests--in-dir
   (compile-known-locs-tests--file "n.c" 10)
   (compile-known-locs-tests--compilation
       (concat (compile-known-locs-tests--lines "n.c" '(4 8)) "n.c: note: no line\n")
     (let ((note (lambda () (car (car (last (compile-known-locs-tests--messages))))))
           (echo (lambda () (save-excursion (goto-char (point-max)) (forward-line -1)
                                            (get-text-property (point) 'help-echo)))))
       (should (null (compilation--loc->line (funcall note))))
       (should (equal (funcall echo) "mouse-2: visit this file"))
       (compile-known-locs-tests--reparse)
       (should (null (compilation--loc->line (funcall note))))
       (compile-known-locs-tests--mark)
       (compile-known-locs-tests--reparse)
       (should (equal (compilation--loc->line (funcall note)) 1))
       (should (equal (funcall echo) "mouse-2: visit this file and line"))
       (should (equal (compile-known-locs-tests--place (compilation--loc->marker (funcall note)))
                      '(1 . 2)))))))

(ert-deftest compile-known-locs-new-lines-and-columns ()
  "New lines and columns among reused ones get markers from the nearest marker,
and a new line met twice in one parse is one location."
  (compile-known-locs-tests--in-dir
   (compile-known-locs-tests--file "m.c" 40)
   (compile-known-locs-tests--compilation
       (compile-known-locs-tests--lines "m.c" (number-sequence 1 39 2) "%s:%d:3: warning: w\n")
     (compile-known-locs-tests--mark)
     (let ((old (compile-known-locs-tests--messages)))
       (compile-known-locs-tests--insert
        (concat "m.c:20:3: warning: new line\n" "m.c:9:7: warning: new column\n"
                "m.c:20:3: warning: new line again\n")
        6)
       (compile-known-locs-tests--should-reuse 20 (compile-known-locs-tests--reparse))
       (let* ((new (compile-known-locs-tests--messages))
              (added (cl-subseq new 5 8)))
         (should (compile-known-locs-tests--same-p old (append (cl-subseq new 0 5) (nthcdr 8 new))))
         (should (eq (car (nth 0 added)) (car (nth 2 added))))
         (should (equal (mapcar (lambda (m) (compile-known-locs-tests--place (nth 2 m))) added)
                        '((20 . 2) (9 . 6) (20 . 2)))))))))

(ert-deftest compile-known-locs-same-lines-twice ()
  "Two runs naming the same lines in one parse share their locations."
  (compile-known-locs-tests--in-dir
   (compile-known-locs-tests--file "t.c" 10)
   (let ((run (compile-known-locs-tests--lines "t.c" (number-sequence 1 10))))
     (compile-known-locs-tests--compilation (concat run run)
       (let ((msgs (compile-known-locs-tests--messages)))
         (should (= 20 (length msgs)))
         (should (cl-every (lambda (a b) (eq (car a) (car b)))
                           (cl-subseq msgs 0 10) (nthcdr 10 msgs))))))))

(ert-deftest compile-known-locs-fake-loc ()
  "A location from `compilation-fake-loc' is the one messages reuse, before
and after a reparse, and a fake location set between parses replaces it."
  (compile-known-locs-tests--in-dir
   (compile-known-locs-tests--file "real.c" 20)
   (let ((real (find-file-noselect (expand-file-name "real.c")))
         (at (lambda (buf line) (with-current-buffer buf
                                  (save-excursion (goto-char (point-min))
                                                  (forward-line (1- line)) (point-marker))))))
     (with-temp-buffer
       (compilation-mode)
       (setq-local compilation-error-regexp-alist compile-known-locs-tests--rules)
       (let ((fake (compilation-fake-loc (funcall at real 3) "tmp.c")))
         (compile-known-locs-tests--insert
          (compile-known-locs-tests--lines "tmp.c" '(1 4)))
         (compilation--ensure-parse (point-max))
         (let ((old (compile-known-locs-tests--messages)))
           (should (eq (caar old) fake))
           (should (equal (compile-known-locs-tests--place (nth 2 (nth 1 old))) '(6 . 2)))
           (compile-known-locs-tests--should-reuse 2 (compile-known-locs-tests--reparse))
           (should (compile-known-locs-tests--same-p old (compile-known-locs-tests--messages)))
           (let ((again (compilation-fake-loc (funcall at real 10) "tmp.c")))
             (compile-known-locs-tests--reparse)
             (let ((new (compile-known-locs-tests--messages)))
               (should (eq (caar new) again))
               (should (equal (compile-known-locs-tests--place (nth 2 (nth 1 new)))
                              '(13 . 2)))))))))))

(defun compile-known-locs-tests--stream (text chunk)
  "Feed TEXT to `compilation-filter' in CHUNK-byte pieces from a live process."
  (let ((proc (make-pipe-process :name "known-locs" :buffer (current-buffer) :noquery t)))
    (unwind-protect
        (let ((i 0))
          (set-marker (process-mark proc) (point-max))
          (while (< i (length text))
            (compilation-filter proc (substring text i (min (length text) (+ i chunk))))
            (setq i (+ i chunk))))
      (delete-process proc)))
  (compilation--ensure-parse (point-max)))

(ert-deftest compile-known-locs-streaming ()
  "Streamed output parses as direct insertion does, and its reparse reuses it."
  (compile-known-locs-tests--in-dir
   (compile-known-locs-tests--file "s.c" 30)
   (let ((text (concat (compile-known-locs-tests--lines "s.c" (number-sequence 2 30 3)
                                                        "%s:%d:3: warning: w\n")
                       (compile-known-locs-tests--lines "s.c" '(5 2 29 4))))
         direct)
     (compile-known-locs-tests--compilation text
       (compile-known-locs-tests--mark)
       (setq direct (compile-known-locs-tests--places)))
     (with-temp-buffer
       (compilation-mode)
       (setq-local compilation-error-regexp-alist compile-known-locs-tests--rules)
       (compile-known-locs-tests--stream text 7)
       (compile-known-locs-tests--mark)
       (should (equal direct (compile-known-locs-tests--places)))
       (let ((old (compile-known-locs-tests--messages)))
         (compile-known-locs-tests--should-reuse 14 (compile-known-locs-tests--reparse))
         (should (compile-known-locs-tests--same-p old (compile-known-locs-tests--messages))))))))

(ert-deftest compile-known-locs-partial-reparse ()
  "Reparsing from the middle leaves earlier messages and reuses later ones."
  (compile-known-locs-tests--in-dir
   (compile-known-locs-tests--file "p.c" 30)
   (compile-known-locs-tests--compilation
       (compile-known-locs-tests--lines "p.c" (number-sequence 1 30))
     (compile-known-locs-tests--mark)
     (let ((old (compile-known-locs-tests--messages)))
       (compile-known-locs-tests--should-reuse 11 (compile-known-locs-tests--reparse 20))
       (should (compile-known-locs-tests--same-p old (compile-known-locs-tests--messages)))))))

(ert-deftest compile-known-locs-grep-reuses-locations ()
  "A Grep buffer's reparse reuses every match's location."
  (compile-known-locs-tests--in-dir
   (compile-known-locs-tests--file "g.txt" 20)
   (with-temp-buffer
     (let ((inhibit-read-only t))
       (dotimes (i 20) (insert (format "g.txt:%d:  line %d of g.txt\n" (1+ i) (1+ i)))))
     (grep-mode)
     (compilation--ensure-parse (point-max))
     (compile-known-locs-tests--mark)
     (let ((old (compile-known-locs-tests--messages)))
       (compile-known-locs-tests--should-reuse 20 (compile-known-locs-tests--reparse))
       (should (compile-known-locs-tests--same-p old (compile-known-locs-tests--messages)))))))

(ert-deftest compile-known-locs-answers-only-complete-locations ()
  "`compilation--known-locs' answers only inside a parse, and only for a
complete location it can find; a line added behind its walk still gets
its location, from the full path."
  (skip-unless (fboundp 'compilation--known-locs))
  (compile-known-locs-tests--in-dir
   (compile-known-locs-tests--compilation
       (compile-known-locs-tests--lines "k.c" '(2 5 9) "%s:%d:3: warning: w\n")
     (let* ((locs (mapcar #'car (compile-known-locs-tests--messages)))
            (fs (compilation--loc->file-struct (car locs))))
       (should-not (compilation--known-locs fs 2 nil 3 nil))
       (let ((compilation--parse-lines (make-hash-table :test 'eq)))
         (should (eq (car (compilation--known-locs fs 9 nil 3 nil)) (nth 2 locs)))
         (should-not (compilation--known-locs fs 3 nil 3 nil))
         (should (eq (car (compilation--known-locs fs 2 nil 3 nil)) (nth 0 locs)))
         (should (eq (car (compilation--known-locs fs 5 nil 3 nil)) (nth 1 locs)))
         (should-not (compilation--known-locs fs 2 nil 4 nil))
         (should-not (compilation--known-locs fs nil nil 3 nil))
         (should-not (compilation--known-locs fs 10 nil 3 nil))
         (should-not (compilation--known-locs fs 2 9 3 nil))
         (let* ((six (compilation-assq 6 (compilation--file-struct->loc-tree fs)))
                (added (list 3 6 fs nil nil)))
           (setcdr six (list added))
           (let ((props (compilation-internal-error-properties
                         '("k.c") 6 nil 3 nil 2 nil nil)))
             (should (eq (compilation--message->loc (plist-get props 'compilation-message))
                         added)))))))))

;;; compile-known-locs-tests.el ends here
