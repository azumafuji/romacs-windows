;;; undo-unibyte-markers-tests.el --- Undo restores markers in unibyte buffers  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;; A deletion records (MARKER . ADJUSTMENT) for each marker it moves, in a
;; unibyte buffer as in a multibyte one, so undoing it puts back the
;; markers, the mark among them, where they were.

(require 'ert)

(defmacro undo-unibyte-markers-tests--in (text &rest body)
  "Run BODY in a unibyte buffer holding TEXT, its undo list empty."
  (declare (indent 1))
  `(with-temp-buffer
     (set-buffer-multibyte nil)
     (buffer-enable-undo)
     (insert ,text)
     (setq buffer-undo-list nil)
     ,@body))

(ert-deftest undo-unibyte-markers-delete-region ()
  (undo-unibyte-markers-tests--in "abcdef"
    (let ((m (copy-marker 4)) (r (copy-marker 4 t)))
      (delete-region 2 6)
      (should (equal (list (marker-position m) (marker-position r)) '(2 2)))
      (primitive-undo 1 buffer-undo-list)
      (should (equal (buffer-string) "abcdef"))
      (should (equal (list (marker-position m) (marker-position r)) '(4 4))))))

(ert-deftest undo-unibyte-markers-erase-raw-bytes-keeps-mark ()
  (undo-unibyte-markers-tests--in "abcdef\377\200"
    (push-mark 5 t)
    (let ((m (copy-marker 7)))
      (erase-buffer)
      (primitive-undo 1 buffer-undo-list)
      (should (equal (buffer-string) "abcdef\377\200"))
      (should (equal (list (marker-position m) (mark t)) '(7 5))))))

(ert-deftest undo-unibyte-markers-undo-and-redo ()
  (undo-unibyte-markers-tests--in "abcdef"
    (undo-boundary)
    (set-buffer-modified-p nil)
    (let ((m (copy-marker 4)))
      (delete-region 2 6)
      (undo-boundary)
      (let ((last-command nil)) (undo))
      (should (equal (list (buffer-string) (marker-position m) (buffer-modified-p))
                     '("abcdef" 4 nil)))
      (undo-boundary)
      (let ((last-command nil)) (undo-redo))
      (should (equal (list (buffer-string) (marker-position m)) '("af" 2))))))

;;; undo-unibyte-markers-tests.el ends here
