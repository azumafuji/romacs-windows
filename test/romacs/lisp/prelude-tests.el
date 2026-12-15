;;; prelude-tests.el --- Callbacks in VM primitives  -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'subword)

(ert-deftest prelude-hash-string-slices-encoded-bytes ()
  (let ((last-coding-system-used 'latin-1))
    (should (equal (md5 "éZ" 0 1 'utf-8) (md5 (unibyte-string #xc3))))
    (should (eq last-coding-system-used 'latin-1)))
  (should-error (md5 "a" nil nil 'no-such-coding) :type 'coding-system-error)
  (should (equal (md5 "é" nil nil 'no-such-coding t)
                 (md5 "é" nil nil 'raw-text))))

(ert-deftest prelude-hash-selects-coding-before-reading-the-region ()
  (with-temp-buffer
    (insert "[àà]")
    (narrow-to-region 2 4)
    (setq-local buffer-file-coding-system 'utf-8)
    (let ((source (current-buffer))
          (end (copy-marker 4))
          (coding-system-for-write nil)
          (select-safe-coding-system-function 'select-safe-coding-system)
          calls)
      (cl-letf (((symbol-function 'select-safe-coding-system)
                 (lambda (from to coding query)
                   (push (list (current-buffer) from to coding query
                               (md5 (current-buffer) nil nil 'utf-8))
                         calls)
                   (subst-char-in-region from to ?à ?é)
                   'latin-1)))
        (with-temp-buffer
          (let ((caller (current-buffer)))
            (should-error (md5 source end 1) :type 'args-out-of-range)
            (should (eq caller (current-buffer)))
            (should (equal (secure-hash 'md5 source end 2)
                           (md5 (unibyte-string #xe9 #xe9))))
            (should (eq caller (current-buffer)))))
        (should (equal calls
                       (list (list source 2 4 'utf-8 nil (md5 "àà" nil nil 'utf-8)))))))))

(ert-deftest prelude-hash-write-override-skips-safe-coding-selection ()
  (with-temp-buffer
    (insert "é")
    (let ((coding-system-for-write 'latin-1)
          (select-safe-coding-system-function 'error))
      (should (equal (secure-hash 'md5 (current-buffer)) (md5 (unibyte-string #xe9))))
      (should (equal (md5 (current-buffer) nil nil 'utf-8)
                     (md5 (unibyte-string #xc3 #xa9)))))
    (let ((coding-system-for-write 'no-such-coding))
      (should-error (md5 (current-buffer)) :type 'coding-system-error)
      (should (equal (md5 (current-buffer) nil nil nil t)
                     (md5 (current-buffer) nil nil 'raw-text))))))

(ert-deftest prelude-hash-local-coding-takes-precedence-over-file-coding ()
  (with-temp-buffer
    (insert "é")
    (setq-local buffer-file-name "/unused/file.dat"
                buffer-file-coding-system nil)
    (let ((coding-system-for-write nil)
          (select-safe-coding-system-function nil)
          (file-coding-system-alist '(("\\.dat\\'" . latin-1))))
      (should (equal (md5 (current-buffer)) (md5 (unibyte-string #xe9))))
      (setq-local buffer-file-coding-system 'utf-8)
      (should (equal (md5 (current-buffer)) (md5 (unibyte-string #xc3 #xa9)))))))

(ert-deftest prelude-hash-unibyte-keeps-file-lookup-before-forcing-raw-text ()
  (with-temp-buffer
    (set-buffer-multibyte nil)
    (insert #xe9)
    (setq-local buffer-file-name "/unused/file.dat"
                buffer-file-coding-system nil)
    (let ((coding-system-for-write nil)
          (select-safe-coding-system-function 'error)
          calls)
      (cl-letf (((symbol-function 'find-operation-coding-system)
                 (lambda (&rest args)
                   (push args calls)
                   '(nil . no-such-coding))))
        (should (equal (md5 (current-buffer)) (md5 (unibyte-string #xe9))))
        (should (equal (md5 (current-buffer) nil nil 'no-such-coding)
                       (md5 (unibyte-string #xe9))))
        (should (equal calls (list (list 'write-region 1 2 buffer-file-name))))))))

(ert-deftest prelude-tab-bar-evaluates-visible-captions-in-map-order ()
  (let* ((next (list "old" 'ignore))
         (caption `(progn (setcar ',next "new") (garbage-collect) "first"))
         (tabs `(keymap (first menu-item ,caption ignore)
                        (hidden menu-item (error "hidden") ignore :visible nil)
                        (last menu-item . ,next)))
         (map (list 'keymap (cons 'tab-bar tabs))))
    (cl-letf (((symbol-function 'current-active-maps) (lambda () (list map))))
      (should (equal (romacs--tab-bar-string) "firstnew")))))

(ert-deftest prelude-word-motion-calls-subword-in-both-directions ()
  (with-temp-buffer
    (insert "oneTwo")
    (subword-mode 1)
    (goto-char (point-min))
    (should (forward-word))
    (should (= (point) 4))
    (goto-char (point-max))
    (should (forward-word -1))
    (should (= (point) 4))))

(ert-deftest prelude-reader-replaces-values-and-leaves-cyclic-keys-alone ()
  (let* ((placeholder (cons nil nil))
         (key (list placeholder))
         (table (make-hash-table :test 'eq))
         (value (vector table placeholder))
         (completed (make-hash-table :test 'eq)))
    (setcdr key key)
    (puthash key value table)
    (puthash placeholder placeholder table)
    (puthash table nil completed)
    (lread--substitute-object-in-subtree table placeholder completed)
    (should (eq (car key) placeholder))
    (should (eq value (gethash key table)))
    (should (eq table (aref value 0)))
    (should (eq table (aref value 1)))
    (should (eq table (gethash placeholder table)))))

;;; prelude-tests.el ends here
