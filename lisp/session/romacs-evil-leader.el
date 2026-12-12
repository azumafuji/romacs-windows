;;; romacs-evil-leader.el --- Space leader maps for Evil  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; These are ordinary prefixes so a sequence can be typed straight
;; through or explored with the same prefix menus as the rest of Romacs.

;;; Code:

(require 'keymap-popup)

(defun romacs-evil--prefix (bindings)
  "Make a prefix map with BINDINGS as its popup descriptions.
Bind submaps directly so typing through a prefix never opens a menu."
  (let ((map (make-sparse-keymap))
        (rest bindings))
    (while rest
      (let ((key (pop rest))
            (entry (pop rest)))
        (unless (eq key :group)
          (keymap-set map key (if (eq (cadr entry) :keymap)
                                  (nth 2 entry)
                                (cadr entry))))))
    (keymap-set map "<escape>" #'ignore)
    (keymap-popup-attach map bindings)))

(defvar romacs-evil-file-map
  (romacs-evil--prefix
   '(:group "Files"
     "f" ("Find file" find-file)
     "s" ("Save file" save-buffer)
     "r" ("Recent files" recentf-open)))
  "Files under the Evil leader.")

(defvar romacs-evil-buffer-map
  (romacs-evil--prefix
   '(:group "Buffers"
     "b" ("Switch buffer" switch-to-buffer)
     "n" ("Next buffer" next-buffer)
     "p" ("Previous buffer" previous-buffer)
     "d" ("Kill buffer" kill-current-buffer)))
  "Buffers under the Evil leader.")

(defvar romacs-evil-window-map
  (romacs-evil--prefix
   '(:group "Windows"
     "s" ("Split below" split-window-below)
     "v" ("Split right" split-window-right)
     "w" ("Other window" other-window)
     "=" ("Balance" balance-windows)
     "d" ("Close window" delete-window)))
  "Windows under the Evil leader.")

(defvar romacs-evil-project-map
  (romacs-evil--prefix
   '(:group "Projects"
     "p" ("Switch project" project-switch-project)
     "f" ("Find file" project-find-file)
     "b" ("Switch buffer" project-switch-to-buffer)
     "s" ("Search" project-find-regexp)))
  "Projects under the Evil leader.")

(defvar romacs-evil-git-map
  (romacs-evil--prefix
   '(:group "Version control"
     "s" ("Status" vc-status)
     "d" ("Diff" vc-diff)
     "l" ("Log" vc-print-log)))
  "Version control under the Evil leader.")

(defvar romacs-evil-agent-map
  (romacs-evil--prefix
   '(:group "Agents"
     "a" ("Start agent" romacs-agent-start)
     "s" ("Switch agent" romacs-agent-switch)))
  "Agents under the Evil leader.")

(defvar romacs-evil-help-map
  (romacs-evil--prefix
   '(:group "Help"
     "k" ("Describe key" describe-key)
     "f" ("Describe function" describe-function)
     "v" ("Describe variable" describe-variable)
     "m" ("Describe mode" describe-mode)))
  "Help under the Evil leader.")

(defvar romacs-evil-leader-map
  (romacs-evil--prefix
   `(:group "Navigate"
     "f" ("Files" :keymap ,romacs-evil-file-map)
     "b" ("Buffers" :keymap ,romacs-evil-buffer-map)
     "w" ("Windows" :keymap ,romacs-evil-window-map)
     :group "Work"
     "p" ("Projects" :keymap ,romacs-evil-project-map)
     "g" ("Version control" :keymap ,romacs-evil-git-map)
     "a" ("Agents" :keymap ,romacs-evil-agent-map)
     :group "Discover"
     "SPC" ("Commands" execute-extended-command)
     "m" ("Mode menu" romacs-mode-menu)
     "h" ("Help" :keymap ,romacs-evil-help-map)))
  "Leader for normal and visual states.")

(provide 'romacs-evil-leader)
;;; romacs-evil-leader.el ends here
