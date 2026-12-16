;;; org-multiline-link-tests.el --- Wrapped bracket link paths -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(require 'ert)
(require 'org)
(require 'org-element)

(defvar org-romacs-native-engine nil)

(ert-deftest org-multiline-link-context-and-navigation ()
  "Recognize the full bracket link on either side of a wrapped path."
  (let ((org-romacs-native-engine t)
        (org-link--search-failed nil)
        (org-link-abbrev-alist nil))
    (with-temp-buffer
      (insert "x [[https://e.org/a\n b][d]] y [[*Dynamically\nnarrow table\ncolumns]].\n")
      (org-mode)
      (goto-char (point-min))
      (should (eq (org-next-link) t))
      (should (= (point) 3))
      (dolist (pos '(3 5 20 22 25 27))
        (goto-char pos)
        (let ((link (org-element-context)))
          (should (eq (org-element-type link) 'link))
          (should (eq (org-element-property :format link) 'bracket))
          (should (equal (org-element-property :path link) "//e.org/a b"))
          (should (= (org-element-begin link) 3))
          (should (= (org-element-end link) 29))))
      (should (eq (org-next-link) t))
      (should (looking-at-p (regexp-quote "[[*Dynamically")))
      (should (eq (org-previous-link) t))
      (should (= (point) 3))
      (should (equal (org-element-map (org-element-parse-buffer) 'link
                       (lambda (link) (org-element-property :raw-link link)))
                     '("https://e.org/a b" "*Dynamically narrow table columns"))))))

(ert-deftest org-multiline-link-respects-paragraphs-and-recovers ()
  "A blank line or unescaped opener ends a candidate path."
  (let ((org-romacs-native-engine t)
        (org-link--search-failed nil))
    (with-temp-buffer
      (insert "x [[broken\n \t\npath]] y\nx [[oops\ntext [[good\n  link][name]] y\n")
      (org-mode)
      (goto-char (point-min))
      (should (eq (org-next-link) t))
      (should (looking-at-p (regexp-quote "[[good")))
      (should (equal (org-element-property :raw-link (org-element-context)) "good link"))
      (font-lock-ensure)
      (should-not (get-text-property 3 'help-echo))
      (should (equal (get-text-property (point) 'help-echo) "LINK: good link")))))

(ert-deftest org-multiline-link-fontify-after-edit ()
  "Keep normalized properties across all lines when refontifying an edit."
  (let ((org-romacs-native-engine t)
        (org-link-descriptive t))
    (with-temp-buffer
      (insert "π [[https://e.org/a \t\n \tb\nc\nd][label]] end\n")
      (org-mode)
      (font-lock-ensure)
      (goto-char (point-min))
      (search-forward "\tb")
      (should (eq (get-text-property (1- (point)) 'invisible) 'org-link))
      (should (equal (get-text-property (point) 'help-echo) "LINK: https://e.org/a b c d"))
      (insert "2")
      (save-excursion
        (font-lock-fontify-region (line-beginning-position) (line-end-position)))
      (search-forward "label")
      (should-not (get-text-property (1- (point)) 'invisible))
      (dolist (pos (list 3 (1- (point)) (1+ (point))))
        (should (get-text-property pos 'font-lock-multiline))
        (should (equal (get-text-property pos 'htmlize-link) '(:uri "https://e.org/a b2 c d")))
        (should (equal (get-text-property pos 'help-echo) "LINK: https://e.org/a b2 c d"))))))

(ert-deftest org-multiline-link-fontify-escaped-and-abbreviated ()
  "Unescape brackets and fold indentation before expanding abbreviations."
  (let ((org-romacs-native-engine t)
        (org-link-abbrev-alist '(("docs" . "https://e.org/%h"))))
    (with-temp-buffer
      (insert "x [[a\\]b\n  c]] and [[docs:two\n words][read]]\n")
      (org-mode)
      (font-lock-ensure)
      (should (equal (get-text-property 3 'help-echo) "LINK: a]b c"))
      (goto-char (point-min))
      (search-forward "read")
      (should (equal (get-text-property (1- (point)) 'help-echo)
                     "LINK: https://e.org/two%20words")))))

(provide 'org-multiline-link-tests)
;;; org-multiline-link-tests.el ends here
