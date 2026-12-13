;;; romacs-evil-views.el --- Modal navigation in native views  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Keep native single-key actions in curated read-only views by staying in
;; Evil's Emacs state and overlaying minimal Vim navigation (`j', `k',
;; the leader prefix, `G' where unbound, `gg' where `g' is unbound, and
;; `C-w' / `/' where the view does not bind them to native actions).
;;
;; Excluded surfaces: agent transcripts (`romacs-agent-log-mode',
;; `romacs-agent-history-mode'), composers, terminals (`romacs-term-mode'),
;; prompts (`romacs-input-mode', `romacs-agent-ask-mode'), the landing
;; screen, editable buffers (`wdired-mode', `occur-edit-mode',
;; `grep-edit-mode', `xref-edit-mode', `diff-mode', or any writable
;; buffer), and sensitive action surfaces such as Gnosis study buffers.
;;
;; Native `g' (refresh, revert, recompile, goto) is preserved wherever a
;; view binds it; `<' and `M-<' remain top-of-buffer motions.  Displaced
;; keys and their alternatives:
;; - Dired: `j' (`dired-goto-file') -> `J', `k' (`dired-do-kill-lines') -> `K'
;;   (`G' stays `dired-do-chgrp').
;; - Mail (`home', `search', `tree', `show'): `j' (`romacs-mail-jump') -> `J',
;;   `k' (`romacs-mail-tag-jump') -> `K' (`G' stays `romacs-mail-sync').
;; - VC: `vc-status-mode' `k' (`vc-status-discard') -> `x', `vc-change-mode'
;;   `k' (`vc-change-revert') -> `x', `vc-rebase-mode' `k' (`vc-rebase-drop')
;;   -> `x', `vc-annotate-mode' `j' (`vc-annotate-revision-at-line') -> `J'
;;   (`vc-dir-mode' keeps `G' for `vc-dir-ignore').
;; - Agent board / Term attention: `k' (`romacs-agent-board-stop',
;;   `romacs-term-attention-kill') -> `K'.
;; - Ibuffer: `j' (`ibuffer-jump-to-buffer') -> `J',
;;   `k' (`ibuffer-do-kill-lines') -> `K'.
;; - Man: `k' (`Man-kill') -> `K'.
;; - ERT results: `j' (`ert-results-jump-between-summary-and-result') -> `J'.
;; - Proced and Bookmark menu already expose `proced-send-signal' on `x',
;;   `bookmark-bmenu-this-window' on `RET'/`f', and `bookmark-bmenu-delete' on `d'.

;;; Code:

(require 'romacs-mode-menu)

(declare-function dired-goto-file "dired" (file))
(declare-function dired-do-kill-lines "dired-aux" (&optional arg fmt init-count))
(declare-function vc-status-discard "vc-status" ())
(declare-function vc-change-revert "vc-change" ())
(declare-function vc-rebase-drop "vc-rebase" ())
(declare-function vc-dir-next-line "vc-dir" (arg))
(declare-function vc-dir-previous-line "vc-dir" (arg))
(declare-function vc-annotate-revision-at-line "vc-annotate" ())
(declare-function romacs-mail-home-next "romacs-mail-home" ())
(declare-function romacs-mail-home-previous "romacs-mail-home" ())
(declare-function romacs-mail-jump "romacs-mail-commands" ())
(declare-function romacs-mail-tag-jump "romacs-mail-commands" ())
(declare-function romacs-agent-board-stop "romacs-agent-board" ())
(declare-function romacs-term-attention-kill "romacs-term-attention" ())
(declare-function ibuffer-forward-line "ibuffer" (&optional arg skip-group-names))
(declare-function ibuffer-backward-line "ibuffer" (&optional arg skip-group-names))
(declare-function ibuffer-jump-to-buffer "ibuf-ext" (name))
(declare-function ibuffer-do-kill-lines "ibuf-ext" ())
(declare-function xref-next-line-no-show "xref" ())
(declare-function xref-prev-line-no-show "xref" ())
(declare-function Man-kill "man" ())
(declare-function ert-results-jump-between-summary-and-result "ert" ())
(defvar evil-state)

(defvar-keymap romacs-evil-views-map
  :doc "Navigation in read-only views under a modal editing style.
Preserves native `g' and `G' bindings."
  "j" #'next-line
  "k" #'previous-line)

(defvar-keymap romacs-evil-views-bottom-map
  :doc "View navigation adding `G' for end-of-buffer where `G' is free."
  :parent romacs-evil-views-map
  "G" #'end-of-buffer)

(defvar-keymap romacs-evil-views-top-bottom-map
  :doc "View navigation adding `gg' and `G' where both `g' and `G' are free."
  :parent romacs-evil-views-bottom-map
  "g g" #'beginning-of-buffer)

(defvar-keymap romacs-evil-views-dired-map
  :doc "Keep displaced Dired actions on `J' and `K'; preserve `g' and `G'."
  :parent romacs-evil-views-map
  "J" #'dired-goto-file
  "K" #'dired-do-kill-lines)

(defvar-keymap romacs-evil-views-mail-map
  :doc "Mail search, tree and thread views with jump on `J' and tag menu on `K'.
Preserves `g' (refresh) and `G' (sync) and routes help popups through
`romacs-mode-menu'."
  :parent romacs-evil-views-map
  "J" #'romacs-mail-jump
  "K" #'romacs-mail-tag-jump
  "<remap> <romacs-mail-search-mode-map-popup>" #'romacs-mode-menu
  "<remap> <romacs-mail-search-help>" #'romacs-mode-menu
  "<remap> <romacs-mail-tree-mode-map-popup>" #'romacs-mode-menu
  "<remap> <romacs-mail-tree-help>" #'romacs-mode-menu
  "<remap> <romacs-mail-show-mode-map-popup>" #'romacs-mode-menu
  "<remap> <romacs-mail-show-help>" #'romacs-mode-menu)

(defvar-keymap romacs-evil-views-mail-home-map
  :doc "Mail home dashboard with item motion on `j'/`k' and saved search on `J'.
Preserves `g' (refresh) and `G' (sync) and routes help popups through
`romacs-mode-menu'."
  :parent romacs-evil-views-map
  "j" #'romacs-mail-home-next
  "k" #'romacs-mail-home-previous
  "J" #'romacs-mail-jump
  "<remap> <romacs-mail-home-mode-map-popup>" #'romacs-mode-menu
  "<remap> <romacs-mail-home-help>" #'romacs-mode-menu)

(defvar-keymap romacs-evil-views-status-map
  :doc "Navigation in VC status with Discard moved from `k' to `x'."
  :parent romacs-evil-views-bottom-map
  "<remap> <vc-status-mode-map-popup>" #'romacs-mode-menu
  "x" #'vc-status-discard)

(defvar-keymap romacs-evil-views-change-map
  :doc "Navigation in VC change views with Revert moved from `k' to `x'."
  :parent romacs-evil-views-bottom-map
  "x" #'vc-change-revert)

(defvar-keymap romacs-evil-views-rebase-map
  :doc "Navigation in VC rebase plans with Drop moved from `k' to `x'."
  :parent romacs-evil-views-bottom-map
  "x" #'vc-rebase-drop)

(defvar-keymap romacs-evil-views-vc-dir-map
  :doc "Navigation in VC dir using item line motions; preserves `G' (ignore)."
  :parent romacs-evil-views-map
  "j" #'vc-dir-next-line
  "k" #'vc-dir-previous-line)

(defvar-keymap romacs-evil-views-annotate-map
  :doc "Navigation in VC annotate with revision jump moved from `j' to `J'."
  :parent romacs-evil-views-bottom-map
  "J" #'vc-annotate-revision-at-line)

(defvar-keymap romacs-evil-views-agent-board-map
  :doc "Navigation in the agent board with Stop moved from `k' to `K'."
  :parent romacs-evil-views-bottom-map
  "K" #'romacs-agent-board-stop)

(defvar-keymap romacs-evil-views-term-attention-map
  :doc "Navigation in terminal attention list with Kill moved from `k' to `K'."
  :parent romacs-evil-views-bottom-map
  "K" #'romacs-term-attention-kill)

(defvar-keymap romacs-evil-views-ibuffer-map
  :doc "Navigation in Ibuffer with item motions and displaced `j'/`k' on `J'/`K'."
  :parent romacs-evil-views-bottom-map
  "j" #'ibuffer-forward-line
  "k" #'ibuffer-backward-line
  "J" #'ibuffer-jump-to-buffer
  "K" #'ibuffer-do-kill-lines)

(defvar-keymap romacs-evil-views-xref-map
  :doc "Navigation in Xref lists using item motions without auto-preview."
  :parent romacs-evil-views-bottom-map
  "j" #'xref-next-line-no-show
  "k" #'xref-prev-line-no-show)

(defvar-keymap romacs-evil-views-man-map
  :doc "Navigation in Man pages with Kill moved from `k' to `K'."
  :parent romacs-evil-views-bottom-map
  "K" #'Man-kill)

(defvar-keymap romacs-evil-views-ert-map
  :doc "Navigation in ERT results with summary jump moved from `j' to `J'."
  :parent romacs-evil-views-bottom-map
  "J" #'ert-results-jump-between-summary-and-result)

(defvar romacs-evil-view-maps
  '((occur-edit-mode . nil)
    (vc-status-mode . romacs-evil-views-status-map)
    (vc-change-mode . romacs-evil-views-change-map)
    (vc-change-files-mode . romacs-evil-views-bottom-map)
    (vc-commit-mode . romacs-evil-views-bottom-map)
    (vc-log-graph-mode . romacs-evil-views-bottom-map)
    (vc-reflog-mode . romacs-evil-views-bottom-map)
    (vc-review-mode . romacs-evil-views-bottom-map)
    (vc-rebase-mode . romacs-evil-views-rebase-map)
    (vc-dir-mode . romacs-evil-views-vc-dir-map)
    (vc-annotate-mode . romacs-evil-views-annotate-map)
    (log-view-mode . romacs-evil-views-bottom-map)
    (romacs-mail-home-mode . romacs-evil-views-mail-home-map)
    (romacs-mail-search-mode . romacs-evil-views-mail-map)
    (romacs-mail-tree-mode . romacs-evil-views-mail-map)
    (romacs-mail-show-mode . romacs-evil-views-mail-map)
    (romacs-agent-board-mode . romacs-evil-views-agent-board-map)
    (romacs-agent-limits-mode . romacs-evil-views-bottom-map)
    (dired-mode . romacs-evil-views-dired-map)
    (help-mode . romacs-evil-views-bottom-map)
    (apropos-mode . romacs-evil-views-bottom-map)
    (Info-mode . romacs-evil-views-map)
    (Man-mode . romacs-evil-views-man-map)
    (occur-mode . romacs-evil-views-bottom-map)
    (compilation-mode . romacs-evil-views-bottom-map)
    (ibuffer-mode . romacs-evil-views-ibuffer-map)
    (xref--xref-buffer-mode . romacs-evil-views-xref-map)
    (process-menu-mode . romacs-evil-views-bottom-map)
    (proced-mode . romacs-evil-views-bottom-map)
    (bookmark-bmenu-mode . romacs-evil-views-bottom-map)
    (package-menu-mode . romacs-evil-views-bottom-map)
    (ert-results-mode . romacs-evil-views-ert-map)
    (romacs-services-mode . romacs-evil-views-bottom-map)
    (romacs-term-attention-mode . romacs-evil-views-term-attention-map)
    (messages-buffer-mode . romacs-evil-views-top-bottom-map))
  "Alist pairing view modes with navigation keymap variables.
The first matching mode or ancestor wins in Evil's Emacs state for
read-only buffers.  A nil keymap explicitly excludes a derived mode.")

(defconst romacs-evil-views--emacs-state-modes
  '(help-mode apropos-mode Info-mode Man-mode compilation-mode ert-results-mode)
  "Curated view modes Evil defaults to motion state instead of Emacs state.
`compilation-mode' also covers `grep-mode' and other derived compilation views.")

(defun romacs-evil-views-emacs-state-modes ()
  "Return curated view modes that need explicit Emacs state activation.
Evil places these modes in `evil-motion-state-modes', which takes
precedence over `evil-emacs-state-modes' and `special-mode'."
  (copy-sequence romacs-evil-views--emacs-state-modes))

(defvar-local romacs-evil-views--active nil)

(defun romacs-evil-views--free-key-p (key)
  "Return non-nil when KEY has no substantive local or minor-mode binding."
  (let ((romacs-evil-views--active nil)
        (ignored '(nil undefined self-insert-command)))
    (and (memq (local-key-binding key) ignored)
         (not (seq-some (lambda (pair) (not (memq (cdr pair) ignored)))
                        (minor-mode-key-binding key))))))

(defun romacs-evil-views--fallback-map (menu)
  "Yield to bindings added after entering a view.
For MENU resolve the bindings now, since a filtered nil entry in a
composed popup map would hide the underlying native command."
  (let ((map (make-sparse-keymap)))
    (pcase-dolist (`(,key . ,command) '(("\C-w" . evil-window-map) ("/" . isearch-forward)))
      (if menu
          (when (romacs-evil-views--free-key-p key) (define-key map key command))
        (define-key map key
                    `(menu-item "" ,command :filter
                                ,(lambda (binding)
                                   (and (romacs-evil-views--free-key-p key) binding))))))
    map))

(defun romacs-evil-views--lookup (&optional menu)
  "Return the current read-only view's navigation map, resolving keys for MENU."
  (when (and (eq (bound-and-true-p evil-state) 'emacs)
             buffer-read-only)
    (when-let* ((entry (seq-find (lambda (item) (derived-mode-p (car item)))
                                 romacs-evil-view-maps))
                (sym (cdr entry)))
      (make-composed-keymap (list (symbol-value sym) (romacs-evil-views--fallback-map menu))))))

(defun romacs-evil-views--enter ()
  "Enable or update view navigation in Evil's Emacs state, or leave it."
  (if-let* ((map (romacs-evil-views--lookup)))
      (progn
        (setq-local romacs-evil-views--active t)
        (setf (alist-get 'romacs-evil-views--active minor-mode-overriding-map-alist) map))
    (romacs-evil-views--leave)))

(defun romacs-evil-views--leave ()
  "Restore native keys on leaving the view or changing state."
  (when romacs-evil-views--active
    (setq romacs-evil-views--active nil)
    (setf (alist-get 'romacs-evil-views--active minor-mode-overriding-map-alist nil t) nil)))

(defun romacs-evil-views--menu ()
  "Resolve an annotated mode menu through this view's navigation keys."
  (when-let* ((map (romacs-evil-views--lookup t)))
    (romacs-mode-menu-major-keymap map)))

(defun romacs-evil-views-enable (prefix)
  "Use PREFIX and modal view keys in current and future views."
  (set-keymap-parent romacs-evil-views-map prefix)
  (romacs-mode-menu-register 'romacs-evil-views--active #'romacs-evil-views--menu)
  (add-hook 'after-change-major-mode-hook #'romacs-evil-views--enter 90)
  (add-hook 'read-only-mode-hook #'romacs-evil-views--enter)
  (add-hook 'evil-emacs-state-entry-hook #'romacs-evil-views--enter)
  (add-hook 'evil-emacs-state-exit-hook #'romacs-evil-views--leave)
  (dolist (buffer (buffer-list))
    (with-current-buffer buffer (romacs-evil-views--enter))))

(defun romacs-evil-views-disable ()
  "Remove the modal view keys from current and future views."
  (remove-hook 'after-change-major-mode-hook #'romacs-evil-views--enter)
  (remove-hook 'read-only-mode-hook #'romacs-evil-views--enter)
  (remove-hook 'evil-emacs-state-entry-hook #'romacs-evil-views--enter)
  (remove-hook 'evil-emacs-state-exit-hook #'romacs-evil-views--leave)
  (dolist (buffer (buffer-list))
    (with-current-buffer buffer (romacs-evil-views--leave))))

(provide 'romacs-evil-views)
;;; romacs-evil-views.el ends here
