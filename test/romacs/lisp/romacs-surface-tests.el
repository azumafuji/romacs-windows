;;; romacs-surface-tests.el --- A buffer that is one surface  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'cl-lib)
(require 'romacs-surface)

(defun romacs-surface-tests--view (name)
  "A buffer NAME in `romacs-surface-view-mode', with a header line."
  (with-current-buffer (get-buffer-create name)
    (romacs-surface-view-mode)
    (setq-local header-line-format "header")
    (current-buffer)))

(ert-deftest romacs-surface-view-one-fullscreen-owner-per-frame ()
  "A second buffer taking the frame fullscreen puts the first one's back
first, so killing them in either order leaves the frame as it was."
  (cl-letf (((symbol-function 'display-graphic-p) #'always))
    (let* ((frame (selected-frame))
           (before (frame-parameter frame 'fullscreen))
           (other (get-buffer-create "romacs-surface-tests-other"))
           (a (romacs-surface-tests--view "romacs-surface-tests-a"))
           (b (romacs-surface-tests--view "romacs-surface-tests-b")))
      (unwind-protect
          (progn
            (delete-other-windows)
            (switch-to-buffer other)
            (split-window)
            (with-current-buffer a (romacs-surface-view-toggle-fullscreen))
            (should (eq (frame-parameter frame 'fullscreen) 'fullboth))
            (should (eq (frame-parameter frame 'romacs-surface-view-fullscreen-owner) a))
            (with-current-buffer b (romacs-surface-view-toggle-fullscreen))
            (should (eq (frame-parameter frame 'romacs-surface-view-fullscreen-owner) b))
            (should-not (buffer-local-value 'romacs-surface-view--fullscreen a))
            (should (equal (buffer-local-value 'header-line-format a) "header"))
            (should (equal (window-list frame) (list (selected-window))))
            (should (eq (window-buffer) b))
            (should (eq (frame-parameter frame 'fullscreen) 'fullboth))
            (kill-buffer a)
            (should (eq (frame-parameter frame 'fullscreen) 'fullboth))
            (kill-buffer b)
            (should (eq (frame-parameter frame 'fullscreen) before))
            (should-not (frame-parameter frame 'romacs-surface-view-fullscreen-owner))
            (should (= (length (window-list frame)) 2))
            (should (eq (window-buffer (frame-first-window frame)) other)))
        (dolist (buffer (list a b other))
          (when (buffer-live-p buffer) (kill-buffer buffer)))
        (delete-other-windows)
        (set-frame-parameter frame 'fullscreen before)))))

(provide 'romacs-surface-tests)
;;; romacs-surface-tests.el ends here
