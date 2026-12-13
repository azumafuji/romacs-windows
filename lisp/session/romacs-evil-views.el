;;; romacs-evil-views.el --- Modal navigation in native views  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Keep native commands in Dired and VC status.  Evil already tracks
;; transitions into and out of editable Dired, so the view keys need
;; only follow its Emacs state.

;;; Code:

(require 'romacs-mode-menu)

(declare-function dired-goto-file "dired" (file))
(declare-function dired-do-kill-lines "dired-aux" (&optional arg fmt init-count))
(declare-function vc-status-discard "vc-status" ())
(defvar evil-state)

(defvar-keymap romacs-evil-views-map
  :doc "Navigation in read-only views under a modal editing style."
  "j" #'next-line
  "k" #'previous-line)

(defvar-keymap romacs-evil-views-dired-map
  :doc "Keep displaced Dired actions on the shifted motion keys."
  :parent romacs-evil-views-map
  "J" #'dired-goto-file
  "K" #'dired-do-kill-lines)

(defvar-keymap romacs-evil-views-status-map
  :doc "Navigation in VC status with Discard moved off the up key."
  :parent romacs-evil-views-map
  "<remap> <vc-status-mode-map-popup>" #'romacs-mode-menu
  "x" #'vc-status-discard)

(defvar romacs-evil-view-maps
  '((vc-status-mode . romacs-evil-views-status-map)
    (dired-mode . romacs-evil-views-dired-map))
  "Alist pairing view modes with navigation keymap variables.
The first matching mode or ancestor wins in Evil's Emacs state.")

(defvar-local romacs-evil-views--active nil)

(defun romacs-evil-views--enter ()
  "Enable navigation for the current view on entering Emacs state."
  (when-let* (((eq (bound-and-true-p evil-state) 'emacs))
              ((not romacs-evil-views--active))
              (entry (seq-find (lambda (item) (derived-mode-p (car item)))
                               romacs-evil-view-maps))
              (map (symbol-value (cdr entry))))
    (setq-local romacs-evil-views--active t)
    (setf (alist-get 'romacs-evil-views--active minor-mode-overriding-map-alist) map)))

(defun romacs-evil-views--leave ()
  "Restore native keys on leaving the view or changing state."
  (when romacs-evil-views--active
    (setq romacs-evil-views--active nil)
    (setf (alist-get 'romacs-evil-views--active minor-mode-overriding-map-alist nil t) nil)))

(defun romacs-evil-views--menu ()
  "Resolve an annotated mode menu through this view's navigation keys."
  (romacs-mode-menu-major-keymap
   (alist-get 'romacs-evil-views--active minor-mode-overriding-map-alist)))

(defun romacs-evil-views-enable (prefix)
  "Use PREFIX and modal view keys in current and future views."
  (set-keymap-parent romacs-evil-views-map prefix)
  (romacs-mode-menu-register 'romacs-evil-views--active #'romacs-evil-views--menu)
  (add-hook 'after-change-major-mode-hook #'romacs-evil-views--enter 90)
  (add-hook 'evil-emacs-state-entry-hook #'romacs-evil-views--enter)
  (add-hook 'evil-emacs-state-exit-hook #'romacs-evil-views--leave)
  (dolist (buffer (buffer-list))
    (with-current-buffer buffer (romacs-evil-views--enter))))

(defun romacs-evil-views-disable ()
  "Remove the modal view keys from current and future views."
  (remove-hook 'after-change-major-mode-hook #'romacs-evil-views--enter)
  (remove-hook 'evil-emacs-state-entry-hook #'romacs-evil-views--enter)
  (remove-hook 'evil-emacs-state-exit-hook #'romacs-evil-views--leave)
  (dolist (buffer (buffer-list))
    (with-current-buffer buffer (romacs-evil-views--leave))))

(provide 'romacs-evil-views)
;;; romacs-evil-views.el ends here
