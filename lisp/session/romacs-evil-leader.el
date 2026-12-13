;;; romacs-evil-leader.el --- Space leader maps for Evil  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Native prefix keymaps for the Evil Space leader so sequences can be
;; typed straight through without waiting for a menu, or explored with
;; the same grouped prefix popups as the rest of Romacs.
;;
;; Extensions can add commands and submenus with `keymap-popup-add-entry'.

;;; Code:

(require 'keymap-popup)

(declare-function project-current "project" (&optional maybe-prompt directory))
(declare-function project-find-file "project" (&optional include-all))

(defun romacs-evil-find-file (&optional include-all)
  "Find a file in the current project, or fall back to `find-file'.
When inside a project, pass prefix argument INCLUDE-ALL to
`project-find-file'; otherwise invoke `find-file' interactively."
  (interactive "P")
  (require 'project)
  (if (project-current nil)
      (project-find-file include-all)
    (call-interactively #'find-file)))

(defun romacs-evil-leader-prefix (bindings &rest opts)
  "Make a prefix map with BINDINGS as its popup descriptions.
Bind submaps directly so typing through a prefix never opens a menu.
OPTS are passed to `keymap-popup-attach'."
  (let ((map (make-sparse-keymap))
        (rest bindings))
    (while rest
      (let ((key (pop rest)))
        (cond
         ((eq key :row))
         ((eq key :group) (pop rest))
         (t
          (let ((entry (pop rest)))
            (keymap-set map key (if (eq (cadr entry) :keymap)
                                    (nth 2 entry)
                                  (cadr entry))))))))
    (unless (keymap-lookup map "C-g")
      (keymap-set map "C-g" #'ignore))
    (keymap-set map "<escape>" #'ignore)
    (apply #'keymap-popup-attach map bindings opts)))

(defvar romacs-evil-file-map
  (romacs-evil-leader-prefix
   '(:group "Files"
     "f" ("Find file" find-file)
     "s" ("Save file" save-buffer)
     "r" ("Recent files" recentf-open)))
  "Files under the Evil leader.")

(defvar romacs-evil-buffer-map
  (romacs-evil-leader-prefix
   '(:group "Buffers"
     "b" ("Switch buffer" switch-to-buffer)
     "n" ("Next buffer" next-buffer)
     "p" ("Previous buffer" previous-buffer)
     "d" ("Kill buffer" kill-current-buffer)))
  "Buffers under the Evil leader.")

(defvar romacs-evil-window-map
  (romacs-evil-leader-prefix
   '(:group "Windows"
     "s" ("Split below" split-window-below)
     "v" ("Split right" split-window-right)
     "w" ("Other window" other-window)
     "o" ("Only window" delete-other-windows)
     "=" ("Balance" balance-windows)
     "d" ("Close window" delete-window)
     :group "Focus"
     "h" ("Left" evil-window-left)
     "j" ("Down" evil-window-down)
     "k" ("Up" evil-window-up)
     "l" ("Right" evil-window-right)))
  "Windows under the Evil leader.")

(defvar romacs-evil-project-map
  (romacs-evil-leader-prefix
   '(:group "Projects"
     "p" ("Switch project" project-switch-project)
     "f" ("Find file" project-find-file)
     "b" ("Switch buffer" project-switch-to-buffer)
     "s" ("Search" project-find-regexp)))
  "Projects under the Evil leader.")

(defvar romacs-evil-git-map
  (romacs-evil-leader-prefix
   '(:group "Version control"
     "s" ("Status" vc-status)
     "d" ("Diff" vc-diff)
     "l" ("Log" vc-print-log)))
  "Version control under the Evil leader.")

(defvar romacs-evil-agent-map
  (romacs-evil-leader-prefix
   '(:group "Agents"
     "a" ("Start agent" romacs-agent-start)
     "s" ("Switch agent" romacs-agent-switch)
     "S" ("Switch (with subagents)" romacs-agent-switch-all)
     "b" ("Agent board" romacs-agents)))
  "Agents under the Evil leader.")

(defvar romacs-evil-open-map
  (romacs-evil-leader-prefix
   '(:group "Open"
     "d" ("Directory" dired)
     "t" ("Terminal" romacs-term)
     "b" ("Browser" romacs-browser)
     "m" ("Mail" romacs-mail)
     "a" ("Agenda" org-agenda)
     "c" ("Calendar" calendar)))
  "Workspace destinations under the Evil leader.")

(defvar romacs-evil-code-map
  (romacs-evil-leader-prefix
   '(:group "Code"
     "d" ("Definition" xref-find-definitions)
     "r" ("References" xref-find-references)
     "i" ("Symbols" imenu)
     "c" ("Compile" compile)
     "C" ("Recompile" recompile)))
  "Navigation and builds under the Evil leader.")

(defvar romacs-evil-help-map
  (romacs-evil-leader-prefix
   '(:group "Help"
     "k" ("Describe key" describe-key)
     "f" ("Describe function" describe-function)
     "v" ("Describe variable" describe-variable)
     "m" ("Describe mode" describe-mode)))
  "Help under the Evil leader.")

(defvar romacs-evil-leader-map
  (romacs-evil-leader-prefix
   `(:group "Quick"
     "SPC" ("Project file" romacs-evil-find-file)
     ":" ("Commands" execute-extended-command)
     "." ("Find file" find-file)
     "," ("Switch buffer" switch-to-buffer)
     "/" ("Search project" project-find-regexp)
     "`" ("Last buffer" mode-line-other-buffer)
     :group "Navigate"
     "f" ("Files" :keymap ,romacs-evil-file-map)
     "b" ("Buffers" :keymap ,romacs-evil-buffer-map)
     "w" ("Windows" :keymap ,romacs-evil-window-map)
     "o" ("Open" :keymap ,romacs-evil-open-map)
     :group "Work"
     "p" ("Projects" :keymap ,romacs-evil-project-map)
     "g" ("Version control" :keymap ,romacs-evil-git-map)
     "a" ("Agents" :keymap ,romacs-evil-agent-map)
     "c" ("Code" :keymap ,romacs-evil-code-map)
     :group "Discover"
     "m" ("Mode menu" romacs-mode-menu)
     "h" ("Help" :keymap ,romacs-evil-help-map))
   :description "Leader")
  "Leader for normal, visual and motion states.")

(defalias 'romacs-evil-leader romacs-evil-leader-map
  "Open the editing style's leader prefix.")

(provide 'romacs-evil-leader)
;;; romacs-evil-leader.el ends here
