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

(provide 'org-romacs-engine-tests)
;;; org-romacs-engine-tests.el ends here
