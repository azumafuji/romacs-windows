;;; romacs-editing-style-tests.el --- Editing styles and live leader keys  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'romacs-editing-style)

(ert-deftest romacs-editing-style-default-is-independent-of-evil ()
  (should (eq romacs-editing-style 'emacs))
  (should-not (featurep 'evil))
  (romacs-set-editing-style 'emacs)
  (should-error (romacs-set-editing-style 'unknown) :type 'user-error)
  (let ((load-path nil))
    (should-error (romacs-set-editing-style 'vim) :type 'user-error))
  (should-not (featurep 'evil))
  (should-not romacs-editing-style--saved)
  (should (eq romacs-editing-style 'emacs)))

(ert-deftest romacs-editing-style-leader-has-live-prefixes ()
  (require 'romacs-evil-leader)
  (dolist (binding '((" " . execute-extended-command) ("m" . romacs-mode-menu)
                     ("ff" . find-file) ("fs" . save-buffer)
                     ("bb" . switch-to-buffer) ("wv" . split-window-right)
                     ("pf" . project-find-file) ("gs" . vc-status)
                     ("aa" . romacs-agent-start) ("hk" . describe-key)))
    (should (eq (lookup-key romacs-evil-leader-map (car binding)) (cdr binding))))
  (dolist (key '("f" "b" "w" "p" "g" "a" "h"))
    (let ((map (lookup-key romacs-evil-leader-map key)))
      (should (keymapp map))
      (should (eq (lookup-key map [escape]) 'ignore))))
  (should (equal (keymap-popup-command-description romacs-evil-window-map
                                                  'split-window-right)
                 "Split right")))

;; Also run this file with upstream Evil and goto-chg on the load path.
(ert-deftest romacs-editing-style-upstream-evil ()
  (skip-unless (locate-library "evil"))
  (with-temp-buffer
    (rename-buffer (generate-new-buffer-name "Modal editing"))
    (text-mode)
    (unwind-protect
        (progn
          (romacs-set-editing-style 'vim)
          (should (eq evil-state 'normal))
          (should (eq (key-binding " fs") 'save-buffer))
          (evil-insert-state)
          (should (eq (key-binding " ") 'self-insert-command))
          (should (eq (key-binding "\C-w") 'evil-delete-backward-word))
          (setopt romacs-editing-style 'hybrid)
          (should (eq (key-binding "\C-w") 'kill-region))
          (evil-normal-state)
          (should (eq (key-binding " wv") 'split-window-right))
          (should (eq (evil-initial-state 'romacs-agent-composer-mode) 'emacs))
          (should (evil-disabled-buffer-p "*Romacs*")))
      (romacs-set-editing-style 'emacs))
    (should-not evil-mode)
    (should-not (key-binding " fs"))))

;;; romacs-editing-style-tests.el ends here
