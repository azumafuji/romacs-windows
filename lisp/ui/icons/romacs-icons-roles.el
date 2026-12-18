;;; romacs-icons-roles.el --- Icons by role and display settings  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; An icon is a character of Romacs Icons (RomacsIcons.ttf, which
;; crates/romacs-icon-font builds from Symbols Nerd Font, assets/icons):
;; a glyph at its Nerd Fonts codepoint in a Private Use Area, under its
;; Nerd Fonts name (`romacs-icons-glyph', `romacs-icons-glyph-names').
;; The GUI host makes the font a Fontconfig application font at startup,
;; and the layout draws every Private Use character from it first, in
;; one column, so an icon is text in any face: `format-mode-line'
;; returns it, the glyph atlas caches it.
;;
;; Require this library for `romacs-icon' without loading the file and
;; major mode tables.  With the font absent, `romacs-icons-mode' off or
;; `romacs-icons-source' set to `text', a role falls back to its Unicode
;; symbol.  `romacs-icons-ascii' selects its ASCII character instead.
;; A role with no fallback shows nothing.  See divergence VM2-MODE-LINE.

;;; Code:

(defgroup romacs-icons nil
  "Romacs's icons."
  :group 'faces
  :prefix "romacs-icons-")

(require 'romacs-icons-faces
         (and load-file-name
              (expand-file-name "romacs-icons-faces" (file-name-directory load-file-name))))

;;;; The switch

(defvar romacs-icons-refresh-hook nil
  "Run when where icons show changes: `romacs-icons-mode' toggled,
`romacs-icons-surfaces' set.")

(define-minor-mode romacs-icons-mode
  "Show icons: beside files, buffers and modes, in the mode line, in
completion.  Off, no icon shows anywhere; `romacs-icons-surfaces' turns
off one place's."
  :global t
  :init-value t
  (run-hooks 'romacs-icons-refresh-hook))

(defcustom romacs-icons-surfaces '(dired ibuffer completion vc)
  "The places icons show in while `romacs-icons-mode' is on: `dired',
beside each file; `ibuffer', beside each buffer; `completion', beside
files, buffers and modes as completion offers them; `vc', in the views of
version control (change views, branches, worktrees)."
  :type '(set (const dired) (const ibuffer) (const completion) (const vc))
  :set (lambda (symbol value)
         (set-default symbol value)
         (run-hooks 'romacs-icons-refresh-hook)))

(defcustom romacs-icons-source 'romacs
  "Where icons come from: `romacs', Romacs Icons where the font is there,
else each role's Unicode symbol; `text', always the symbol."
  :type '(choice (const romacs) (const text))
  :set (lambda (symbol value)
         (set-default symbol value)
         (run-hooks 'romacs-icons-refresh-hook)))

(defcustom romacs-icons-ascii nil
  "Non-nil to show each icon as its ASCII character, or nothing."
  :type 'boolean
  :set (lambda (symbol value)
         (set-default symbol value)
         (run-hooks 'romacs-icons-refresh-hook)))

(defvar romacs-icons--font 'unknown
  "Whether Romacs Icons is there, once a graphic display answered.")

(defun romacs-icons-font-p ()
  "Whether Romacs Icons can draw icons here."
  (when (eq romacs-icons--font 'unknown)
    (when (display-graphic-p)
      (setq romacs-icons--font (and (find-font (font-spec :family "Romacs Icons")) t))))
  (eq romacs-icons--font t))

(defun romacs-icons-p (&optional surface)
  "Whether icons show, as glyphs of Romacs Icons: `romacs-icons-mode' on,
the font there and wanted; with SURFACE, in that place of
`romacs-icons-surfaces' too."
  (and romacs-icons-mode (eq romacs-icons-source 'romacs) (not romacs-icons-ascii)
       (or (null surface) (memq surface romacs-icons-surfaces))
       (romacs-icons-font-p)))

;;;; Roles

(defvar romacs-icons-alist nil
  "Each role's icon as the pane headers read it: (NAME CODEPOINT TEXT ASCII),
`romacs-icons-roles' with each glyph as its codepoint
\(crates/romacs-vm/src/pane_header/).")

(defun romacs-icons--codepoint (glyph)
  "GLYPH's codepoint: GLYPH a character, or a glyph's Nerd Fonts name; nil
for a name Romacs Icons lacks."
  (if (characterp glyph) glyph (romacs-icons-glyph glyph)))

(defcustom romacs-icons-roles
  '((modified "nf-md-content_save_edit" "●" "*") (saved "nf-md-content_save_outline" "○" "-")
    (read-only "nf-md-lock" "⊘" "%") (remote "nf-md-earth" "⊕" "@")
    (narrow "nf-md-unfold_less_horizontal" "⧖" "N") (branch "nf-dev-git_branch" "⎇" "~")
    (tag "nf-md-tag_outline" "⌗" "#") (commit "nf-oct-git_commit" "●" "o") (error "nf-md-alert_circle_outline" "✖" "!")
    (warning "nf-md-alert_outline" "⚠" "!") (note "nf-md-information_outline" "ⓘ" "i")
    (check "nf-md-check_circle_outline" "✔" "+") (lsp "nf-oct-rocket" "⇄" "L")
    (process "nf-oct-gear" "⚙" "&") (agent "nf-md-robot" "◉" "A")
    (record "nf-md-record_rec" "⏺" "R") (overwrite "nf-md-pencil_box_outline" "⌧" "O")
    (search "nf-md-magnify" "⌕" "/") (region "nf-md-selection" "▭" "=")
    (keyboard "nf-md-keyboard_outline" "⌨" "K") (clock "nf-md-clock_outline" "◷" "T")
    (missing "nf-md-cancel" "⊘" "!") (vc-edited "nf-dev-git_compare" "±" "*")
    (vc-conflict "nf-oct-alert" "⚠" "!") (worktree "nf-oct-file_directory_fill" "▣" "W") (vc-untracked "nf-md-file_plus_outline" "+" "+")
    (vc-branch "nf-oct-git_branch" "⎇" "~") (vc-agent "nf-oct-sparkle_fill" "✦" "A")
    (vc-modified "nf-oct-dot_fill" "●" "*") (vc-ahead "nf-oct-arrow_up" "+" "+")
    (vc-behind "nf-oct-arrow_down" "-" "-")
    (vc-settled "nf-oct-check_circle" "≡" "=")
    (vc-stash "nf-md-archive_outline" "≡" "$") (vc-push "nf-md-tray_arrow_up" "↑" "^")
    (vc-pull "nf-md-tray_arrow_down" "↓" "v")
    (mail-inbox "nf-md-inbox_outline" "▣" "I") (mail-unread "nf-cod-circle_filled" "●" "*")
    (mail-flag "nf-md-flag" "⚑" "F") (mail-attach "nf-fa-paperclip" "‡" "@")
    (mail-replied "nf-md-reply" "↩" "R")
    (mail-spam "nf-md-alert_octagon_outline" "⊘" "!") (mail-sent "nf-md-send_outline" "→" ">")
    (mail-draft "nf-md-file_edit_outline" "✎" "D") (mail-today "nf-md-calendar_today" "◷" "T")
    (mail-all "nf-md-tray_full" "▤" "*") (mail-encrypted "nf-md-lock_outline" "⊘" "E")
    (mail-signed "nf-md-shield_check_outline" "✔" "S")
    ;; Modes', which show nothing without the font.
    (lisp "nf-custom-emacs" nil nil) (rust "nf-dev-rust" nil nil) (c "nf-custom-c" nil nil)
    (python "nf-dev-python" nil nil) (shell "nf-dev-terminal" nil nil)
    (text "nf-md-file_document_outline" nil nil) (org "nf-custom-orgmode" nil nil)
    (markdown "nf-oct-markdown" nil nil) (dired "nf-md-folder_outline" nil nil)
    (mail "nf-md-email_outline" nil nil) (chat "nf-md-chat" nil nil) (term "nf-md-console" nil nil)
    (web "nf-md-web" nil nil) (image "nf-md-image_outline" nil nil)
    (scratch "nf-md-note_text_outline" nil nil) (help "nf-md-help_circle_outline" nil nil)
    (default "nf-md-file_outline" nil nil) (javascript "nf-dev-javascript" nil nil)
    (typescript "nf-dev-typescript" nil nil) (go "nf-dev-go" nil nil) (java "nf-dev-java" nil nil)
    (nix "nf-dev-nixos" nil nil) (haskell "nf-dev-haskell" nil nil) (json "nf-md-code_json" nil nil)
    (html "nf-dev-html5" nil nil) (css "nf-dev-css3" nil nil) (lua "nf-dev-lua" nil nil)
    (conf "nf-md-cog_outline" nil nil) (data "nf-md-code_braces" nil nil)
    (calendar "nf-md-calendar_outline" nil nil) (info "nf-md-book_open_outline" nil nil)
    (database "nf-md-database_outline" nil nil)
    (board "nf-md-view_dashboard_outline" nil nil) (compose "nf-md-pencil_outline" nil nil)
    (history "nf-md-history" nil nil) (limits "nf-md-gauge" nil nil)
    (document "nf-md-book_open_page_variant" nil nil) (pass "nf-md-shield_key_outline" nil nil)
    (model "nf-md-cube_outline" nil nil) (shader "nf-fa-paint_brush" nil nil)
    (live "nf-fa-bolt" nil nil) (gnosis "nf-md-brain" nil nil)
    (study "nf-md-cards_outline" nil nil)
    ;; Romacs's own R, for a buffer no mode icon names.
    (romacs #xFE038 nil nil))
  "Each role's icon: (NAME GLYPH TEXT ASCII), GLYPH a glyph's Nerd Fonts
name in Romacs Icons (`romacs-icons-insert' lists them) or a character,
TEXT the Unicode symbol shown without that font and ASCII the character
shown with `romacs-icons-ascii'; a mode's icon has neither and shows
nothing without the font.  Set it with `setopt'."
  :type '(repeat (list symbol (choice string character)
                       (choice (const nil) string) (choice (const nil) string)))
  :set (lambda (symbol roles)
         (set-default symbol roles)
         (setq romacs-icons-alist
               (mapcar (lambda (role) (cons (car role) (cons (romacs-icons--codepoint (nth 1 role)) (nthcdr 2 role))))
                       roles))))

(defun romacs-icon (name &optional face)
  "The icon of role NAME (`romacs-icons-roles') as a string in FACE, or nil
where it has none here."
  (when-let* ((entry (assq name romacs-icons-alist))
              (text (cond (romacs-icons-ascii (nth 3 entry))
                          ((and (nth 1 entry) (romacs-icons-p)) (string (nth 1 entry)))
                          (t (nth 2 entry)))))
    (propertize text 'face (if face (list face 'romacs-icon) 'romacs-icon))))

;;;; Glyphs by name

(defun romacs-icons--affixate-glyphs (names)
  "NAMES of glyphs, each with its glyph before it."
  (mapcar (lambda (name) (list name (concat (string (romacs-icons-glyph name)) " ") "")) names))

(defun romacs-icons-insert (name)
  "Insert the glyph of Romacs Icons named NAME, read with completion over
every glyph's Nerd Fonts name."
  (interactive
   (let ((names (romacs-icons-glyph-names)))
     (list (completing-read "Icon: " (lambda (string predicate action)
                                       (if (eq action 'metadata)
                                           '(metadata (category . romacs-icon)
                                                      (affixation-function . romacs-icons--affixate-glyphs))
                                         (complete-with-action action names string predicate)))
                            nil t))))
  (insert (string (or (romacs-icons-glyph name) (user-error "No glyph named %s" name)))))

(provide 'romacs-icons-roles)
;;; romacs-icons-roles.el ends here
