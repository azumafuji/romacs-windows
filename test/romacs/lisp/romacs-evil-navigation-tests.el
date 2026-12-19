;;; romacs-evil-navigation-tests.el --- Keep native input routes intact  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(require 'ert)
(require 'romacs-editing-style)
(require 'romacs-term)
(require 'romacs-browser-mode)

(defun romacs-evil-navigation-tests--bindings (map)
  (use-local-map map)
  (mapcar (lambda (k) (key-binding (kbd k))) '("j" "k" "h" "l" "SPC" "i" "RET")))

(ert-deftest romacs-evil-escape-cancels-prompts-only-in-modal-styles ()
  (let ((original (lookup-key minibuffer-local-map [escape])))
    (unwind-protect
        (dolist (style '(vim hybrid))
          (romacs-set-editing-style style)
          (should (eq (lookup-key minibuffer-local-completion-map [escape])
                      'abort-minibuffers))
          (romacs-set-editing-style 'emacs)
          (should (eq (lookup-key minibuffer-local-map [escape]) original)))
      (romacs-set-editing-style 'emacs))))

(ert-deftest romacs-evil-keeps-explicit-minibuffer-escape ()
  (let ((minibuffer-local-map (copy-keymap minibuffer-local-map)))
    (keymap-set minibuffer-local-map "<escape>" #'ignore)
    (unwind-protect
        (progn
          (romacs-set-editing-style 'vim)
          (should (eq (lookup-key minibuffer-local-map [escape]) 'ignore)))
      (romacs-set-editing-style 'emacs))
    (should (eq (lookup-key minibuffer-local-map [escape]) 'ignore))))

(ert-deftest romacs-evil-browser-only-takes-navigation-keys-in-normal ()
  (with-temp-buffer
    (rename-buffer (generate-new-buffer-name "Browser navigation"))
    (romacs-browser-mode)
    (let* ((maps (mapcar #'romacs-browser--state-map '(normal insert passthrough)))
           (original (mapcar #'romacs-evil-navigation-tests--bindings maps)))
      (unwind-protect
          (dolist (style '(vim hybrid))
            (romacs-set-editing-style style)
            (dolist (state '(normal insert passthrough))
              (romacs-browser--set-key-state state)
              (romacs-browser--use-state-map)
              (if (eq state 'normal)
                  (progn
                    (should (eq (key-binding "j") 'romacs-browser-scroll-line-down))
                    (should (eq (key-binding "k") 'romacs-browser-scroll-line-up))
                    (should (eq (key-binding "H") 'romacs-browser-back))
                    (should (eq (key-binding "i") 'romacs-browser-insert))
                    (should (eq (key-binding " ff") 'find-file)))
                (should (eq (key-binding "j") 'romacs-browser-send-key))
                (should (eq (key-binding " ") 'romacs-browser-send-key))
                (should-not (key-binding " ff"))))
            (romacs-set-editing-style 'emacs)
            (should (equal (mapcar #'romacs-evil-navigation-tests--bindings maps) original)))
        (romacs-set-editing-style 'emacs)))))

(ert-deftest romacs-evil-terminal-free-motion-does-not-capture-shell-input ()
  (with-temp-buffer
    (rename-buffer (generate-new-buffer-name "Terminal navigation"))
    (romacs-term-mode)
    (romacs-term--ensure-keymaps)
    (let* ((routes '(passthrough passthrough-mouse alternate alternate-mouse))
           (input (mapcar #'romacs-term--route-map routes))
           (free (romacs-term--route-map 'away))
           (keys (mapcar #'romacs-evil-navigation-tests--bindings input))
           (before (romacs-evil-navigation-tests--bindings free)))
      (unwind-protect
          (dolist (style '(vim hybrid))
            (romacs-set-editing-style style)
            (should (equal (mapcar #'romacs-evil-navigation-tests--bindings input) keys))
            (should (eq (key-binding "j") 'romacs-term-send-key))
            (should (eq (key-binding " ") 'romacs-term-send-key))
            (use-local-map free)
            (should (eq (key-binding "k") 'previous-line))
            (should (eq (key-binding "j") 'next-line))
            (should (eq (key-binding "i") 'romacs-term-leave))
            (should (eq (key-binding " bb") 'switch-to-buffer))
            (romacs-set-editing-style 'emacs)
            (should (equal (romacs-evil-navigation-tests--bindings free) before)))
        (romacs-set-editing-style 'emacs)))))

(provide 'romacs-evil-navigation-tests)
;;; romacs-evil-navigation-tests.el ends here
