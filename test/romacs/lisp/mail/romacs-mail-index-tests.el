;;; romacs-mail-index-tests.el --- Mail index lifetime -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'romacs-mail-search)

(define-derived-mode romacs-mail-index-tests--reader-mode fundamental-mode "Reader"
  "Inherit search behaviour without running its mode initializer."
  :interactive nil)
(derived-mode-add-parents 'romacs-mail-index-tests--reader-mode '(romacs-mail-search-mode))

(ert-deftest romacs-mail-index-stays-readable-while-a-search-mode-is-active ()
  (with-temp-buffer
    (dolist (mode '(romacs-mail-search-mode romacs-mail-index-tests--reader-mode fundamental-mode))
      (funcall mode)
      (let ((db (sqlite-open)))
        (unwind-protect
            (progn
              (romacs-mail--teardown (romacs-mail--conn-make :db db) t)
              (if (eq mode 'fundamental-mode)
                  (should-error (sqlite-select db "select 1") :type 'sqlite-error)
                (should (equal (sqlite-select db "select 1") '((1))))))
          (ignore-errors (sqlite-close db)))))))

;;; romacs-mail-index-tests.el ends here
