;;; romacs-frame-tests.el --- Monitor membership  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'cl-lib)
(require 'romacs-frame)

(ert-deftest romacs-frame-monitor-membership-before-and-after-surface-enter ()
  "A root and its child stay together, even before the first surface enter."
  (let* ((root (selected-frame))
         (child (romacs--create-frame `((parent-frame . ,root) (width . 20) (height . 3))))
         (first '("one" (0 0 1280 720) nil))
         (second '("two" (1280 0 1280 720) nil))
         (report (list first second)))
    (unwind-protect
        (cl-letf (((symbol-function 'romacs--native-monitors) (lambda () report)))
          (dolist (name '("one" "two"))
            (let* ((outputs (display-monitor-attributes-list))
                   (frames (mapcan (lambda (m) (copy-sequence (alist-get 'frames m))) outputs)))
              (dolist (frame (list root child))
                (should (= (cl-count frame frames) 1))
                (should (equal (alist-get 'name (frame-monitor-attributes frame)) name))))
            (setq report (list first (list "two" (cadr second) (list (frame-id root)))))))
      (delete-frame child t))))

;;; romacs-frame-tests.el ends here
