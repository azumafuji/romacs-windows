;;; romacs-mail-resize-tests.el --- Compose divider resizing -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'romacs-mail-send)

(declare-function romacs--run-window-change-functions "window-change")

(ert-deftest romacs-mail-resize-only-refits-the-displayed-draft ()
  (save-window-excursion
    (with-temp-buffer
      (let ((hidden (current-buffer)))
        (with-temp-buffer
          (dolist (draft (list hidden (current-buffer)))
            (with-current-buffer draft
              (insert mail-header-separator "\n")
              (romacs-mail-compose-minor-mode 1)
              (romacs-mail-send--decorate-separator)
              (overlay-put romacs-mail-send--sep-overlay 'display "short")))
          (set-window-buffer (selected-window) (current-buffer))
          (romacs--run-window-change-functions)
          (should (= (length (overlay-get romacs-mail-send--sep-overlay 'display))
                     (max 16 (1- (window-body-width)))))
          (with-current-buffer hidden
            (should (equal (overlay-get romacs-mail-send--sep-overlay 'display) "short"))))))))

;;; romacs-mail-resize-tests.el ends here
