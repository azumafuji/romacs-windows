;;; romacs-org-modern-tests.el --- org-modern in every Org buffer  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; `romacs-org-modern-mode' turns the bundled `org-modern-mode' on in Org
;; buffers and styles agendas, and off again only where it turned it on.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'romacs-org-modern)
;; Org's hooks and agenda options are special variables the tests bind.
(require 'org)
(require 'org-agenda)
(require 'org-colview)
(require 'org-modern)

(defmacro romacs-org-modern-tests--with-mode (on &rest body)
  "Run BODY with `romacs-org-modern-mode' ON, restoring its state after."
  (declare (indent 1))
  `(let ((was romacs-org-modern-mode))
     (unwind-protect
         (progn (romacs-org-modern-mode (if ,on 1 -1)) ,@body)
       (romacs-org-modern-mode (if was 1 -1)))))

(defmacro romacs-org-modern-tests--in-org (&rest body)
  "Run BODY in a temporary Org buffer holding a small showcase."
  (declare (indent 0))
  `(with-temp-buffer
     (insert "#+title: Showcase\n* TODO [#A] Heading [1/2] :tag:\n"
             "- [X] done\n- [-] partial\n- [ ] open\n"
             "| a | b |\n|---+---|\n| 1 | 2 |\n"
             "#+begin_src emacs-lisp\n(+ 1 2)\n#+end_src\n"
             "<2026-12-08 Tue 09:30> [[https://orgmode.org][link]]\n")
     (org-mode)
     ,@body))

(defun romacs-org-modern-tests--styled-todo-p (text)
  "Whether the TODO keyword starting TEXT shows through org-modern's display."
  (save-excursion
    (goto-char (point-min))
    (and (search-forward text nil t)
         (get-text-property (match-beginning 0) 'display)
         t)))

(ert-deftest romacs-org-modern-mode-sets-its-own-hooks ()
  "The mode puts its own functions on Org's hooks, and takes them off again."
  (romacs-org-modern-tests--with-mode t
    (should (memq #'romacs-org-modern--maybe-enable (default-value 'org-mode-hook)))
    (should (memq #'romacs-org-modern--maybe-enable-agenda (default-value 'org-agenda-finalize-hook))))
  (romacs-org-modern-tests--with-mode nil
    (should-not (memq #'romacs-org-modern--maybe-enable (default-value 'org-mode-hook)))
    (should-not (memq #'romacs-org-modern--maybe-enable-agenda (default-value 'org-agenda-finalize-hook)))))

(ert-deftest romacs-org-modern-mode-styles-an-org-buffer ()
  "An Org buffer opened while the mode is on has `org-modern-mode', and
its fontification puts org-modern's display properties on the text."
  (romacs-org-modern-tests--with-mode t
    (romacs-org-modern-tests--in-org
      (should (bound-and-true-p org-modern-mode))
      (should romacs-org-modern--owned)
      (font-lock-ensure)
      (goto-char (point-min))
      (search-forward "[-]")
      (should (get-text-property (match-beginning 0) 'display))
      (goto-char (point-min))
      (search-forward "#+title")
      (should (eq (get-text-property (match-beginning 0) 'invisible) 'org-modern)))))

(ert-deftest romacs-org-modern-draws-the-kits-chips-boxes-and-rules ()
  "Tags are the kit's soft pills, a checkbox stands in for its bullet, and a
rule is the kit's hairline."
  (should (eq (face-attribute 'org-modern-tag :inherit) 'romacs-ui-pill-muted))
  (should (eq (face-attribute 'org-modern-horizontal-rule :inherit) 'romacs-ui-rule))
  (romacs-org-modern-tests--with-mode t
    (romacs-org-modern-tests--in-org
      (goto-char (point-max))
      (insert "- plain\n-----\n* [ ] headline box\n")
      (font-lock-ensure)
      (goto-char (point-min))
      (search-forward "- [ ] open")
      (should (equal (get-text-property (match-beginning 0) 'display) ""))
      (should (eq (get-text-property (match-beginning 0) 'display)
                  (get-text-property (1+ (match-beginning 0)) 'display)))
      (should (equal (get-text-property (+ (match-beginning 0) 2) 'display) "□"))
      (search-forward "- plain")
      (should (equal (get-text-property (match-beginning 0) 'display) "–"))
      (search-forward "-----")
      (should (equal (get-text-property (match-beginning 0) 'display) '(space :width text :rule hairline)))
      (search-forward "* [ ] headline")
      (should-not (equal (get-text-property (match-beginning 0) 'display) "")))))

(ert-deftest romacs-org-modern-colours-boxes-folds-alike-and-hides-the-title-keyword ()
  "A checked box is in the kit's success colour, an open one in the
text's own; Romacs heading chrome replaces org-modern's triangles;
`#+title:' stays editable in a styled masthead; and each goes when the
mode lets the buffer go."
  (romacs-org-modern-tests--with-mode t
    (romacs-org-modern-tests--in-org
      (font-lock-ensure)
      (let ((face-at (lambda (text)
                       (goto-char (point-min))
                       (search-forward text)
                       (ensure-list (get-text-property 0 'face (get-text-property (match-beginning 0) 'display))))))
        (should (memq 'romacs-org-modern-checkbox-done (funcall face-at "[X]")))
        (should (memq 'romacs-org-modern-checkbox (funcall face-at "[ ]"))))
      (should (bound-and-true-p romacs-org-chrome-mode))
      (should (bound-and-true-p romacs-org-table-mode))
      (should-not org-modern-star)
      (should-not org-modern-table)
      (goto-char (point-min))
      (search-forward "title:")
      (should-not (get-text-property (match-beginning 0) 'invisible))
      (should (cl-some (lambda (o) (and (eq (overlay-get o 'romacs-org-chrome) 'title)
                                        (eq (overlay-get o 'face) 'romacs-org-chrome-meta-label)))
                       (overlays-at (line-beginning-position))))
      (romacs-org-modern-mode -1)
      (should-not (bound-and-true-p romacs-org-chrome-mode))
      (should-not (bound-and-true-p romacs-org-table-mode))
      (should-not (local-variable-p 'org-modern-star))
      (should-not (local-variable-p 'org-modern-table)))))

(ert-deftest romacs-org-modern-leaves-a-box-it-does-not-style-and-its-bullet ()
  "Styling only checked boxes, an open box keeps its bullet (S8)."
  (romacs-org-modern-tests--with-mode t
    (let ((org-modern-checkbox '((?X . "☑"))))
      (romacs-org-modern-tests--in-org
        (font-lock-ensure)
        (goto-char (point-min))
        (search-forward "- [X] done")
        (should (equal (get-text-property (match-beginning 0) 'display) ""))
        (search-forward "- [ ] open")
        (should (equal (get-text-property (match-beginning 0) 'display) "–"))
        (should-not (get-text-property (+ 2 (match-beginning 0)) 'display))))))

(ert-deftest romacs-org-modern-keeps-a-users-own-option ()
  (romacs-org-modern-tests--with-mode t
    (let ((org-modern-fold-stars '(("+" . "-"))))
      (romacs-org-modern-tests--in-org
        (should-not (local-variable-p 'org-modern-fold-stars))))))

(ert-deftest romacs-org-modern-keeps-local-block-labels ()
  (romacs-org-modern-tests--with-mode t
    (let ((org-mode-hook (cons (lambda () (setq-local org-modern-block-name '("‣" . "‣")))
                               org-mode-hook)))
      (romacs-org-modern-tests--in-org
        (should (equal org-modern-block-name '("‣" . "‣")))
        (romacs-org-modern-mode -1)
        (should (equal org-modern-block-name '("‣" . "‣")))))))

(ert-deftest romacs-org-modern-title-is-at-body-height ()
  ;; Themes draw the title taller (Modus: 1.15) than `#+author:' and
  ;; `#+date:'.  A styled buffer replaces the title's face, so nothing of
  ;; that height multiplies in, keeps it bold, and gives it back after.
  (should (eq (face-attribute 'romacs-org-modern-title :height) 'unspecified))
  (should (eq (face-attribute 'romacs-org-modern-title :weight) 'bold))
  (romacs-org-modern-tests--with-mode t
    (romacs-org-modern-tests--in-org
      (should (equal (assq 'org-document-title face-remapping-alist)
                     '(org-document-title romacs-org-modern-title)))
      (should (assq 'org-level-1 face-remapping-alist))
      (romacs-org-modern-mode -1)
      (should-not (assq 'org-document-title face-remapping-alist))
      (should-not (assq 'org-level-1 face-remapping-alist)))))

(ert-deftest romacs-org-modern-title-keeps-the-themes-title-colour ()
  ;; Modus draws the title (fg-heading-0) and `#+author:' in different
  ;; colours; the body-height title keeps the title's own.
  (let ((title-fg (face-attribute 'org-document-title :foreground))
        (info-fg (face-attribute 'org-document-info :foreground)))
    (unwind-protect
        (progn
          (set-face-attribute 'org-document-title nil :foreground "#0077cc")
          (set-face-attribute 'org-document-info nil :foreground "#884400")
          (romacs-org-modern-tests--with-mode t
            (romacs-org-modern-tests--in-org
              (should (equal (face-foreground 'romacs-org-modern-title) "#0077cc"))
              (should (eq (face-attribute 'romacs-org-modern-title :height) 'unspecified))
              (should (eq (face-attribute 'romacs-org-modern-title :weight) 'bold)))))
      (set-face-attribute 'org-document-title nil :foreground title-fg)
      (set-face-attribute 'org-document-info nil :foreground info-fg)
      (romacs-org-modern--title-face))))

(ert-deftest romacs-org-modern-gives-back-a-users-own-title-remaps ()
  ;; A buffer's own base and relative remaps of the title survive the
  ;; mode styling it and letting it go.
  (romacs-org-modern-tests--with-mode nil
    (romacs-org-modern-tests--in-org
      (face-remap-add-relative 'org-document-title :slant 'italic)
      (face-remap-set-base 'org-document-title '(:foreground "green" :height 1.3))
      (let ((own (copy-tree (assq 'org-document-title face-remapping-alist))))
        (romacs-org-modern-mode 1)
        (should (equal (assq 'org-document-title face-remapping-alist)
                       '(org-document-title (:slant italic) romacs-org-modern-title)))
        (romacs-org-modern-mode -1)
        (should (equal (assq 'org-document-title face-remapping-alist) own))
        (should (equal own '(org-document-title (:slant italic) (:foreground "green" :height 1.3))))))))

(ert-deftest romacs-org-modern-level-one-leads-level-two ()
  ;; A theme drawing level 1 in the text's colour and level 2 in amber
  ;; (Catppuccin Latte) gives a styled buffer's level 1 the accent.
  (let ((spec (get 'romacs-org-modern-level-1 'face-defface-spec)))
    (unwind-protect
        (progn
          (cl-letf (((symbol-function 'face-foreground)
                     (lambda (face &rest _) (if (eq face 'org-level-2) "#996125" "#4c4f69"))))
            (romacs-org-modern--lead))
          (should (equal (get 'romacs-org-modern-level-1 'face-defface-spec)
                         '((t :inherit romacs-ui-accent :weight bold))))
          (romacs-org-modern-tests--with-mode t
            (romacs-org-modern-tests--in-org
              (should (memq 'romacs-org-modern-level-1 (assq 'org-level-1 face-remapping-alist)))
              (romacs-org-modern-mode -1)
              (should-not (cdr (assq 'org-level-1 face-remapping-alist))))))
      (face-spec-set 'romacs-org-modern-level-1 spec 'face-defface-spec))))

(ert-deftest romacs-org-modern-mode-off-leaves-org-plain ()
  "Off, a new Org buffer has no `org-modern-mode', and an open one it styled loses it."
  (romacs-org-modern-tests--with-mode nil
    (romacs-org-modern-tests--in-org
      (should-not (bound-and-true-p org-modern-mode))
      (romacs-org-modern-mode 1)
      (should (bound-and-true-p org-modern-mode))
      (romacs-org-modern-mode -1)
      (should-not (bound-and-true-p org-modern-mode)))))

(ert-deftest romacs-org-modern-mode-keeps-the-users-own-styling ()
  "A user's `org-mode-hook' entry and a buffer's own `org-modern-mode'
survive the mode turning on and off; only the buffer it styled is unstyled."
  (romacs-org-modern-tests--with-mode nil
    (let ((org-mode-hook nil)
          (manual (generate-new-buffer "romacs-org-modern-manual"))
          (owned (generate-new-buffer "romacs-org-modern-owned")))
      (unwind-protect
          (progn
            (with-current-buffer manual (org-mode) (org-modern-mode 1))
            (with-current-buffer owned (org-mode))
            (add-hook 'org-mode-hook #'org-modern-mode)
            (romacs-org-modern-mode 1)
            (should (buffer-local-value 'org-modern-mode owned))
            (should-not (buffer-local-value 'romacs-org-modern--owned manual))
            (romacs-org-modern-mode -1)
            (should (memq #'org-modern-mode org-mode-hook))
            (should (buffer-local-value 'org-modern-mode manual))
            (should-not (buffer-local-value 'org-modern-mode owned))
            (with-temp-buffer
              (org-mode)
              (should (bound-and-true-p org-modern-mode))
              (should-not romacs-org-modern--owned)))
        (kill-buffer manual)
        (kill-buffer owned)))))

(ert-deftest romacs-org-modern-mode-disowns-a-buffer-toggled-by-hand ()
  "A buffer the mode styled, then toggled off and on by hand, is the
user's: turning the mode off leaves its `org-modern-mode' on."
  (romacs-org-modern-tests--with-mode t
    (romacs-org-modern-tests--in-org
      (should romacs-org-modern--owned)
      (org-modern-mode -1)
      (should-not romacs-org-modern--owned)
      (org-modern-mode 1)
      (romacs-org-modern-mode -1)
      (should (bound-and-true-p org-modern-mode)))))

(ert-deftest romacs-org-modern-styles-an-oversized-progress-cookie ()
  "A progress cookie wider than `org-modern-progress' fontifies, as a bar
as wide as the cookie, instead of signalling from `make-string'."
  (romacs-org-modern-tests--with-mode t
    (with-temp-buffer
      (insert "* TODO Tasks [12345/123456789012]\n")
      (org-mode)
      (font-lock-ensure)
      (goto-char (point-min))
      (search-forward "[12345/")
      (should (get-text-property (1+ (match-beginning 0)) 'display))
      (should (romacs-org-modern-tests--styled-todo-p "TODO Tasks")))))

;;;; Agendas

(defmacro romacs-org-modern-tests--with-agenda (&rest body)
  "Run BODY with a one-file TODO agenda's options bound, then clean up.
`romacs-org-modern-tests--file' names the file; `org-todo-list' builds
the agenda, in `org-agenda-buffer-name'."
  (declare (indent 0))
  `(let* ((romacs-org-modern-tests--file
           (make-temp-file "romacs-org-modern" nil ".org"
                           "* TODO [#A] Agenda task :tag:\n* TODO Other task\n"))
          (org-agenda-files (list romacs-org-modern-tests--file))
          (org-agenda-buffer-name "*romacs-org-modern-agenda*")
          (org-agenda-sticky nil)
          (org-agenda-finalize-hook nil)
          (org-log-done nil)
          (org-todo-log-states nil))
     (unwind-protect (progn ,@body)
       (when (get-buffer org-agenda-buffer-name) (kill-buffer org-agenda-buffer-name))
       (when-let* ((visiting (find-buffer-visiting romacs-org-modern-tests--file)))
         (with-current-buffer visiting (set-buffer-modified-p nil))
         (kill-buffer visiting))
       (delete-file romacs-org-modern-tests--file))))

(defvar romacs-org-modern-tests--file)

(defun romacs-org-modern-tests--text ()
  "This agenda's text with its properties, its markers as positions:
Org frees an agenda's markers when it rebuilds it."
  (let ((text (buffer-string)) (i 0))
    (while (< i (length text))
      (let ((next (next-property-change i text (length text)))
            (properties nil))
        (cl-loop for (property value) on (text-properties-at i text) by #'cddr
                 do (setq properties (append properties (list property (if (markerp value)
                                                                           (marker-position value)
                                                                         value)))))
        (set-text-properties i next properties text)
        (setq i next)))
    text))

(defun romacs-org-modern-tests--agenda-state ()
  "This agenda's text with its properties, its overlays' faces, and the
buffer state org-modern changes: what unstyling must give back."
  (list (romacs-org-modern-tests--text)
        (mapcar (lambda (ov) (list (overlay-start ov) (overlay-get ov 'face)))
                (overlays-in (point-min) (point-max)))
        face-remapping-alist
        buffer-invisibility-spec
        (memq #'org-modern--pre-redisplay pre-redisplay-functions)))

(defun romacs-org-modern-tests--same-state-p (a b)
  "Whether agenda states A and B match, text properties included."
  (and (equal-including-properties (car a) (car b))
       (equal (cdr a) (cdr b))))

(defun romacs-org-modern-tests--styles-and-restores (&optional between)
  "Style this agenda with the mode, run BETWEEN, turn the mode off, and
check the agenda is back as Org's own rebuild makes it."
  (org-agenda-redo t)
  (let ((plain (romacs-org-modern-tests--agenda-state)))
    (romacs-org-modern-mode 1)
    (should romacs-org-modern--owned)
    (should (memq #'org-modern--pre-redisplay pre-redisplay-functions))
    (should (romacs-org-modern-tests--styled-todo-p "TODO [#A] Agenda"))
    (when between (funcall between))
    (romacs-org-modern-mode -1)
    (should-not romacs-org-modern--owned)
    (should (romacs-org-modern-tests--same-state-p
             plain (romacs-org-modern-tests--agenda-state)))))

(ert-deftest romacs-org-modern-mode-styles-and-unstyles-an-agenda ()
  "An agenda styled by the mode is owned; turning the mode off rebuilds
it plain, and turning it on styles it again."
  (romacs-org-modern-tests--with-agenda
    (romacs-org-modern-tests--with-mode nil
      (org-todo-list)
      (with-current-buffer org-agenda-buffer-name
        (romacs-org-modern-tests--styles-and-restores)
        (romacs-org-modern-mode 1)
        (should (romacs-org-modern-tests--styled-todo-p "TODO [#A] Agenda"))))))

(ert-deftest romacs-org-modern-mode-restores-an-agenda-without-colors ()
  "Without `org-agenda-with-colors' a keyword has no face or display of
its own; turning the mode off still takes org-modern's off it."
  (romacs-org-modern-tests--with-agenda
    (let ((org-agenda-with-colors nil))
      (romacs-org-modern-tests--with-mode nil
        (org-todo-list)
        (with-current-buffer org-agenda-buffer-name
          (romacs-org-modern-tests--styles-and-restores))))))

(ert-deftest romacs-org-modern-mode-restores-an-agenda-styled-twice ()
  "An owned agenda styled again, with other faces, by a finalize that
does not rebuild it (which realigns its tags) still comes back plain."
  (romacs-org-modern-tests--with-agenda
    (let ((org-modern-todo-faces nil))
      (romacs-org-modern-tests--with-mode nil
        (org-todo-list)
        (with-current-buffer org-agenda-buffer-name
          (romacs-org-modern-tests--styles-and-restores
           (lambda ()
             (setq org-modern-todo-faces '(("TODO" . error)))
             (org-agenda-filter-remove-all)
             (goto-char (point-min))
             (search-forward "TODO [#A]")
             (should (equal (get-text-property (match-beginning 0) 'face)
                            '(error org-modern-label))))))))))

(ert-deftest romacs-org-modern-mode-keeps-an-owned-agenda-styled-on-refresh ()
  "An agenda built and refreshed while the mode is on stays styled and owned."
  (romacs-org-modern-tests--with-agenda
    (romacs-org-modern-tests--with-mode t
      (org-todo-list)
      (with-current-buffer org-agenda-buffer-name
        (should romacs-org-modern--owned)
        (org-agenda-redo t)
        (should romacs-org-modern--owned)
        (should (romacs-org-modern-tests--styled-todo-p "TODO [#A] Agenda"))))))

(ert-deftest romacs-org-modern-mode-leaves-a-hand-styled-agenda ()
  "An agenda the user styled with `org-modern-agenda' is not the mode's:
turning the mode on and off leaves it styled."
  (romacs-org-modern-tests--with-agenda
    (romacs-org-modern-tests--with-mode nil
      (org-todo-list)
      (with-current-buffer org-agenda-buffer-name
        (let ((inhibit-read-only t)) (org-modern-agenda))
        (let ((styled (romacs-org-modern-tests--agenda-state)))
          (romacs-org-modern-mode 1)
          (should-not romacs-org-modern--owned)
          (romacs-org-modern-mode -1)
          (should (romacs-org-modern-tests--same-state-p
                   styled (romacs-org-modern-tests--agenda-state))))))))

(ert-deftest romacs-org-modern-mode-off-keeps-agenda-undo ()
  "Turning the mode off leaves an owned agenda with remote undo pending
styled: `org-agenda-undo' still takes back a TODO change made there, and
the agenda's next rebuild is plain."
  (romacs-org-modern-tests--with-agenda
    (let ((org-agenda-allow-remote-undo t))
      (romacs-org-modern-tests--with-mode t
        (org-todo-list)
        (let ((source (find-buffer-visiting romacs-org-modern-tests--file)))
          (with-current-buffer org-agenda-buffer-name
            (should romacs-org-modern--owned)
            (undo-boundary)
            (with-current-buffer source (undo-boundary))
            (goto-char (point-min))
            (search-forward "Other task")
            (org-agenda-todo "DONE")
            (should (with-current-buffer source
                      (save-excursion (goto-char (point-min))
                                      (search-forward "* DONE Other task" nil t))))
            ;; Off, the agenda keeps its styling and its remote undo.
            (romacs-org-modern-mode -1)
            (should-not romacs-org-modern--owned)
            (should (romacs-org-modern-tests--styled-todo-p "TODO [#A] Agenda"))
            (let ((this-command 'org-agenda-undo) (last-command nil))
              (org-agenda-undo))
            (should (with-current-buffer source
                      (save-excursion (goto-char (point-min))
                                      (search-forward "* TODO Other task" nil t))))
            ;; Its next rebuild comes up plain.
            (org-agenda-redo t)
            (should-not (memq #'org-modern--pre-redisplay pre-redisplay-functions))
            (should-not (romacs-org-modern-tests--styled-todo-p "TODO [#A] Agenda"))))))))

(ert-deftest romacs-org-modern-mode-off-keeps-agenda-columns ()
  "Turning the mode off leaves an owned agenda showing its Columns view
as it is: a rebuild would close the columns."
  (romacs-org-modern-tests--with-agenda
    (romacs-org-modern-tests--with-mode t
      (org-todo-list)
      (with-current-buffer org-agenda-buffer-name
        (should romacs-org-modern--owned)
        (org-agenda-columns)
        (should org-agenda-columns-active)
        (should org-columns-overlays)
        (romacs-org-modern-mode -1)
        (should-not romacs-org-modern--owned)
        (should org-agenda-columns-active)
        (should org-columns-overlays)
        (org-columns-quit)))))

(ert-deftest romacs-org-modern-loads-without-warnings ()
  "Loading org-modern and styling a buffer logs no warning and signals nothing."
  (let ((warnings (get-buffer "*Warnings*")))
    (when warnings (kill-buffer warnings)))
  (romacs-org-modern-tests--with-mode t
    (romacs-org-modern-tests--in-org
      (font-lock-ensure)
      (should (featurep 'org-modern))))
  (should-not (get-buffer "*Warnings*")))

;;;; Romacs Org Tables

(ert-deftest romacs-org-table-solves-fitting-and-overflowing-widths ()
  "Tables fitting budget keep natural widths; wide tables wrap overflowing columns."
  (require 'romacs-org-table)
  (should (equal (romacs-org-table-solve-widths '(10 12 15) '(10 12 15) 80)
                 '(10 12 15)))
  (let ((narrow (romacs-org-table-solve-widths '(13 5 7 6 9) '(7 4 3 3 6) 44)))
    (should (= (romacs-org-table--span narrow) 44)))
  (let ((fitted (romacs-org-table-solve-widths '(28 54 55) '(16 6 41) 108)))
    ;; Overhead for 3 cols is 8, so content budget is 100.
    (should (<= (apply #'+ fitted) 100))
    ;; Column 1 (28 <= 33 fair share) keeps its natural width.
    (should (= (nth 0 fitted) 28))
    ;; Columns 2 and 3 wrap proportionally without starving either.
    (should (>= (nth 1 fitted) 18))
    (should (>= (nth 2 fitted) 35))))

(ert-deftest romacs-org-table-formats-inline-and-wraps-preserving-faces ()
  "Cells hide emphasis markers, prettify arrows, and keep faces across wrapped lines."
  (require 'romacs-org-table)
  (let* ((cell (romacs-org-table-format-cell "*Superior oblique* -> CN IV"))
         (lines (romacs-org-table-wrap-cell cell 12)))
    (should (string-match-p "Superior oblique" cell))
    (should-not (string-match-p "\\*" cell))
    (should (string-match-p "→" cell))
    (should (eq (get-text-property 0 'face cell) 'bold))
    (should (>= (length lines) 2))
    (should (cl-every (lambda (l) (<= (string-width l) 12)) lines))
    (should (eq (get-text-property 0 'face (car lines)) 'bold)))
  ;; Spaced slashes and pluses are literal operators, never italic/strike markup.
  (let ((ops (romacs-org-table-format-cell "CPU / GTK / X11 and a + b + c")))
    (should (equal (substring-no-properties ops) "CPU / GTK / X11 and a + b + c"))))

(ert-deftest romacs-org-table-aligns-numbers-and-folds-rules ()
  "Numeric columns stay aligned through highlighting and section breaks."
  (require 'romacs-org-table)
  (romacs-org-modern-tests--with-mode t
    (with-temp-buffer
      (insert "| Item | Count | Rate |\n|--+--+--|\n| A | 123 | -2.5% |\n"
              "| 2 | 4 | 8% |\n|--+--+--|\n| Total | 127 | |\n")
      (org-mode)
      (goto-char (point-min))
      (forward-line 3)
      (let ((ov (romacs-org-table--overlay-at (point))))
        (dolist (active '(nil t nil))
          (romacs-org-table--set-row-active ov active)
          (should (equal (overlay-get ov 'display) " 2           4      8% ")))
        (should (plist-get (overlay-get ov 'romacs-org-table-meta) :bottom)))
      (forward-line 1)
      (should (overlay-get (romacs-org-table--overlay-at (point)) 'invisible)))))

(ert-deftest romacs-org-table-renders-overlays-and-toggles-raw-editing ()
  "Tables render with header, hline, and zebra overlays, unwrap on edit, and clean up."
  (require 'romacs-org-table)
  (romacs-org-modern-tests--with-mode t
    (with-temp-buffer
      (insert "* Extraocular muscles\n\n"
              "| Muscle | Innervation | Action |\n"
              "|--------+-------------+--------|\n"
              "| *Superior rectus* | CN III | Elevation, intorsion |\n"
              "| *Lateral rectus*  | *CN VI* | Abduction |\n")
      (org-mode)
      (should (bound-and-true-p romacs-org-table-mode))
      (goto-char (point-min))
      (search-forward "| Muscle")
      (let ((hdr-ov (cl-find-if (lambda (o) (overlay-get o 'romacs-org-table))
                                (overlays-at (line-beginning-position)))))
        (should hdr-ov)
        (should (eq (plist-get (overlay-get hdr-ov 'romacs-org-table-meta) :kind) 'header-ruled))
        (should (stringp (overlay-get hdr-ov 'display))))
      ;; Toggle raw editing opens the table, then leaving re-fits it.
      (romacs-org-table-toggle-raw)
      (should-not (cl-find-if (lambda (o) (overlay-get o 'romacs-org-table))
                              (overlays-at (line-beginning-position))))
      (goto-char (point-min))
      (run-hooks 'post-command-hook)
      (search-forward "| Muscle")
      (should (cl-find-if (lambda (o) (overlay-get o 'romacs-org-table))
                          (overlays-at (line-beginning-position))))
      ;; Turning the mode off removes every table overlay.
      (romacs-org-modern-mode -1)
      (should-not (cl-some (lambda (o) (overlay-get o 'romacs-org-table))
                           (overlays-in (point-min) (point-max)))))))

;;;; Romacs Org Chrome (Headings, Blocks, Study Polish)

(ert-deftest romacs-org-chrome-reinitializing-org-removes-old-overlays ()
  "Re-entering Org must not leave the previous decoration behind."
  (require 'romacs-org-chrome)
  (romacs-org-modern-tests--with-mode t
    (romacs-org-modern-tests--in-org
      (let ((old (cl-remove-if-not
                  (lambda (ov) (overlay-get ov 'romacs-org-chrome))
                  (overlays-in (point-min) (point-max)))))
        (should old)
        (org-mode)
        (should romacs-org-chrome-mode)
        (should-not (cl-some #'overlay-buffer old))))))

(ert-deftest romacs-org-chrome-indirect-mode-change-keeps-base-overlays ()
  "Changing mode in a clone must only remove that clone's decorations."
  (require 'romacs-org-chrome)
  (romacs-org-modern-tests--with-mode t
    (romacs-org-modern-tests--in-org
      (let ((base (current-buffer))
            (title (car romacs-org-chrome--title-overlays))
            (clone (clone-indirect-buffer nil nil)))
        (unwind-protect
            (with-current-buffer clone
              (fundamental-mode)
              (should (eq (overlay-buffer title) base))
              (should-not (cl-some (lambda (ov) (overlay-get ov 'romacs-org-chrome))
                                   (overlays-in (point-min) (point-max)))))
          (kill-buffer clone))))))

(ert-deftest romacs-org-chrome-mode-change-inside-narrowed-emphasis ()
  "A restriction inside revealed emphasis must not prevent changing mode."
  (require 'romacs-org-chrome)
  (let ((org-hide-emphasis-markers t))
    (romacs-org-modern-tests--with-mode t
      (with-temp-buffer
        (insert "Some *bold* text.\n")
        (org-mode)
        (font-lock-ensure)
        (goto-char 8)
        (run-hooks 'post-command-hook)
        (should romacs-org-chrome--reveal-range)
        (narrow-to-region (point) (point-max))
        (fundamental-mode)
        (should (eq major-mode 'fundamental-mode))))))

(ert-deftest romacs-org-chrome-narrowed-refresh-keeps-whole-document ()
  "Refresh and cycle in a subtree without losing the rest of the chrome."
  (require 'romacs-org-chrome)
  (with-temp-buffer
    (buffer-enable-undo)
    (insert "#+title: Notes\n* First\n#+begin_quote\nA\n#+end_quote\n"
            (make-string 3000 ?x) "\n* Later\n#+begin_quote\nB\n#+end_quote\n")
    (org-mode)
    (romacs-org-chrome-mode 1)
    (let ((text (buffer-string))
          (undo buffer-undo-list))
      (dolist (heading '("* Later" "* First"))
        (goto-char (point-min))
        (search-forward heading)
        (org-narrow-to-subtree)
        (let ((bounds (list (point-min) (point) (point-max))))
          (romacs-org-chrome-refresh)
          (romacs-org-chrome--on-cycle 'subtree)
          (should (equal bounds (list (point-min) (point) (point-max)))))
        (widen)
        (should (equal text (buffer-string)))
        (should (eq undo buffer-undo-list))
        (let ((kinds (mapcar (lambda (ov) (overlay-get ov 'romacs-org-chrome))
                             (overlays-in (point-min) (point-max)))))
          (should (= (cl-count 'title kinds) 1))
          (should (= (cl-count 'heading kinds) 2))
          (should (= (cl-count 'block-end kinds) 0)))))))

(ert-deftest romacs-org-chrome-styles-headings-blocks-and-arrows ()
  "Headings get geometric markers and level-1 trailing rules; blocks get faces;
prose arrows prettify while src blocks stay untouched; mode off restores all."
  (require 'romacs-org-chrome)
  (romacs-org-modern-tests--with-mode t
    (with-temp-buffer
      (insert "* Lens\n"
              "+ *Accommodation*: contracts -> relaxes\n"
              "** Fibrous layer\n"
              "#+begin_quote\nStudy note\n#+end_quote\n"
              "#+begin_src rust\nfn f() -> i32 { 1 }\n#+end_src\n")
      (org-mode)
      (font-lock-ensure)
      (should (bound-and-true-p romacs-org-chrome-mode))
      ;; Level 1 heading has marker overlay and keeps its title/eol clean.
      (goto-char (point-min))
      (let ((ovs (cl-remove-if-not (lambda (o) (eq (overlay-get o 'romacs-org-chrome) 'heading))
                                   (overlays-in (line-beginning-position) (line-end-position)))))
        (should (= (length ovs) 1)))
      ;; Prose arrow is prettified; src block arrow is untouched.
      (goto-char (point-min))
      (search-forward "->")
      (should (equal (get-text-property (match-beginning 0) 'display) "→"))
      (search-forward "fn f() ")
      (search-forward "->")
      (should-not (get-text-property (match-beginning 0) 'display))
      (goto-char (point-min))
      (search-forward "Study note")
      (should (memq 'romacs-org-chrome-callout-info
                    (ensure-list (get-text-property (point) 'face))))
      ;; Turning the mode off clears every overlay and prose arrow display.
      (romacs-org-modern-mode -1)
      (should-not (cl-some (lambda (o) (overlay-get o 'romacs-org-chrome))
                           (overlays-in (point-min) (point-max))))
      (goto-char (point-min))
      (search-forward "->")
      (should-not (get-text-property (match-beginning 0) 'display)))))

(ert-deftest romacs-org-chrome-dims-emphasis-markers-by-default ()
  "Emphasis markers stay visible and dimmed by default; code and comments stay untouched."
  (require 'romacs-org-chrome)
  (romacs-org-modern-tests--with-mode t
    (with-temp-buffer
      (insert "* Heading\n"
              "+ *Optic vesicle* and /cup/ and =code=\n"
              "# *commented*\n"
              "#+begin_src rust\nlet x = *a + *b;\n#+end_src\n")
      (org-mode)
      (font-lock-ensure)
      (should-not org-hide-emphasis-markers)
      (let ((faces-at (lambda (pos) (ensure-list (get-text-property pos 'face)))))
        (goto-char (point-min))
        (search-forward "*Optic vesicle*")
        (let ((beg (match-beginning 0)) (end (match-end 0)))
          (should-not (get-text-property beg 'invisible))
          (should (memq 'romacs-org-chrome-emphasis-marker (funcall faces-at beg)))
          (should (memq 'romacs-org-chrome-emphasis-marker (funcall faces-at (1- end))))
          (should-not (memq 'romacs-org-chrome-emphasis-marker (funcall faces-at (1+ beg))))
          (should (memq 'bold (funcall faces-at (1+ beg)))))
        (search-forward "/cup/")
        (should (memq 'romacs-org-chrome-emphasis-marker (funcall faces-at (match-beginning 0))))
        (should (memq 'italic (funcall faces-at (1+ (match-beginning 0)))))
        (search-forward "=code=")
        (should (memq 'romacs-org-chrome-emphasis-marker (funcall faces-at (match-beginning 0))))
        (search-forward "*commented*")
        (should-not (memq 'romacs-org-chrome-emphasis-marker (funcall faces-at (match-beginning 0))))
        (search-forward "*a")
        (should-not (memq 'romacs-org-chrome-emphasis-marker (funcall faces-at (match-beginning 0))))
        (romacs-org-modern-mode -1)
        (font-lock-ensure)
        (goto-char (point-min))
        (search-forward "*Optic vesicle*")
        (should-not (memq 'romacs-org-chrome-emphasis-marker (funcall faces-at (match-beginning 0))))))))

(ert-deftest romacs-org-chrome-reveals-emphasis-markers-at-point ()
  "Hidden emphasis markers reveal when point enters the span and re-hide on exit."
  (require 'romacs-org-chrome)
  (let ((org-hide-emphasis-markers t))
    (romacs-org-modern-tests--with-mode t
      (with-temp-buffer
        (insert "* Heading\n+ *Optic vesicle* -> lens\n")
        (org-mode)
        (font-lock-ensure)
        (goto-char (point-min))
        (search-forward "*Optic")
        (let ((star (match-beginning 0)))
          (goto-char (point-min))
          (run-hooks 'post-command-hook)
          (should (get-text-property star 'invisible))
          ;; Move inside the bold span: markers reveal.
          (goto-char (+ star 2))
          (run-hooks 'post-command-hook)
          (should-not (get-text-property star 'invisible))
          ;; Leave the bold span: markers re-hide.
          (goto-char (point-min))
          (run-hooks 'post-command-hook)
          (should (get-text-property star 'invisible)))))))

(ert-deftest romacs-org-table-newline-exits-raw-editing ()
  "Inserting a newline after the last row of a raw-edited table crystallizes it."
  (require 'romacs-org-table)
  (romacs-org-modern-tests--with-mode t
    (with-temp-buffer
      (insert "| Col | Value |\n|-----+-------|\n| A   | 1     |")
      (org-mode)
      (goto-char (point-min))
      (search-forward "| A")
      (let ((this-command 'self-insert-command))
        (run-hooks 'pre-command-hook))
      (should romacs-org-table--editing)
      ;; Press RET at the end of the last row to move onto a fresh line below.
      (end-of-line)
      (insert "\n")
      (run-hooks 'post-command-hook)
      (should-not romacs-org-table--editing)
      (should (cl-some (lambda (o) (overlay-get o 'romacs-org-table))
                       (overlays-in (point-min) (point-max)))))))

(ert-deftest romacs-org-table-accounts-for-wide-arrow-glyphs ()
  "Cells containing typographic arrows reserve extra width to prevent soft-wrap."
  (require 'romacs-org-table)
  (let* ((cell (romacs-org-table-format-cell "alpha -> beta"))
         (lines (romacs-org-table-wrap-cell cell 12)))
    (should (> (romacs-org-table--display-width cell) (string-width cell)))
    (should (= (length lines) 2))))

(ert-deftest romacs-org-chrome-block-delimiters-are-text ()
  "Keep both lines visible before, during and after editing a block."
  (romacs-org-modern-tests--with-mode t
    (with-temp-buffer
      (insert "#+begin_quote\nHello\n#+end_quote\n")
      (org-mode)
      (font-lock-ensure)
      (dolist (pos '(1 16 24 1))
        (goto-char pos)
        (run-hooks 'post-command-hook)
        (should-not (text-property-not-all 1 (point-max) 'display nil))
        (should-not (text-property-not-all 1 (point-max) 'invisible nil)))
      (should org-block-faces)
      (romacs-org-modern-mode -1)
      (font-lock-ensure)
      (should-not org-block-faces)
      (should-not (memq 'romacs-org-chrome-callout-info
                        (ensure-list (get-text-property 16 'face)))))))

(ert-deftest romacs-org-motion-classifies-newline-commits ()
  "Newline classifier detects title, heading, and horizontal rules."
  (require 'romacs-org-chrome)
  (with-temp-buffer
    (insert "#+title: Systems Notes\n* Heading\n#+end_quote\n-----\nPlain prose\n")
    (let ((check (lambda (pat expected)
                   (goto-char (point-min))
                   (re-search-forward pat)
                   (let ((eol (line-end-position)))
                     (should (eq (romacs-org-motion-classify-newline eol (1+ eol) 0) expected))))))
      (funcall check "^#\\+title:" 'title)
      (funcall check "^\\* Heading" 'heading)
      (funcall check "^#\\+end_quote" nil)
      (funcall check "^-----" 'rule)
      (funcall check "^Plain prose" nil))
    ;; Typing words inside #+title: is not a structural rebuild.
    (goto-char (point-min))
    (search-forward "Notes")
    (should-not (romacs-org-chrome--structural-change-p (point) (point) 0))))

(provide 'romacs-org-modern-tests)
;;; romacs-org-modern-tests.el ends here
