;;; insdel-tests.el --- Region replacement through the change hooks  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)

(ert-deftest insdel-replace-follows-edits-by-successive-hooks ()
  (with-temp-buffer
    (insert "abcdef")
    (let ((log nil) (overlay (make-overlay 3 5)))
      (put-text-property 3 4 'modification-hooks
                         (list (lambda (b e) (push (list 'left b e inhibit-modification-hooks) log))))
      (put-text-property 4 5 'modification-hooks
                         (list (lambda (b e) (push (list 'right b e inhibit-modification-hooks) log))))
      (overlay-put overlay 'modification-hooks
                   (list (lambda (_overlay after b e &optional old)
                           (push (list 'overlay after b e old) log)
                           (unless after (goto-char 1) (insert "z")))))
      (set-buffer-modified-p nil)
      (let* ((before (lambda (b e)
                       (push (list 'before b e inhibit-modification-hooks) log)
                       (replace-region-contents 1 1 "y")))
             (before-change-functions nil)
             (first-change-hook (list (lambda ()
                                        (goto-char 1) (insert "x")
                                        (setq before-change-functions (list before)))))
             (after-change-functions (list (lambda (b e n) (push (list 'after b e n) log)))))
        (should (replace-region-contents 3 5 "Q" 0))
        (should (equal (buffer-string) "zyxabQef"))
        (should (equal (nreverse log)
                       '((left 3 5 nil) (right 3 5 nil) (before 4 6 t)
                         (overlay nil 5 7 nil) (after 6 7 2) (overlay t 6 7 2))))))))

(ert-deftest insdel-replace-clears-only-the-hook-that-escaped ()
  (dolist (limit '(nil 0))
    (with-temp-buffer
      (insert "abcdef")
      (let ((before-change-functions (list (lambda (_b _e) (signal 'quit nil))))
            (after-change-functions (list (lambda (b e n) (throw 'leave (list b e n))))))
        (should (equal (condition-case err (replace-region-contents 3 5 "ZYX" limit)
                         (quit err))
                       '(quit)))
        (should-not before-change-functions)
        (should-not inhibit-modification-hooks)
        (should (equal (buffer-string) "abcdef"))
        (should (equal (catch 'leave (replace-region-contents 3 5 "ZYX" limit)) '(3 6 2)))
        (should-not after-change-functions)
        (should-not inhibit-modification-hooks)
        (should (equal (buffer-string) "abZYXef"))))))

(ert-deftest insdel-replace-differences-are-one-undoable-change ()
  (with-temp-buffer
    (insert "+" (propertize "aXcdYYf" 'origin 'new) "-")
    (dolist (source (list (vector (current-buffer) 2 9) (buffer-substring 2 9)))
      (with-temp-buffer
        (buffer-enable-undo)
        (insert (propertize "abcdef" 'origin 'old))
        (goto-char 4)
        (let* ((marker (point-marker))
               (log nil)
               (before-change-functions (list (lambda (b e) (push (list b e) log))))
               (after-change-functions (list (lambda (b e n) (push (list b e n) log)))))
          (should (replace-region-contents 1 7 source))
          (should (equal (nreverse log) '((1 7) (1 8 6))))
          (should (= (point) (marker-position marker) 4))
          (should (equal-including-properties
                   (buffer-string)
                   #("aXcdYYf" 0 1 (origin old) 1 2 (origin new) 2 4 (origin old)
                     4 6 (origin new) 6 7 (origin old))))
          (primitive-undo 1 buffer-undo-list)
          (should (equal-including-properties (buffer-string)
                                              (propertize "abcdef" 'origin 'old))))))))

(ert-deftest insdel-replace-unwinds-a-narrowed-source-call ()
  (with-temp-buffer
    (insert "abcdef")
    (narrow-to-region 2 6)
    (goto-char 5)
    (let ((source (lambda ()
                    (goto-char (point-min))
                    (throw 'leave (list (point-min) (point-max) (buffer-string))))))
      (should (equal (catch 'leave (replace-region-contents 3 5 source)) '(3 5 "cd")))
      (should (equal (list (point-min) (point-max) (point) (buffer-string)) '(2 6 5 "bcde"))))))

;;; insdel-tests.el ends here
