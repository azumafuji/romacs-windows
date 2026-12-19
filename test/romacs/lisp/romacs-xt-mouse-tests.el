;;; romacs-xt-mouse-tests.el --- xterm-mouse-mode on a GUI-only machine -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Init files turn on `xterm-mouse-mode'.  With no text terminal it only
;; records its state (divergence LISP-XT-MOUSE).

;;; Code:

(require 'ert)

(ert-deftest romacs-xt-mouse-mode-is-autoloaded ()
  (should (commandp 'xterm-mouse-mode))
  (should (custom-variable-p 'xterm-mouse-mode))
  (should (boundp 'xterm-mouse-mode-called)))

(ert-deftest romacs-xt-mouse-mode-toggles-only-its-state ()
  (let ((xterm-mouse-mode-called nil)
        (mouse-position-function #'ignore)
        (hook (and (boundp 'terminal-init-xterm-hook) terminal-init-xterm-hook))
        (was xterm-mouse-mode))
    (unwind-protect
        (progn
          (xterm-mouse-mode 1)
          (should xterm-mouse-mode)
          (should xterm-mouse-mode-called)
          (should (featurep 'xt-mouse))
          (should (memq 'xterm-mouse-mode
                        (mapcar #'car (get 'mouse 'custom-group))))
          (xterm-mouse-mode -1)
          (should-not xterm-mouse-mode)
          (should (eq mouse-position-function #'ignore))
          (should (equal hook (and (boundp 'terminal-init-xterm-hook)
                                   terminal-init-xterm-hook))))
      (xterm-mouse-mode (if was 1 -1)))))

(provide 'romacs-xt-mouse-tests)
;;; romacs-xt-mouse-tests.el ends here
