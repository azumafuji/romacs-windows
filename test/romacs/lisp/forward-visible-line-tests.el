;;; forward-visible-line-tests.el --- Tests for forward-visible-line -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

(require 'ert)

(ert-deftest forward-visible-line-skips-hidden-newlines-forward-and-back ()
  (with-temp-buffer
    (insert "prev\nhead\n" (make-string 100 ?\n) "end\nfooter\n")
    (let ((hide-start (save-excursion (goto-char (point-min)) (forward-line 1) (line-end-position)))
          (end-pos (save-excursion (goto-char (point-min)) (search-forward "end") (match-beginning 0)))
          (footer-pos (save-excursion (goto-char (point-min)) (search-forward "footer") (match-beginning 0))))
      (put-text-property hide-start end-pos 'invisible t)
      ;; Forward from start of "head" crosses the hidden newlines and "end\n".
      (goto-char (point-min))
      (forward-line 1)
      (forward-visible-line 1)
      (should (= (point) footer-pos))
      ;; Backward from "footer" lands at start of "head".
      (forward-visible-line -1)
      (should (looking-at-p "head\n"))
      ;; Zero from inside "end" moves back across the hidden span to "head".
      (goto-char (+ end-pos 2))
      (forward-visible-line 0)
      (should (looking-at-p "head\n"))
      ;; Starting inside the hidden span still reaches "footer".
      (goto-char (+ hide-start 20))
      (forward-visible-line 1)
      (should (= (point) footer-pos)))))

(ert-deftest forward-visible-line-overlay-and-mixed-visibility ()
  (with-temp-buffer
    (setq-local buffer-invisibility-spec '(a b))
    (insert "l1\nl2\nmid1\nmid2\nvis\nmid3\nl3\n")
    (let* ((p-l2 (save-excursion (goto-char (point-min)) (search-forward "l2") (match-beginning 0)))
           (p-nl2 (+ p-l2 2))
           (p-vis (save-excursion (goto-char (point-min)) (search-forward "vis") (match-beginning 0)))
           (p-mid3 (save-excursion (goto-char (point-min)) (search-forward "mid3") (match-beginning 0)))
           (p-l3 (save-excursion (goto-char (point-min)) (search-forward "l3") (match-beginning 0)))
           (ov (make-overlay p-nl2 p-l3)))
      ;; Overlay hides from after l2 through mid3, overridden to visible on "vis\n".
      (overlay-put ov 'invisible 'a)
      (let ((vis-ov (make-overlay p-vis p-mid3)))
        (overlay-put vis-ov 'priority 10)
        (overlay-put vis-ov 'invisible 'shown))
      (goto-char p-l2)
      (forward-visible-line 1)
      (should (= (point) p-l3))
      (forward-visible-line -1)
      (should (= (point) p-l2))
      ;; Adjacent distinct invisible values both hidden by spec.
      (remove-overlays)
      (put-text-property p-nl2 p-vis 'invisible 'a)
      (put-text-property p-vis p-l3 'invisible 'b)
      (goto-char p-l2)
      (forward-visible-line 1)
      (should (= (point) (point-max)))
      (goto-char p-l3)
      (forward-visible-line 0)
      (should (= (point) p-l2)))))

(ert-deftest forward-visible-line-partial-lines-boundaries-and-zero ()
  ;; Partial last line with visible tail after hidden newlines.
  (with-temp-buffer
    (insert "head\n\n\n\ntail")
    (put-text-property 5 9 'invisible t)
    (goto-char (point-min))
    (forward-visible-line 1)
    (should (= (point) (point-max)))
    (forward-visible-line 0)
    (should (= (point) (point-min))))
  ;; Partial last line entirely invisible reaches point-max without looping.
  (with-temp-buffer
    (insert "head\n\n\ntail")
    (put-text-property 5 (point-max) 'invisible t)
    (goto-char (point-min))
    (forward-visible-line 1)
    (should (= (point) (point-max))))
  ;; Hidden prefix reaching point-min with zero and negative arg stops at point-min.
  (with-temp-buffer
    (insert "a\n\nb\nc")
    (put-text-property (point-min) 4 'invisible t)
    (goto-char 4)
    (forward-visible-line 0)
    (should (= (point) (point-min)))
    (goto-char (point-max))
    (forward-visible-line -1)
    (should (= (point) (point-min))))
  ;; Complete hidden lines after target line are skipped; partial hidden prefix is kept.
  (with-temp-buffer
    (insert "a\nhid1\nhid2\nb\n")
    (put-text-property 3 13 'invisible t)
    (goto-char (point-min))
    (forward-visible-line 1)
    (should (looking-at-p "b\n")))
  (with-temp-buffer
    (insert "a\nhidX\n")
    (put-text-property 3 6 'invisible t)
    (goto-char (point-min))
    (forward-visible-line 1)
    (should (= (point) 3)))
  ;; Field boundary on first backward step preserves beginning-of-line behavior.
  (with-temp-buffer
    (insert "l0\nprompt: foo\n")
    (put-text-property 4 12 'field 'prompt)
    (put-text-property 11 12 'invisible t)
    (goto-char 14)
    (forward-visible-line 0)
    (should (= (point) (point-min)))))

(ert-deftest forward-visible-line-final-adjustment-follows-text-property ()
  (with-temp-buffer
    (insert "a\nb\nc\nd\n")
    (setq-local buffer-invisibility-spec '(a))
    (put-text-property 3 7 'invisible 'a)
    (overlay-put (make-overlay 5 7) 'invisible 'shown)
    (goto-char 1)
    (forward-visible-line 1)
    (should (= (point) 7))))

;;; forward-visible-line-tests.el ends here
