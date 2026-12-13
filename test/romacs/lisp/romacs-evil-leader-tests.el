;;; romacs-evil-leader-tests.el --- Tests for Evil Space leader  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(require 'cl-lib)
(require 'ert)
(require 'keymap-popup)
(require 'romacs-editing-style)
(require 'romacs-evil-leader)
(require 'romacs-mode-menu)
(require 'project)

(declare-function evil-visual-state "evil-states" (&optional arg))

(defun romacs-evil-leader-tests--render-prefix (map root-key prefix &optional rows cols)
  "Render PREFIX with MAP bound at ROOT-KEY via `romacs-mode-menu--prefix-pages'.
Return (TITLE PAGES TEXT)."
  (with-temp-buffer
    (let ((local (make-sparse-keymap)))
      (define-key local root-key map)
      (use-local-map local)
      (let* ((res (romacs-mode-menu--prefix-pages prefix (or rows 44) (or cols 108)))
             (title (car res))
             (pages (cdr res))
             (text (romacs-mode-menu--format-prefix-page prefix title pages 0)))
        (list title pages text)))))

(ert-deftest romacs-evil-leader-find-file-project-and-fallback ()
  (let ((project-arg :unset)
        (find-file-called nil))
    (cl-letf (((symbol-function 'project-current)
               (lambda (&optional _maybe-prompt _dir) '(transient . "/tmp/demo")))
              ((symbol-function 'project-find-file)
               (lambda (&optional include-all) (setq project-arg include-all)))
              ((symbol-function 'find-file)
               (lambda (&rest _) (setq find-file-called t))))
      (romacs-evil-find-file)
      (should (null project-arg))
      (should-not find-file-called)
      (romacs-evil-find-file '(4))
      (should (equal project-arg '(4)))
      (should-not find-file-called)))
  (let ((project-called nil)
        (find-file-called nil))
    (cl-letf (((symbol-function 'project-current)
               (lambda (&optional _maybe-prompt _dir) nil))
              ((symbol-function 'project-find-file)
               (lambda (&rest _) (setq project-called t)))
              ((symbol-function 'find-file)
               (lambda () (interactive) (setq find-file-called t))))
      (romacs-evil-find-file)
      (should find-file-called)
      (should-not project-called))))

(ert-deftest romacs-evil-leader-last-buffer-shortcut ()
  (let ((cmd (lookup-key romacs-evil-leader-map "`"))
        (buf-a (generate-new-buffer "*evil-leader-a*"))
        (buf-b (generate-new-buffer "*evil-leader-b*")))
    (should (eq cmd #'mode-line-other-buffer))
    (unwind-protect
        (progn
          (switch-to-buffer buf-a)
          (switch-to-buffer buf-b)
          (call-interactively cmd)
          (should (eq (current-buffer) buf-a))
          (call-interactively cmd)
          (should (eq (current-buffer) buf-b)))
      (when (buffer-live-p buf-a) (kill-buffer buf-a))
      (when (buffer-live-p buf-b) (kill-buffer buf-b)))))

(ert-deftest romacs-evil-leader-evil-dispatch-normal-and-visual ()
  (let ((saved-style (default-value 'romacs-editing-style)))
    (with-temp-buffer
      (rename-buffer (generate-new-buffer-name "Evil leader dispatch"))
      (switch-to-buffer (current-buffer))
      (text-mode)
      (unwind-protect
          (progn
            (romacs-set-editing-style 'vim)
            (dolist (pair '(("  " . romacs-evil-find-file)
                            (" :" . execute-extended-command)
                            (" ." . find-file)
                            (" ," . switch-to-buffer)
                            (" /" . project-find-regexp)
                            (" `" . mode-line-other-buffer)
                            (" m" . romacs-mode-menu)
                            (" aa" . romacs-agent-start)
                            (" ff" . find-file)))
              (should (eq (key-binding (car pair)) (cdr pair))))
            (should (keymapp (key-binding " ")))
            (should (keymapp (key-binding " a")))
            (evil-visual-state)
            (should (eq (key-binding " :") 'execute-extended-command))
            (should (eq (key-binding "  ") 'romacs-evil-find-file)))
        (romacs-set-editing-style saved-style)))))

(ert-deftest romacs-evil-leader-popup-layout-fits-viewport ()
  (pcase-let* ((`(,title ,pages ,text)
                (romacs-evil-leader-tests--render-prefix
                 romacs-evil-leader-map [32] [32] 44 108))
               (lines (split-string text "\n"))
               (max-width (apply #'max (mapcar #'string-width lines))))
    (should (equal title "Leader"))
    (should (= (length pages) 1))
    (should (<= max-width 112))
    (should (<= (length lines) 12))
    (should-not (string-search "<keymap-popup>" text))
    (dolist (label '("Quick" "Project file" "Commands" "Find file"
                     "Switch buffer" "Search project" "Last buffer"
                     "Navigate" "Files ›" "Buffers ›" "Windows ›"
                     "Work" "Projects ›" "Version control ›" "Agents ›"
                     "Discover" "Mode menu" "Help ›"))
      (should (string-search label text))))
  (pcase-let* ((`(,_ ,pages ,text)
                (romacs-evil-leader-tests--render-prefix
                 romacs-evil-leader-map [32] [32 ?a] 44 108)))
    (should (= (length pages) 1))
    (should (string-search "Agents" text))
    (should (string-search "Start agent" text))
    (should (string-search "Switch agent" text))))

(ert-deftest romacs-evil-leader-extension-add-entry-and-prefix ()
  (let* ((git-map (copy-keymap romacs-evil-git-map))
         (notes-find (lambda () (interactive) 'note))
         (notes-capture (lambda () (interactive) 'capture))
         (notes-map (romacs-evil-leader-prefix
                     `(:group "Notes"
                       "f" ("Find note" ,notes-find)
                       "c" ("Capture" ,notes-capture))))
         (root (romacs-evil-leader-prefix
                `(:group "Work"
                  "g" ("Version control" :keymap ,git-map)
                  :group "Discover"
                  "m" ("Mode menu" romacs-mode-menu))
                :description "Leader"))
         (open-scratch (lambda () (interactive) 'scratch)))
    (keymap-popup-add-entry root "n" "Notes" notes-map "Work")
    (keymap-popup-add-entry root "x" "Scratch" open-scratch "Work")
    (keymap-popup-add-entry git-map "b" "Blame" #'vc-annotate)
    (should (keymapp (lookup-key root "n")))
    (should (eq (lookup-key root "nf") notes-find))
    (should (eq (lookup-key root "nc") notes-capture))
    (should (eq (lookup-key notes-map [escape]) 'ignore))
    (should (eq (lookup-key root "x") open-scratch))
    (should (eq (lookup-key root "gb") #'vc-annotate))
    (pcase-let ((`(,_ ,pages ,root-text)
                 (romacs-evil-leader-tests--render-prefix root [32] [32] 44 108)))
      (should (= (length pages) 1))
      (should (string-search "Notes ›" root-text))
      (should (string-search "Scratch" root-text)))
    (pcase-let ((`(,_ ,_ ,notes-text)
                 (romacs-evil-leader-tests--render-prefix root [32] [32 ?n] 44 108)))
      (should (string-search "Notes" notes-text))
      (should (string-search "Find note" notes-text))
      (should (string-search "Capture" notes-text)))
    (pcase-let ((`(,_ ,_ ,git-text)
                 (romacs-evil-leader-tests--render-prefix root [32] [32 ?g] 44 108)))
      (should (string-search "Blame" git-text)))
    (should (equal (keymap-popup-command-description git-map #'vc-annotate) "Blame"))))

(ert-deftest romacs-evil-leader-survives-rebindings ()
  (let* ((git-map (copy-keymap romacs-evil-git-map))
         (root (romacs-evil-leader-prefix
                `(:group "Work"
                  "g" ("Version control" :keymap ,git-map)
                  :group "Discover"
                  "m" ("Mode menu" romacs-mode-menu))
                :description "Leader"))
         (ext-cmd (lambda () (interactive) 'ext)))
    (keymap-set root "g" nil)
    (keymap-set root "v" git-map)
    (keymap-popup-add-entry git-map "b" "Blame" #'vc-annotate)
    (should (eq (lookup-key root "vb") #'vc-annotate))
    (pcase-let ((`(,_ ,_ ,vc-text)
                 (romacs-evil-leader-tests--render-prefix root [32] [32 ?v] 44 108)))
      (should (string-search "Blame" vc-text)))
    (keymap-popup-add-entry root "x" "Extra action" ext-cmd "Work")
    (keymap-set root "x" nil)
    (keymap-set root "X" ext-cmd)
    (should (eq (lookup-key root "X") ext-cmd))
    (pcase-let ((`(,_ ,_ ,comma-text)
                 (romacs-evil-leader-tests--render-prefix root [?,] [?,] 44 108)))
      (should (string-search "X  Extra action" comma-text))
      (should (string-search "m  Mode menu" comma-text)))
    (keymap-set root "X" #'forward-word)
    (pcase-let ((`(,_ ,_ ,replaced-text)
                 (romacs-evil-leader-tests--render-prefix root [?,] [?,] 44 108)))
      (should-not (string-search "Extra action" replaced-text))
      (should (string-search "Forward word" replaced-text)))))

(provide 'romacs-evil-leader-tests)
;;; romacs-evil-leader-tests.el ends here
