;;; dired-subdir-pass-tests.el --- A pass's subdirectory index answers as the scan  -*- lexical-binding: t; -*-

;; While a pass binds `dired--subdir-pass', `dired-current-directory'
;; and `dired-goto-subdir' answer from an index of `dired-subdir-alist'.
;; Each test checks those answers against the scan they replace.

(require 'cl-lib)
(require 'dired)
(require 'dired-aux)
(require 'ert)

(defun dired-subdir-pass-tests--scan (alist here)
  "The directory the original `dired-current-directory' scan finds at HERE."
  (let (elt dir)
    (while alist
      (setq elt (car alist)
            dir (car elt)
            alist (if (<= (cdr elt) here) nil (cdr alist))))
    dir))

(defmacro dired-subdir-pass-tests--in-pass (&rest body)
  "Run BODY as one pass, as `dired-mark-if' and `dired-map-over-marks' do."
  (declare (indent 0) (debug t))
  `(let ((dired--subdir-pass (dired--new-subdir-pass)))
     ,@body))

(defun dired-subdir-pass-tests--tree ()
  "A temporary tree of nested and sibling directories, two files each."
  (let ((root (make-temp-file "dired-subdir-pass-" t)))
    (dolist (dir '("" "a/" "a/b/" "c/" "c/d/"))
      (make-directory (expand-file-name dir root) t)
      (dolist (file '("x.txt" "y.el"))
        (write-region "" nil (expand-file-name (concat dir file) root) nil 'silent)))
    root))

(defmacro dired-subdir-pass-tests--with-listing (&rest body)
  "Run BODY in a recursive Dired listing of a fresh tree, ROOT bound."
  (declare (indent 0) (debug t))
  `(let* ((root (dired-subdir-pass-tests--tree))
          (buffer (dired-noselect root "-alR")))
     (unwind-protect
         (with-current-buffer buffer ,@body)
       (kill-buffer buffer)
       (delete-directory root t))))

(defun dired-subdir-pass-tests--positions ()
  "Every position of the buffer."
  (number-sequence (point-min) (point-max)))

(defun dired-subdir-pass-tests--agree ()
  "Check the index answers the scan at every position of the buffer."
  (save-excursion
    (dolist (here (dired-subdir-pass-tests--positions))
      (goto-char here)
      (should (equal (dired-current-directory)
                     (dired-subdir-pass-tests--scan dired-subdir-alist here))))))

(defun dired-subdir-pass-tests--marked-filenames ()
  "The marked lines' file names, read outside any pass, as a pass visits them."
  (let ((dired--subdir-pass nil) (regexp (dired-marker-regexp)) files)
    (save-excursion
      (goto-char (point-min))
      (while (re-search-forward regexp nil t)
        (let ((next (point-marker)))
          (push (dired-get-filename nil t) files)
          (goto-char next)
          (forward-line 1))))
    files))

(ert-deftest dired-subdir-pass-finds-each-line-directory ()
  (dired-subdir-pass-tests--with-listing
    (should (> (length dired-subdir-alist) 4))
    (let ((outside (save-excursion
                     (mapcar (lambda (here)
                               (goto-char here)
                               (list (dired-current-directory t)
                                     (dired-get-filename nil t)))
                             (dired-subdir-pass-tests--positions)))))
      (dired-subdir-pass-tests--in-pass
        (should dired--subdir-pass)
        (dired-subdir-pass-tests--agree)
        (should (equal (save-excursion
                         (mapcar (lambda (here)
                                   (goto-char here)
                                   (list (dired-current-directory t)
                                         (dired-get-filename nil t)))
                                 (dired-subdir-pass-tests--positions)))
                       outside))))))

(ert-deftest dired-subdir-pass-keeps-ties-and-the-scan-fallback ()
  (with-temp-buffer
    (dotimes (i 12) (insert (format "line %d\n" i)))
    (cl-flet ((at (line) (save-excursion (goto-char (point-min))
                                         (forward-line line) (point-marker))))
      (let ((sorted `(("/r/e/" . ,(at 9)) ("/r/d/" . ,(at 6))
                      ("/r/c/" . ,(at 6)) ("/r/b/" . 20) ("/r/" . ,(at 1))))
            (unsorted `(("/r/a/" . ,(at 2)) ("/r/" . ,(at 1)) ("/r/z/" . ,(at 8))))
            ;; Text inserted at this marker could reorder it past another.
            (advancing `(("/r/a/" . ,(at 4)) ("/r/" . ,(at 1)))))
        (set-marker-insertion-type (cdar advancing) t)
        (dolist (alist (list sorted unsorted advancing))
          (setq-local dired-subdir-alist alist)
          (dired-subdir-pass-tests--in-pass
            (dired-subdir-pass-tests--agree)
            (should (eq (null (dired--subdir-index)) (not (eq alist sorted))))))))))

(ert-deftest dired-subdir-pass-follows-killed-and-inserted-subdirs ()
  (dired-subdir-pass-tests--with-listing
    (let ((inhibit-read-only t) (dir (file-name-as-directory (expand-file-name "a/b" root))))
      (dired-subdir-pass-tests--in-pass
        (dired-subdir-pass-tests--agree)
        (dired-goto-subdir dir)
        (dired-kill-subdir)
        (should-not (assoc dir dired-subdir-alist))
        (dired-subdir-pass-tests--agree)
        (dired-insert-subdir dir)
        (should (assoc dir dired-subdir-alist))
        (dired-subdir-pass-tests--agree)
        ;; Reinserting a present subdir keeps its marker where it was.
        (dired-insert-subdir dir)
        (dired-subdir-pass-tests--agree)))))

(ert-deftest dired-subdir-pass-follows-renamed-and-rebuilt-subdirs ()
  (dired-subdir-pass-tests--with-listing
    (let ((inhibit-read-only t)
          (from (file-name-as-directory (expand-file-name "c" root)))
          (to (file-name-as-directory (expand-file-name "e" root))))
      (dired-subdir-pass-tests--in-pass
        (should (dired-goto-subdir from))
        (dired-rename-subdir-1 from to)
        (should-not (dired-goto-subdir from))
        (should (equal (dired-goto-subdir to)
                       (let ((dired--subdir-pass nil)) (dired-goto-subdir to))))
        (dired-subdir-pass-tests--agree)
        (dired-build-subdir-alist)
        (dired-subdir-pass-tests--agree)
        ;; An alist replaced without editing the text, as find-dired does.
        (setq dired-subdir-alist (cdr dired-subdir-alist))
        (dired-subdir-pass-tests--agree)))))

(ert-deftest dired-subdir-pass-follows-a-subdir-dropped-while-marking ()
  ;; `dired-unsubdir' keeps the alist's head and edits no text.
  (dired-subdir-pass-tests--with-listing
    (let ((dir (caadr dired-subdir-alist)) (dropped nil))
      (dired-mark-if
       (progn
         (when (and (not dropped) (equal (dired-current-directory) dir))
           (setq dropped t)
           (dired-unsubdir dir))
         (should (equal (dired-current-directory)
                        (dired-subdir-pass-tests--scan dired-subdir-alist (point))))
         nil)
       nil)
      (should dropped))))

(ert-deftest dired-subdir-pass-follows-changes-from-change-hooks ()
  ;; A hook run by a mark's own edit drops a subdirectory.
  (dired-subdir-pass-tests--with-listing
    (let ((dir (caadr dired-subdir-alist)) (lines 0))
      (add-hook 'after-change-functions
                (lambda (&rest _)
                  (when (assoc dir dired-subdir-alist) (dired-unsubdir dir)))
                nil t)
      (dired-mark-if
       (progn
         (should (equal (dired-current-directory)
                        (dired-subdir-pass-tests--scan dired-subdir-alist (point))))
         (cl-incf lines)
         (and (not (eolp)) (dired-get-filename nil t)))
       nil)
      (should-not (assoc dir dired-subdir-alist))
      (should (> lines 20)))))

(ert-deftest dired-subdir-pass-follows-a-resorted-alist ()
  ;; `sort' reorders a list in place, keeping its head.
  (with-temp-buffer
    (dotimes (i 6) (insert (format "line %d\n" i)))
    (setq-local dired-subdir-alist
                (list (cons "/r/b/" (copy-marker 30)) (cons "/r/a/" (copy-marker 20))
                      (cons "/r/" (copy-marker 1))))
    (dired-subdir-pass-tests--in-pass
      (dired-subdir-pass-tests--agree)
      (let ((a (cdr (assoc "/r/a/" dired-subdir-alist)))
            (b (cdr (assoc "/r/b/" dired-subdir-alist))))
        (set-marker a 30)
        (set-marker b 20))
      (let ((head dired-subdir-alist))
        (dired-alist-sort)
        (should (eq dired-subdir-alist head)))
      (dired-subdir-pass-tests--agree))))

(ert-deftest dired-subdir-pass-marks-and-collects-with-one-index ()
  (dired-subdir-pass-tests--with-listing
    (let* ((builds 0) (build (symbol-function 'dired--subdir-index-build))
           (expected nil) (files nil))
      (cl-letf (((symbol-function 'dired--subdir-index-build)
                 (lambda () (cl-incf builds) (funcall build))))
        (should (= (dired-mark-files-regexp "\\.el\\'") 5))
        (should (= builds 1))
        (setq expected (nreverse (dired-subdir-pass-tests--marked-filenames))
              files (dired-get-marked-files))
        (should (= builds 2))
        (dired-map-over-marks (dired-unmark nil) 'marked)
        (should-not (dired-subdir-pass-tests--marked-filenames)))
      (should (= builds 3))
      (should (equal files expected)))))

(ert-deftest dired-subdir-pass-collects-hidden-subdirs-as-before ()
  (dired-subdir-pass-tests--with-listing
    (dired-mark-files-regexp "\\.txt\\'")
    (save-excursion
      (dired-goto-subdir (expand-file-name "a" root))
      (dired-hide-subdir 1))
    (should (dired-subdir-hidden-p (file-name-as-directory (expand-file-name "a" root))))
    (let ((expected (dired-subdir-pass-tests--marked-filenames)))
      (should (= (length expected) 5))
      (should (equal (dired-get-marked-files) (nreverse expected))))))

(ert-deftest dired-subdir-pass-names-the-first-duplicate ()
  (with-temp-buffer
    (dotimes (i 6) (insert (format "line %d\n" i)))
    (setq-local dired-subdir-alist
                (list (cons "/r/a/" (copy-marker 30)) (cons "/r/a/" (copy-marker 20))
                      (cons "/r/" (copy-marker 1))))
    (let ((outside (save-excursion (dired-goto-subdir "/r/a"))))
      (dired-subdir-pass-tests--in-pass
        (should (dired--subdir-index))
        (should (eq (dired--subdir-named "/r/a/") (assoc "/r/a/" dired-subdir-alist)))
        (should (eq (dired--subdir-named "/r/z/") nil))
        (should (= (save-excursion (dired-goto-subdir "/r/a")) outside))))))

;;; dired-subdir-pass-tests.el ends here
