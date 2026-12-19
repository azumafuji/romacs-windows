;;; romacs-live-source-tests.el --- Survey and plan Live Update files  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Code:

(require 'ert)
(require 'romacs-live-source)

(ert-deftest romacs-live-source-orders-cyclic-and-shared-requirements-once ()
  (let* ((dir (make-temp-file "live-source-" t))
         (a (expand-file-name "a.el" dir))
         (b (expand-file-name "b.el" dir))
         (c (expand-file-name "c.el" dir))
         (d (expand-file-name "d.el" dir))
         (source (list :kind 'files :files (list d b a c b))))
    (unwind-protect
        (progn
          (with-temp-file a (insert "(require 'c) (require 'b) (provide 'a)"))
          (with-temp-file b (insert "(require 'd) (provide 'b)"))
          (with-temp-file c (insert "(require 'a) (require 'd) (provide 'c)"))
          (with-temp-file d (insert "(provide 'd)"))
          (let* ((survey (romacs-live-survey (list :source source)))
                 (plan (romacs-live-plan survey (make-hash-table :test #'equal)))
                 (path (lambda (item) (plist-get item :path))))
            (should-not (plist-get plan :refusals))
            (should (equal (mapcar path (plist-get survey :files)) (list a b c d)))
            (should (equal (mapcar path (plist-get plan :records)) (list d c b a)))))
      (delete-directory dir t))))

(provide 'romacs-live-source-tests)
;;; romacs-live-source-tests.el ends here
