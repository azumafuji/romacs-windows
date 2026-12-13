;;; romacs-evil-views-tests.el --- Vim keys in curated read-only views  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'cl-lib)
(require 'dired)
(require 'wdired)
(require 'vc-status)
(require 'vc-change)
(require 'vc-commit)
(require 'vc-log-graph)
(require 'vc-reflog)
(require 'vc-review)
(require 'vc-rebase)
(require 'vc-region-history)
(require 'vc-dir)
(require 'vc-annotate)
(require 'log-view)
(require 'diff-mode)
(require 'romacs-mail-home)
(require 'romacs-mail-search)
(require 'romacs-mail-tree)
(require 'romacs-mail-show)
(require 'romacs-agent-board)
(require 'romacs-agent-limits-view)
(require 'romacs-agent-log)
(require 'romacs-agent-history)
(require 'romacs-agent-composer)
(require 'romacs-agent-ask)
(require 'romacs-input-read)
(require 'romacs-term)
(require 'romacs-term-attention)
(require 'romacs-services-ui)
(require 'gnosis)
(require 'gnosis-study)
(require 'gnosis-library-ui)
(require 'help-mode)
(require 'apropos)
(require 'info)
(require 'man)
(require 'replace)
(require 'compile)
(require 'grep)
(require 'ibuffer)
(require 'xref)
(require 'bookmark)
(require 'proced)
(require 'package)
(require 'romacs-editing-style)
(require 'romacs-evil-views)

(defvar use-vc-backend)

(defconst romacs-evil-views-tests--keys
  '("j" "k" "J" "K" "h" "x" "s" "g" "G" "q" "RET" "SPC" "SPC f f")
  "Keys whose bindings the layer may change or must keep.")

(defun romacs-evil-views-tests--bindings ()
  "Return the current buffer's binding of each test key."
  (mapcar (lambda (key) (cons key (key-binding (kbd key))))
          romacs-evil-views-tests--keys))

(defun romacs-evil-views-tests--call (fn)
  "Call FN with a Dired buffer and a vc-status buffer, the layer off after."
  (let* ((dir (make-temp-file "romacs-evil-views-" t))
         (dired (dired-noselect dir))
         (status (generate-new-buffer " *evil-views-status*")))
    (unwind-protect
        (progn
          (with-current-buffer status (vc-status-mode))
          (funcall fn dired status))
      (romacs-set-editing-style 'emacs)
      (dolist (buffer (list dired status))
        (when (buffer-live-p buffer)
          (with-current-buffer buffer
            (when (eq major-mode 'wdired-mode) (wdired-change-to-dired-mode)))
          (kill-buffer buffer)))
      (delete-directory dir t))))

(defmacro romacs-evil-views-tests--with (bindings &rest body)
  "Run BODY with BINDINGS, (DIRED STATUS), bound to fresh view buffers."
  (declare (indent 1))
  `(romacs-evil-views-tests--call (lambda ,bindings ,@body)))

(defmacro romacs-evil-views-tests--in-vim (&rest body)
  "Run BODY with Vim editing style enabled, restoring Emacs style after."
  (declare (indent 0))
  `(unwind-protect
       (progn
         (romacs-set-editing-style 'vim)
         ,@body)
     (romacs-set-editing-style 'emacs)))

(defun romacs-evil-views-tests--ensure-emacs-state ()
  "Ensure the current buffer is in Evil's Emacs state for view checks."
  (unless (eq (bound-and-true-p evil-state) 'emacs)
    (evil-emacs-state)))

(ert-deftest romacs-evil-views-dired-keys ()
  "Dired gains j, k and the leader and keeps its native keys."
  (romacs-evil-views-tests--with (dired _status)
    (with-current-buffer dired
      (romacs-set-editing-style 'vim)
      (should (eq (key-binding "j") 'dired-next-line))
      (should (eq (key-binding "k") 'dired-previous-line))
      (should (keymapp (key-binding (kbd "SPC"))))
      (should (eq (key-binding (kbd "SPC f f")) 'find-file))
      (should (eq (key-binding "J") 'dired-goto-file))
      (should (eq (key-binding "K") 'dired-do-kill-lines))
      (should (eq (key-binding "x") 'dired-do-flagged-delete))
      (should (eq (key-binding "g") 'revert-buffer))
      (should (eq (key-binding "G") 'dired-do-chgrp))
      (should (eq (key-binding "q") 'quit-window)))))

(ert-deftest romacs-evil-views-status-keys-and-hints ()
  "vc-status moves Discard to x, adds G, keeps native keys, and hints follow."
  (romacs-evil-views-tests--with (_dired status)
    (with-current-buffer status
      (romacs-set-editing-style 'vim)
      (should (eq (key-binding "j") 'next-line))
      (should (eq (key-binding "k") 'previous-line))
      (should (eq (key-binding "G") 'end-of-buffer))
      (should (eq (key-binding "x") 'vc-status-discard))
      (let ((menu (romacs-mode-menu--target-keymap (romacs-mode-menu--registered-minor))))
        (should (eq (keymap-lookup menu "x") 'vc-status-discard))
        (should (eq (keymap-lookup menu "k") 'previous-line)))
      (should (eq (key-binding "s") 'vc-status-stage))
      (should (eq (key-binding "g") 'vc-status-refresh))
      (should (eq (key-binding "q") 'quit-window))
      (should (eq (key-binding (kbd "SPC f f")) 'find-file))
      (should (equal (substitute-command-keys "\\[vc-status-discard]") "x"))
      (should (equal (where-is-internal 'vc-status-discard) '([?x])))
      (romacs-set-editing-style 'emacs)
      (should (equal (substitute-command-keys "\\[vc-status-discard]") "k")))))

(ert-deftest romacs-evil-views-mail-views ()
  "Mail views get j/k and leader, move jump/tag to J/K, and keep Sync on G."
  (romacs-evil-views-tests--in-vim
    (with-temp-buffer
      (romacs-mail-home-mode)
      (should romacs-evil-views--active)
      (should (eq (key-binding "j") 'romacs-mail-home-next))
      (should (eq (key-binding "k") 'romacs-mail-home-previous))
      (should (eq (key-binding "J") 'romacs-mail-jump))
      (should-not (eq (key-binding "K") 'romacs-mail-tag-jump))
      (should (eq (key-binding "g") 'romacs-mail-home-refresh))
      (should (eq (key-binding "G") 'romacs-mail-sync))
      (should (eq (key-binding (kbd "SPC f f")) 'find-file)))
    (dolist (spec '((romacs-mail-search-mode romacs-list-next romacs-list-previous
                     romacs-mail-search-refresh romacs-list-rows-first)
                    (romacs-mail-tree-mode romacs-list-next romacs-list-previous
                     romacs-mail-tree-refresh romacs-list-rows-first)
                    (romacs-mail-show-mode next-line previous-line
                     romacs-mail-show-refresh beginning-of-buffer)))
      (pcase-let ((`(,mode ,down ,up ,refresh ,first) spec))
        (with-temp-buffer
          (funcall mode)
          (should romacs-evil-views--active)
          (should (eq (key-binding "j") down))
          (should (eq (key-binding "k") up))
          (should (eq (key-binding "J") 'romacs-mail-jump))
          (should (eq (key-binding "K") 'romacs-mail-tag-jump))
          (should (eq (key-binding "g") refresh))
          (should (eq (key-binding "G") 'romacs-mail-sync))
          (should (eq (key-binding "<") first))
          (should (eq (key-binding (kbd "SPC f f")) 'find-file))
          (should (equal (substitute-command-keys "\\[romacs-mail-jump]") "J"))
          (should (equal (substitute-command-keys "\\[romacs-mail-tag-jump]") "K")))))))

(ert-deftest romacs-evil-views-mail-menus-reflect-displaced-keys ()
  "Mail help popups route through `romacs-mode-menu' with J and K."
  (romacs-evil-views-tests--in-vim
    (let (shown)
      (cl-letf (((symbol-function 'keymap-popup) (lambda (map) (setq shown map))))
        (with-temp-buffer
          (romacs-mail-search-mode)
          (call-interactively (key-binding "?"))
          (should (keymapp shown))
          (should (eq (keymap-lookup shown "J") 'romacs-mail-jump))
          (should (eq (keymap-lookup shown "K") 'romacs-mail-tag-jump))
          (should (eq (keymap-lookup shown "G") 'romacs-mail-sync)))))))

(ert-deftest romacs-evil-views-agent-views ()
  "Agent board and limits views gain list navigation and move Stop to K."
  (romacs-evil-views-tests--in-vim
    (with-temp-buffer
      (romacs-agent-board-mode)
      (should romacs-evil-views--active)
      (should (eq (key-binding "j") 'romacs-list-next))
      (should (eq (key-binding "k") 'romacs-list-previous))
      (should (eq (key-binding "G") 'end-of-buffer))
      (should (eq (key-binding "K") 'romacs-agent-board-stop))
      (should (eq (key-binding "g") 'revert-buffer))
      (should (eq (key-binding "a") 'romacs-agent-board-approve))
      (should (eq (key-binding (kbd "SPC f f")) 'find-file))
      (should (equal (substitute-command-keys "\\[romacs-agent-board-stop]") "K")))
    (with-temp-buffer
      (romacs-agent-limits-mode)
      (should romacs-evil-views--active)
      (should (eq (key-binding "j") 'romacs-list-next))
      (should (eq (key-binding "k") 'romacs-list-previous))
      (should (eq (key-binding "G") 'end-of-buffer))
      (should (eq (key-binding "g") 'romacs-agent-limits-refresh))
      (should (eq (key-binding "s") 'romacs-agent-limits-start))
      (should (eq (key-binding (kbd "SPC f f")) 'find-file)))))

(ert-deftest romacs-evil-views-vc-section-and-rebase ()
  "VC change, rebase, commit, region-history and annotate preserve native actions."
  (romacs-evil-views-tests--in-vim
    (with-temp-buffer
      (vc-change-mode)
      (should (eq (key-binding "j") 'next-line))
      (should (eq (key-binding "k") 'previous-line))
      (should (eq (key-binding "G") 'end-of-buffer))
      (should (eq (key-binding "x") 'vc-change-revert))
      (should (eq (key-binding "g") 'vc-change-refresh))
      (should (equal (substitute-command-keys "\\[vc-change-revert]") "x")))
    (with-temp-buffer
      (vc-rebase-mode)
      (should (eq (key-binding "j") 'next-line))
      (should (eq (key-binding "k") 'previous-line))
      (should (eq (key-binding "G") 'end-of-buffer))
      (should (eq (key-binding "x") 'vc-rebase-drop))
      (should (eq (key-binding "c") 'vc-rebase-pick))
      (should (equal (substitute-command-keys "\\[vc-rebase-drop]") "x")))
    (dolist (spec '((vc-commit-mode vc-commit-refresh)
                    (vc-region-history-mode vc-region-history-refresh)))
      (with-temp-buffer
        (funcall (car spec))
        (should (eq (key-binding "j") 'next-line))
        (should (eq (key-binding "G") 'end-of-buffer))
        (should (eq (key-binding "g") (cadr spec)))))
    (with-temp-buffer
      (vc-annotate-mode)
      (should (eq (key-binding "j") 'next-line))
      (should (eq (key-binding "J") 'vc-annotate-revision-at-line))
      (should (eq (key-binding "G") 'end-of-buffer)))))

(ert-deftest romacs-evil-views-vc-lists-and-dir ()
  "VC list views, log-view and vc-dir use item motions and honor G."
  (romacs-evil-views-tests--in-vim
    (with-temp-buffer
      (vc-log-graph-mode)
      (should (eq (key-binding "j") 'romacs-list-next))
      (should (eq (key-binding "k") 'romacs-list-previous))
      (should (eq (key-binding "G") 'vc-log-graph-last))
      (should (eq (key-binding "<") 'romacs-list-rows-first))
      (should (eq (key-binding "g") 'vc-log-graph-refresh)))
    (with-temp-buffer
      (vc-reflog-mode)
      (should (eq (key-binding "j") 'romacs-list-next))
      (should (eq (key-binding "G") 'romacs-list-rows-last))
      (should (eq (key-binding "g") 'vc-reflog-refresh)))
    (with-temp-buffer
      (vc-review-mode)
      (should (eq (key-binding "j") 'romacs-list-next))
      (should (eq (key-binding "G") 'end-of-buffer))
      (should (eq (key-binding "g") 'vc-review-refresh)))
    (with-temp-buffer
      (log-view-mode)
      (should (eq (key-binding "j") 'next-line))
      (should (eq (key-binding "G") 'end-of-buffer))
      (should (eq (key-binding "n") 'log-view-msg-next)))
    (cl-letf (((symbol-function 'vc-dir-refresh) #'ignore))
      (with-temp-buffer
        (let ((use-vc-backend 'Git))
          (vc-dir-mode)
          (should (eq (key-binding "j") 'vc-dir-next-line))
          (should (eq (key-binding "k") 'vc-dir-previous-line))
          (should (eq (key-binding "G") 'vc-dir-ignore))
          (should (eq (key-binding (kbd "SPC f f")) 'find-file)))))))

(ert-deftest romacs-evil-views-help-info-and-man ()
  "Exported Emacs-state doc views gain navigation and preserve native keys."
  (let ((modes (romacs-evil-views-emacs-state-modes)))
    (should (equal modes
                   '(help-mode apropos-mode Info-mode Man-mode
                     compilation-mode ert-results-mode)))
    (setcar modes 'mutated)
    (should (eq (car (romacs-evil-views-emacs-state-modes)) 'help-mode)))
  (romacs-evil-views-tests--in-vim
    (with-temp-buffer
      (help-mode)
      (should (eq evil-state 'emacs))
      (should (eq (key-binding "j") 'next-line))
      (should (eq (key-binding "G") 'end-of-buffer))
      (should (eq (key-binding "g") 'revert-buffer))
      (should (eq (key-binding "l") 'help-go-back))
      (should (eq (key-binding (kbd "SPC f f")) 'find-file)))
    (with-temp-buffer
      (apropos-mode)
      (should (eq evil-state 'emacs))
      (should (eq (key-binding "j") 'next-line))
      (should (eq (key-binding "G") 'end-of-buffer))
      (should (eq (key-binding "g") 'revert-buffer)))
    (with-temp-buffer
      (Info-mode)
      (should (eq evil-state 'emacs))
      (should (eq (key-binding "j") 'next-line))
      (should (eq (key-binding "k") 'previous-line))
      (should (eq (key-binding "g") 'Info-goto-node))
      (should (eq (key-binding "G") 'Info-goto-node-web))
      (should (eq (key-binding "l") 'Info-history-back))
      (should (eq (key-binding (kbd "SPC f f")) 'find-file)))
    (with-temp-buffer
      (Man-mode)
      (should (eq evil-state 'emacs))
      (should (eq (key-binding "j") 'next-line))
      (should (eq (key-binding "K") 'Man-kill))
      (should (eq (key-binding "G") 'end-of-buffer))
      (should (eq (key-binding "g") 'Man-goto-section)))))

(ert-deftest romacs-evil-views-compilation-grep-and-ert ()
  "Compilation, Grep and ERT views gain j/k, G and leader in Emacs state."
  (romacs-evil-views-tests--in-vim
    (dolist (mode '(compilation-mode grep-mode))
      (with-temp-buffer
        (funcall mode)
        (should (eq evil-state 'emacs))
        (should (eq (key-binding "j") 'next-line))
        (should (eq (key-binding "G") 'end-of-buffer))
        (should (eq (key-binding "g") 'recompile))
        (should (eq (key-binding "n") 'next-error-no-select))
        (should (eq (key-binding (kbd "SPC f f")) 'find-file))))
    (with-temp-buffer
      (ert-results-mode)
      (should (eq evil-state 'emacs))
      (should (eq (key-binding "j") 'next-line))
      (should (eq (key-binding "J") 'ert-results-jump-between-summary-and-result))
      (should (eq (key-binding "G") 'end-of-buffer)))))

(ert-deftest romacs-evil-views-real-motions-move-point ()
  "Executing j, k, G and gg actually moves point in read-only views."
  (romacs-evil-views-tests--in-vim
    (with-temp-buffer
      (insert "one\ntwo\nthree\n")
      (goto-char (point-min))
      (messages-buffer-mode)
      (call-interactively (key-binding "j"))
      (should (= (line-number-at-pos) 2))
      (call-interactively (key-binding "k"))
      (should (= (line-number-at-pos) 1))
      (call-interactively (key-binding "G"))
      (should (eobp))
      (call-interactively (key-binding "gg"))
      (should (bobp)))))

(ert-deftest romacs-evil-views-occur-ibuffer-xref-and-lists ()
  "Occur, Ibuffer, Xref, lists, and Messages gain curated Vim navigation."
  (romacs-evil-views-tests--in-vim
    (with-temp-buffer
      (occur-mode)
      (should (eq (key-binding "j") 'next-line))
      (should (eq (key-binding "G") 'end-of-buffer))
      (should (eq (key-binding "g") 'revert-buffer))
      (should (eq (key-binding "n") 'next-error-no-select)))
    (with-temp-buffer
      (ibuffer-mode)
      (should (eq (key-binding "j") 'ibuffer-forward-line))
      (should (eq (key-binding "k") 'ibuffer-backward-line))
      (should (eq (key-binding "J") 'ibuffer-jump-to-buffer))
      (should (eq (key-binding "K") 'ibuffer-do-kill-lines))
      (should (eq (key-binding "G") 'end-of-buffer))
      (should (eq (key-binding "g") 'ibuffer-update))
      (should (eq (key-binding "x") 'ibuffer-do-kill-on-deletion-marks)))
    (with-temp-buffer
      (xref--xref-buffer-mode)
      (should (eq (key-binding "j") 'xref-next-line-no-show))
      (should (eq (key-binding "k") 'xref-prev-line-no-show))
      (should (eq (key-binding "G") 'end-of-buffer))
      (should (eq (key-binding "n") 'xref-next-line)))
    (with-temp-buffer
      (romacs-term-attention-mode)
      (should (eq (key-binding "j") 'romacs-list-next))
      (should (eq (key-binding "K") 'romacs-term-attention-kill))
      (should (eq (key-binding "G") 'end-of-buffer)))
    (dolist (mode '(process-menu-mode proced-mode bookmark-bmenu-mode
                    package-menu-mode romacs-services-mode))
      (with-temp-buffer
        (funcall mode)
        (should romacs-evil-views--active)
        (should (eq (key-binding "G") 'end-of-buffer))
        (should (eq (key-binding (kbd "SPC f f")) 'find-file))))
    (with-temp-buffer
      (messages-buffer-mode)
      (should (eq (key-binding "j") 'next-line))
      (should (eq (key-binding "gg") 'beginning-of-buffer))
      (should (eq (key-binding "G") 'end-of-buffer)))))

(ert-deftest romacs-evil-views-excluded-surfaces-never-activate ()
  "Transcripts, composers, prompts, terminals, editable and Gnosis stay untouched."
  (romacs-evil-views-tests--in-vim
    (dolist (mode '(romacs-agent-log-mode romacs-agent-history-mode
                    romacs-agent-composer-mode romacs-agent-ask-mode
                    romacs-input-mode romacs-term-mode
                    gnosis-mode gnosis-study-mode gnosis-library-ui-mode
                    diff-mode text-mode fundamental-mode))
      (with-temp-buffer
        (funcall mode)
        (romacs-evil-views-tests--ensure-emacs-state)
        (should-not romacs-evil-views--active)
        (should-not (assq 'romacs-evil-views--active minor-mode-overriding-map-alist))))
    (let ((landing (generate-new-buffer "*Romacs*")))
      (unwind-protect
          (with-current-buffer landing
            (special-mode)
            (should-not romacs-evil-views--active))
        (kill-buffer landing)))))

(ert-deftest romacs-evil-views-edit-and-read-only-transitions ()
  "Entering editable modes or toggling read-only clears keys without leaks."
  (romacs-evil-views-tests--in-vim
    (with-temp-buffer
      (occur-mode)
      (should romacs-evil-views--active)
      (occur-edit-mode)
      (should-not romacs-evil-views--active)
      (should (eq (key-binding "j") 'self-insert-command))
      (should (eq (key-binding (kbd "SPC")) 'self-insert-command))
      (occur-cease-edit)
      (should romacs-evil-views--active)
      (should (eq (key-binding "j") 'next-line)))
    (with-temp-buffer
      (grep-mode)
      (should (eq evil-state 'emacs))
      (should romacs-evil-views--active)
      (grep-change-to-grep-edit-mode)
      (should-not romacs-evil-views--active)
      (should-not (assq 'romacs-evil-views--active minor-mode-overriding-map-alist)))
    (with-temp-buffer
      (xref--xref-buffer-mode)
      (should romacs-evil-views--active)
      (xref-change-to-xref-edit-mode)
      (should-not romacs-evil-views--active)
      (should-not (assq 'romacs-evil-views--active minor-mode-overriding-map-alist)))
    (with-temp-buffer
      (vc-change-mode)
      (should romacs-evil-views--active)
      (read-only-mode -1)
      (should-not romacs-evil-views--active)
      (should (eq (key-binding "k") 'vc-change-revert))
      (read-only-mode 1)
      (should romacs-evil-views--active)
      (should (eq (key-binding "x") 'vc-change-revert)))))

(ert-deftest romacs-evil-views-mode-switch-updates-overlay ()
  "Switching directly between views replaces displaced keys cleanly."
  (romacs-evil-views-tests--in-vim
    (with-temp-buffer
      (vc-status-mode)
      (should (eq (key-binding "x") 'vc-status-discard))
      (vc-change-mode)
      (should (eq (key-binding "x") 'vc-change-revert))
      (romacs-mail-search-mode)
      (should (eq (key-binding "x") 'quit-window))
      (should (eq (key-binding "J") 'romacs-mail-jump))
      (should (eq (key-binding "G") 'romacs-mail-sync))
      (fundamental-mode)
      (should-not romacs-evil-views--active)
      (should-not (assq 'romacs-evil-views--active minor-mode-overriding-map-alist)))))

(ert-deftest romacs-evil-views-teardown-restores-native-keys ()
  "Disabling restores every binding, in old and new buffers alike."
  (romacs-evil-views-tests--with (dired status)
    (let* ((mail (generate-new-buffer " *evil-views-mail*"))
           (buffers (list dired status mail)))
      (unwind-protect
          (progn
            (with-current-buffer mail (romacs-mail-search-mode))
            (let ((before (mapcar (lambda (buffer)
                                    (with-current-buffer buffer
                                      (romacs-evil-views-tests--bindings)))
                                  buffers)))
              (romacs-set-editing-style 'vim)
              (romacs-set-editing-style 'emacs)
              (should-not (memq #'romacs-evil-views--enter after-change-major-mode-hook))
              (should-not (memq #'romacs-evil-views--enter read-only-mode-hook))
              (should-not (memq #'romacs-evil-views--enter evil-emacs-state-entry-hook))
              (should-not (memq #'romacs-evil-views--leave evil-emacs-state-exit-hook))
              (should (equal before
                             (mapcar (lambda (buffer)
                                       (with-current-buffer buffer
                                         (should-not romacs-evil-views--active)
                                         (should-not (assq 'romacs-evil-views--active
                                                           minor-mode-overriding-map-alist))
                                         (romacs-evil-views-tests--bindings)))
                                     buffers)))
              (with-current-buffer status
                (vc-status-mode)
                (should-not romacs-evil-views--active)
                (should (eq (key-binding "k") 'vc-status-discard)))))
        (when (buffer-live-p mail) (kill-buffer mail))))))

(ert-deftest romacs-evil-views-future-buffers-and-other-modes ()
  "Views made later get the layer; other buffers never do."
  (romacs-evil-views-tests--with (_dired status)
    (romacs-set-editing-style 'vim)
    (with-current-buffer status
      (vc-status-mode)
      (should romacs-evil-views--active)
      (should (eq (key-binding "k") 'previous-line))
      (fundamental-mode)
      (should-not romacs-evil-views--active)
      (should (eq (key-binding "j") 'evil-next-line)))
    (with-temp-buffer
      (text-mode)
      (evil-insert-state)
      (should-not romacs-evil-views--active)
      (should (eq (key-binding (kbd "SPC")) 'self-insert-command)))))

(ert-deftest romacs-evil-views-wdired-types-then-returns ()
  "WDired types j, k and SPC; returning to Dired brings the layer back."
  (romacs-evil-views-tests--with (dired _status)
    (with-current-buffer dired
      (wdired-change-to-wdired-mode)
      (let ((native (romacs-evil-views-tests--bindings)))
        (wdired-change-to-dired-mode)
        (romacs-set-editing-style 'vim)
        (wdired-change-to-wdired-mode)
        (should-not romacs-evil-views--active)
        (should (eq (key-binding "j") 'wdired--self-insert))
        (should (equal (romacs-evil-views-tests--bindings) native)))
      (wdired-change-to-dired-mode)
      (should romacs-evil-views--active)
      (should (eq (key-binding "j") 'dired-next-line)))))

(ert-deftest romacs-evil-views-follow-state-changes ()
  "Leaving and re-entering Evil Emacs state toggles view navigation."
  (romacs-evil-views-tests--with (dired status)
    (romacs-set-editing-style 'hybrid)
    (dolist (buffer (list dired status))
      (with-current-buffer buffer
        (should (eq evil-state 'emacs))
        (should (eq (key-binding " ff") 'find-file))
        (evil-insert-state)
        (should-not romacs-evil-views--active)
        (evil-emacs-state)
        (should romacs-evil-views--active)
        (should (memq (key-binding "j") '(next-line dired-next-line)))))))

(ert-deftest romacs-evil-views-menus-follow-the-view ()
  "Mode menus compose the active view keys over native bindings."
  (romacs-evil-views-tests--with (dired status)
    (romacs-set-editing-style 'vim)
    (let (shown)
      (cl-letf (((symbol-function 'keymap-popup) (lambda (map) (setq shown map))))
        (with-current-buffer status
          (call-interactively (key-binding "h"))
          (should (eq (keymap-lookup shown "k") 'previous-line))
          (should (eq (keymap-lookup shown "x") 'vc-status-discard)))
        (with-current-buffer dired
          (setq shown nil)
          (call-interactively (key-binding " m"))
          (should (keymapp shown))
          (should (eq (keymap-lookup shown "j") 'dired-next-line))
          (should (eq (keymap-lookup shown "k") 'dired-previous-line))
          (should (eq (keymap-lookup shown "C-x C-q") 'dired-toggle-read-only)))))))

(ert-deftest romacs-evil-views-existing-evil ()
  "Switching styles preserves pre-existing Evil states outside owned views."
  (require 'evil)
  (unwind-protect
      (progn
        (evil-mode 1)
        (romacs-evil-views-tests--with (dired status)
          (with-current-buffer dired (evil-motion-state))
          (with-current-buffer status
            (should (eq evil-state 'normal))
            (romacs-set-editing-style 'vim)
            (should (eq evil-state 'emacs))
            (should (eq (key-binding "x") 'vc-status-discard))
            (should (eq (buffer-local-value 'evil-state dired) 'motion))
            (romacs-set-editing-style 'emacs)
            (should (eq evil-state 'normal))
            (romacs-set-editing-style 'hybrid)
            (should (eq (key-binding "x") 'vc-status-discard))
            (evil-motion-state)
            (evil-emacs-state)
            (romacs-set-editing-style 'emacs)
            (should (eq evil-state 'emacs))
            (should (eq evil-previous-state 'motion)))))
    (evil-mode -1)))

;;; romacs-evil-views-tests.el ends here
