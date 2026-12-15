;;; romacs-theme-tests.el --- Applying a theme's face overrides  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'romacs-theme)

(ert-deftest romacs-theme-override-keeps-the-table-for-the-next-theme ()
  (let* ((spec '((default :inherit base)
                 (((class color)) (:weight bold :foreground "old" :underline t))
                 (t :weight light)))
         (before (copy-tree spec))
         (result (romacs-theme--with-attributes spec '(:foreground "new"))))
    (should (equal result '((default :inherit base)
                            (((class color)) :weight bold :foreground "new" :underline t)
                            (t :weight light :foreground "new"))))
    (should (equal spec before))
    (should (eq (car result) (car spec)))
    (should (eq (nthcdr 5 (cadr result)) (nthcdr 4 (cadr (cadr spec)))))))

(ert-deftest romacs-theme-face-overrides-follow-floors-in-order ()
  (let* ((palette '((accent . "#556677") (error . "#bb1122")))
         (rows '((link ((t :foreground "old" :underline t)))))
         (faces '((link &light (:foreground error)
                        &dark (:inherit (fixed-pitch error) :height 150 :foreground accent))
                  (link :underline nil)
                  (extra :family "Mono" :box (:color error :line-width 1))))
         (delta (romacs-theme--delta '((link "old" "floored")) faces 'dark palette)))
    (should (equal (romacs-theme--apply-delta rows delta)
                   '((link ((t :foreground "#556677" :underline nil :inherit error)))
                     (extra ((t :box (:color "#bb1122" :line-width 1)))))))))

;;; romacs-theme-tests.el ends here
