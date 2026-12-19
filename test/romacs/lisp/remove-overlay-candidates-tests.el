;;; remove-overlay-candidates-tests.el --- Property-filtered removal -*- lexical-binding: t -*-

(require 'ert)

(ert-deftest remove-overlays-keeps-unrelated-and-splits-inherited-matches ()
  (with-temp-buffer
    (insert "abcdefgh")
    (let ((category (make-symbol "category"))
          (match (make-overlay 1 9))
          (other (make-overlay 2 6)))
      (put category 'face 'bold)
      (overlay-put match 'category category)
      (overlay-put other 'invisible t)
      (remove-overlays 7 3 'face 'bold)
      (should (equal (overlays-in 3 7) (list other)))
      (should (eq (overlay-get (car (overlays-at 1)) 'face) 'bold))
      (should (= (overlay-start match) 7))
      (remove-overlays nil nil 'face nil)
      (should-not (overlay-buffer other))
      (should (= (length (overlays-in 1 9)) 2)))))
