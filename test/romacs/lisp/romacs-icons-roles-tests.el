;;; romacs-icons-roles-tests.el --- Role icons in the UI  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'romacs-ui)

(ert-deftest romacs-icons-roles-work-before-the-file-and-mode-tables-load ()
  (let ((romacs-icons-mode t)
        (romacs-icons--font t)
        (romacs-icons-source 'text)
        (romacs-icons-ascii nil))
    (let ((chip (romacs-ui-chip "main" :icon 'branch)))
      (should (equal (substring-no-properties chip) " ⎇ main "))
      (should (equal (get-text-property 1 'face chip) '(romacs-icon romacs-ui-chip))))
    (should-not (featurep 'romacs-icons))
    (should-not (featurep 'romacs-icons-tables))
    (should-not (featurep 'romacs-icons-files))
    (require 'romacs-icons)
    (should (equal (romacs-icon 'branch) "⎇"))
    (should-not (romacs-icons-for-file "main.el"))
    (should (assq 'romacs-icons-kinds (get 'romacs-icons 'custom-group)))))

;;; romacs-icons-roles-tests.el ends here
