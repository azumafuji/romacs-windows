;;; org-romacs-engine-tests.el --- Native Org element lookup  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'org)

(ert-deftest org-romacs-engine-element-and-context-at-point ()
  "Look up a headline and an inline object in a fresh Org buffer."
  (with-temp-buffer
    (insert "* Heading\nParagraph with ~code~.\n")
    (org-mode)
    (should (org-romacs-engine--active-p))
    (goto-char (point-min))
    (let ((headline (org-element-at-point)))
      (should (eq (org-element-type headline) 'headline))
      (should (equal (org-element-property :raw-value headline) "Heading")))
    (search-forward "~co")
    (let ((object (org-element-context)))
      (should (eq (org-element-type object) 'code))
      (should (equal (org-element-property :value object) "code")))))

;; GNU's default `org-list-allow-alphabetical' is nil, so "C. A. Webber"
;; at the start of a line continues the paragraph (real ORG-NEWS text).
(defconst org-romacs-engine-tests--alpha-text
  "* H\n\n     Thanks to\n     C. A. Webber for a patch to this effect.\n\n* N\n")

(ert-deftest org-romacs-engine-alpha-bullet-continues-paragraph ()
  "A single-letter bullet line does not end a paragraph by default."
  (with-temp-buffer
    (insert org-romacs-engine-tests--alpha-text)
    (org-mode)
    (should (org-romacs-engine--active-p))
    (goto-char (point-min))
    (search-forward "Thanks")
    (let ((paragraph (org-element-at-point)))
      (should (eq (org-element-type paragraph) 'paragraph))
      (should (= (org-element-property :end paragraph)
                 (progn (search-forward "effect.\n\n") (point)))))
    (search-backward "Thanks")
    (org-fill-paragraph)
    (should (equal (buffer-string)
                   "* H\n\n     Thanks to C. A. Webber for a patch to this effect.\n\n* N\n"))))

(ert-deftest org-romacs-engine-alpha-bullet-inside-item ()
  "A single-letter bullet line stays inside a numeric item by default."
  (with-temp-buffer
    (insert "1. first\n   b. same item\n2. second\n")
    (org-mode)
    (goto-char (point-min))
    (search-forward "same")
    (let ((item (org-element-lineage (org-element-at-point) '(item) t)))
      (should (equal (org-element-property :bullet item) "1. "))
      (should (= (org-element-property :end item)
                 (progn (search-forward "\n") (point)))))))

(ert-deftest org-romacs-engine-alpha-bullets-allowed ()
  "With alphabetical bullets allowed, Org falls back to GNU parsing."
  (let ((org-list-allow-alphabetical t))
    (with-temp-buffer
      (insert "* H\na. one\nb. two\n")
      (org-mode)
      (should-not (org-romacs-engine--active-p))
      (goto-char (point-min))
      (search-forward "two")
      (let ((item (org-element-lineage (org-element-at-point) '(item) t)))
        (should (equal (org-element-property :bullet item) "b. "))))))

(provide 'org-romacs-engine-tests)
;;; org-romacs-engine-tests.el ends here
