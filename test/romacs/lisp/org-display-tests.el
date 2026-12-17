;;; org-display-tests.el --- Built-in Org presentation  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; `org-presentation' is the one switch.  `org-mode' installs the
;; presentation when it is on; `org-display-refresh' rebuilds or tears
;; down the current document or agenda after the switch changes.

;;; Code:

(require 'ert)
(require 'cl-lib)
;; Org's hooks and agenda options are special variables the tests bind.
(require 'org)
(require 'org-agenda)
(require 'org-colview)
(require 'org-display)
(require 'org-display-headings)
(require 'org-table-display)

(defun org-display-tests--present (on)
  "Turn `org-presentation' ON or off and refresh the current buffer.
Tests bind `org-presentation' first, so this never sets it globally."
  (setq org-presentation on)
  (org-display-refresh))

(defmacro org-display-tests--shown (&rest body)
  "Run BODY in a temporary buffer shown in the selected window.
Tables are fitted to the windows showing their buffer."
  (declare (indent 0))
  `(with-temp-buffer
     (save-window-excursion
       (switch-to-buffer (current-buffer))
       ,@body)))

(defmacro org-display-tests--in-org (&rest body)
  "Run BODY in a shown temporary Org buffer holding a small showcase."
  (declare (indent 0))
  `(org-display-tests--shown
     (insert "#+title: Showcase\n* TODO [#A] Heading [1/2] :tag:\n"
             "- [X] done\n- [-] partial\n- [ ] open\n"
             "| a | b |\n|---+---|\n| 1 | 2 |\n"
             "#+begin_src emacs-lisp\n(+ 1 2)\n#+end_src\n"
             "<2026-12-08 Tue 09:30> [[https://orgmode.org][link]]\n")
     (org-mode)
     ,@body))

(defun org-display-tests--display-at (text)
  "The `display' property where TEXT first starts in this buffer."
  (goto-char (point-min))
  (search-forward text)
  (get-text-property (match-beginning 0) 'display))

(defun org-display-tests--chrome (&optional kind)
  "Heading chrome overlays in this buffer, only those of KIND if given."
  (cl-remove-if-not (lambda (ov) (let ((tag (overlay-get ov 'romacs-org-chrome)))
                                   (if kind (eq tag kind) tag)))
                    (overlays-in (point-min) (point-max))))

(defun org-display-tests--tables ()
  "Table row overlays in this buffer."
  (cl-remove-if-not (lambda (ov) (overlay-get ov 'romacs-org-table))
                    (overlays-in (point-min) (point-max))))

(defun org-display-tests--table-at-line ()
  "The table overlay on this line, if any."
  (cl-find-if (lambda (ov) (overlay-get ov 'romacs-org-table))
              (overlays-at (line-beginning-position))))

(defun org-display-tests--own (hook)
  "The functions on HOOK's default value that `org-display' itself defines."
  (cl-remove-if-not (lambda (fn)
                      (and (symbolp fn)
                           (equal (file-name-base (or (symbol-file fn 'defun) "")) "org-display")))
                    (default-value hook)))

(defun org-display-tests--styled-todo-p (text)
  "Is TEXT legible in a styled agenda or task?"
  (save-excursion
    (goto-char (point-min))
    (and (search-forward text nil t)
         (not (invisible-p (match-beginning 0)))
         (alist-get (if (derived-mode-p 'org-agenda-mode) 'org-agenda-date-today 'org-todo)
                    face-remapping-alist))))

;;;; The switch

(ert-deftest org-display-is-one-option-set-up-once ()
  "One boolean option, off as standard, whose setup is registered once."
  (should (featurep 'org-display))
  (should (eq (get 'org-presentation 'custom-type) 'boolean))
  (should-not (eval (car (get 'org-presentation 'standard-value)) t))
  (should-not (fboundp 'org-presentation-mode))
  (let ((org-presentation t))
    (dotimes (_ 2)
      (org-display-tests--in-org
        (should org-display--active)
        (should (local-variable-p 'org-display--active))
        (org-display-tests--present nil)
        (org-display-tests--present t)
        (should org-display--active))))
  (dolist (hook '(org-mode-hook org-agenda-finalize-hook))
    (should (= (length (org-display-tests--own hook)) 1))))

(ert-deftest org-display-adds-no-minor-modes ()
  "A presented buffer runs the same minor modes as a plain one."
  (let ((modes (lambda (on)
                 (let ((org-presentation on))
                   (org-display-tests--in-org
                     (should (eq (and org-display--active t) on))
                     (sort (copy-sequence local-minor-modes) #'string<))))))
    (should (equal (funcall modes nil) (funcall modes t)))))

(ert-deftest org-display-installs-only-when-the-option-is-on ()
  "Off, a new Org buffer stays plain; on, `org-mode' presents it."
  (let ((org-presentation nil))
    (org-display-tests--in-org
      (font-lock-ensure)
      (should-not org-display--active)
      (should-not (org-display-tests--display-at "[-]"))
      (should-not (assq 'org-level-1 face-remapping-alist))))
  (let ((org-presentation t))
    (org-display-tests--in-org
      (font-lock-ensure)
      (should org-display--active)
      (should (org-display-tests--display-at "[-]"))
      (goto-char (point-min))
      (search-forward "#+title")
      (should-not (invisible-p (match-beginning 0))))))

(ert-deftest org-display-refresh-presents-and-restores-a-document ()
  "Refresh follows the option both ways, keeping text and undo intact."
  (let ((org-presentation nil))
    (org-display-tests--in-org
      (buffer-enable-undo)
      (insert "x")
      (undo-boundary)
      (let ((text (buffer-string)) (undo buffer-undo-list))
        (org-display-tests--present t)
        (font-lock-ensure)
        (should org-display--active)
        (should (org-display-tests--display-at "[-]"))
        (should (org-display-tests--chrome 'heading))
        (should (org-display-tests--tables))
        (org-display-tests--present nil)
        (font-lock-ensure)
        (should-not org-display--active)
        (should-not (org-display-tests--display-at "[-]"))
        (should-not (org-display-tests--chrome))
        (should-not (org-display-tests--tables))
        (should-not (cdr (assq 'org-level-1 face-remapping-alist)))
        (should (equal text (buffer-string)))
        (should (eq undo buffer-undo-list))
        (undo)
        (should-not (equal text (buffer-string)))))))

(ert-deftest org-display-presents-without-warnings ()
  "Presenting a document signals no warnings."
  (let ((warnings nil))
    (cl-letf (((symbol-function 'display-warning)
               (lambda (&rest args) (push args warnings))))
      (let ((org-presentation t))
        (org-display-tests--in-org
          (font-lock-ensure)
          (should org-display--active))))
    (should-not warnings)))

;;;; Tasks, lists and metadata

(ert-deftest org-display-draws-boxes-bullets-and-rules ()
  "A checkbox replaces its bullet and the Org rule is a hairline."
  (let ((org-presentation t))
    (org-display-tests--in-org
      (goto-char (point-max))
      (insert "- plain\n-----\n* [ ] headline box\n")
      (font-lock-ensure)
      (goto-char (point-min))
      (search-forward "- [ ] open")
      (let ((beg (match-beginning 0)))
        (should (equal (get-text-property beg 'display) ""))
        (should (eq (get-text-property beg 'display) (get-text-property (1+ beg) 'display)))
        (should (equal (get-text-property (+ beg 2) 'display) "□")))
      (should (equal (org-display-tests--display-at "- plain") "–"))
      (should (equal (org-display-tests--display-at "-----") '(space :width text :rule hairline)))
      (should-not (equal (org-display-tests--display-at "* [ ] headline") "")))))

(ert-deftest org-display-colours-boxes-and-keeps-the-title-plain ()
  "Box state has its face; the title stays editable text at its own size."
  (let ((org-presentation t))
    (org-display-tests--in-org
      (font-lock-ensure)
      (let ((face-at (lambda (text)
                       (ensure-list (get-text-property 0 'face (org-display-tests--display-at text))))))
        (should (memq 'org-presentation-items-done (funcall face-at "[X]")))
        (should (memq 'org-presentation-items-secondary (funcall face-at "[ ]"))))
      ;; The title's value is plain text; its keyword reads as nothing
      ;; until point is on its line, where it is text to edit.
      (goto-char (point-min))
      (search-forward "Showcase")
      (should-not (invisible-p (match-beginning 0)))
      (should-not (get-text-property (match-beginning 0) 'display))
      (dolist (step '((point-max . "") (1 . nil)))
        (goto-char (if (eq (car step) 'point-max) (point-max) (car step)))
        (run-hooks 'post-command-hook)
        (should-not (invisible-p 1))
        (should (equal (get-text-property 1 'display) (cdr step))))
      (should-not (org-display-tests--chrome 'title))
      (should-not (assq 'org-document-title face-remapping-alist))
      (should (assq 'org-level-1 face-remapping-alist))
      (org-display-tests--present nil)
      (should-not (assq 'org-document-title face-remapping-alist))
      (should-not (cdr (assq 'org-level-1 face-remapping-alist))))))

(ert-deftest org-display-keeps-the-users-own-remaps ()
  "The user's title and heading remaps survive presenting and restoring."
  (let ((org-presentation nil))
    (org-display-tests--in-org
      (face-remap-add-relative 'org-document-title :slant 'italic)
      (face-remap-set-base 'org-document-title '(:foreground "green" :height 1.3))
      (face-remap-add-relative 'org-level-1 :underline t)
      (let ((own (copy-tree (assq 'org-document-title face-remapping-alist))))
        (org-display-tests--present t)
        (should (equal (assq 'org-document-title face-remapping-alist) own))
        (org-display-tests--present nil)
        (should (equal (assq 'org-document-title face-remapping-alist) own))
        (should (equal own '(org-document-title (:slant italic) (:foreground "green" :height 1.3))))
        (should (member '(:underline t) (assq 'org-level-1 face-remapping-alist)))))))

(ert-deftest org-display-honours-orgs-own-face-options ()
  "Custom TODO, priority and tag faces still reach the presented text."
  (let ((org-presentation t)
        (org-todo-keyword-faces '(("TODO" . error)))
        (org-priority-faces '((?A . warning)))
        (org-tag-faces '(("tag" . success)))
        ;; Unset, `org-mode' would set `org-tag-faces' globally.
        (org-tags-special-faces-re ":\\(tag\\):"))
    (org-display-tests--in-org
      (font-lock-ensure)
      (let ((faces-at (lambda (text)
                        (goto-char (point-min))
                        (search-forward text)
                        (ensure-list (get-text-property (match-beginning 0) 'face)))))
        (should (memq 'error (funcall faces-at "TODO")))
        (should (memq 'warning (funcall faces-at "[#A]")))
        (should (memq 'success (funcall faces-at "tag:")))))))

(ert-deftest org-display-keeps-a-mode-hooks-local-setting ()
  "A setting a mode hook made local outlives presenting and restoring."
  (let ((org-presentation t)
        (org-mode-hook (cons (lambda () (setq-local org-hide-emphasis-markers nil))
                             org-mode-hook)))
    (org-display-tests--in-org
      (should org-display--active)
      (should-not org-hide-emphasis-markers)
      (org-display-tests--present nil)
      (should (local-variable-p 'org-hide-emphasis-markers))
      (should-not org-hide-emphasis-markers))))

(ert-deftest org-display-level-one-leads-level-two ()
  ;; A theme drawing level 1 in the text's colour and level 2 in amber
  ;; (Catppuccin Latte) gives a presented buffer's level 1 the accent.
  (let ((specs (mapcar (lambda (face) (cons face (get face 'face-defface-spec)))
                       '(org-display-level-1 org-display-level-2))))
    (unwind-protect
        (progn
          (cl-letf (((symbol-function 'face-foreground)
                     (lambda (face &rest _) (if (eq face 'org-level-2) "#996125" "#4c4f69"))))
            (mapc #'funcall (org-display-tests--own 'romacs-chrome-faces-functions)))
          (should (equal (get 'org-display-level-1 'face-defface-spec)
                         '((t :inherit romacs-ui-accent :weight bold))))
          (let ((org-presentation t))
            (org-display-tests--in-org
              (should (memq 'org-display-level-1 (assq 'org-level-1 face-remapping-alist)))
              (should (memq 'org-display-level-2 (assq 'org-level-2 face-remapping-alist)))
              (org-display-tests--present nil)
              (should-not (cdr (assq 'org-level-1 face-remapping-alist))))))
      (pcase-dolist (`(,face . ,spec) specs)
        (face-spec-set face spec 'face-defface-spec)))))

(ert-deftest org-display-styles-an-oversized-progress-cookie ()
  "Oversized cookies retain their exact value and their progress face."
  (let ((org-presentation t))
    (with-temp-buffer
      (insert "* TODO Tasks [12345/123456789012]\n")
      (org-mode)
      (font-lock-ensure)
      (goto-char (point-min))
      (search-forward "[12345/")
      (should-not (invisible-p (match-beginning 0)))
      (should (assq 'org-checkbox-statistics-todo face-remapping-alist))
      (should (org-display-tests--styled-todo-p "TODO Tasks")))))

(ert-deftest org-display-todo-keeps-tag-column ()
  "The marker must not affect the spaces that Org writes to disk."
  (let ((org-presentation t))
    (with-temp-buffer
      (insert "* TODO [#A] Repeat the scan :perf:\n")
      (let ((org-tags-column -77) (org-log-done nil))
        (org-mode)
        (goto-char 1)
        (romacs-org-chrome-refresh-headings)
        (org-todo "DONE")
        (should (equal (buffer-substring-no-properties 1 (line-end-position))
                       (concat "* DONE [#A] Repeat the scan" (make-string 44 ?\s) ":perf:")))))))

;;;; Agendas

(defvar org-display-tests--file)

(defmacro org-display-tests--with-agenda (&rest body)
  "Run BODY with a one-file TODO agenda's options bound, then clean up.
`org-display-tests--file' names the file; `org-todo-list' builds the
agenda, in `org-agenda-buffer-name'."
  (declare (indent 0))
  `(let* ((org-display-tests--file
           (make-temp-file "org-display" nil ".org"
                           "* TODO [#A] Agenda task :tag:\n* TODO Other task\n"))
          (org-agenda-files (list org-display-tests--file))
          (org-agenda-buffer-name "*org-display-agenda*")
          (org-agenda-sticky nil)
          (org-log-done nil)
          (org-todo-log-states nil))
     (unwind-protect (progn ,@body)
       (when (get-buffer org-agenda-buffer-name) (kill-buffer org-agenda-buffer-name))
       (when-let* ((visiting (find-buffer-visiting org-display-tests--file)))
         (with-current-buffer visiting (set-buffer-modified-p nil))
         (kill-buffer visiting))
       (delete-file org-display-tests--file))))

(defun org-display-tests--text ()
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

(defun org-display-tests--agenda-state ()
  "This agenda's text with its properties, its overlays' faces, and the
buffer state presentation changes: what restoring must give back."
  (list (org-display-tests--text)
        (mapcar (lambda (ov) (list (overlay-start ov) (overlay-get ov 'face)))
                (overlays-in (point-min) (point-max)))
        face-remapping-alist
        buffer-invisibility-spec))

(defun org-display-tests--same-state-p (a b)
  "Whether agenda states A and B match, text properties included."
  (and (equal-including-properties (car a) (car b))
       (equal (cdr a) (cdr b))))

(defun org-display-tests--styles-and-restores (&optional between)
  "Present this plain agenda, run BETWEEN, restore it, and check it is
back as Org's own rebuild makes it."
  (org-agenda-redo t)
  (let ((plain (org-display-tests--agenda-state)))
    (org-display-tests--present t)
    (should (org-display-tests--styled-todo-p "TODO [#A] Agenda"))
    (when between (funcall between))
    (org-display-tests--present nil)
    (should-not (org-display-tests--styled-todo-p "TODO [#A] Agenda"))
    (should (org-display-tests--same-state-p plain (org-display-tests--agenda-state)))))

(ert-deftest org-display-presents-and-restores-an-agenda ()
  "An agenda switches in and out of presentation with refresh."
  (org-display-tests--with-agenda
    (let ((org-presentation nil))
      (org-todo-list)
      (with-current-buffer org-agenda-buffer-name
        (should-not (org-display-tests--styled-todo-p "TODO [#A] Agenda"))
        (org-display-tests--styles-and-restores)
        (org-display-tests--present t)
        (should (org-display-tests--styled-todo-p "TODO [#A] Agenda"))))))

(ert-deftest org-display-restores-an-agenda-without-colors ()
  "Restoring works even for an agenda built without colours."
  (org-display-tests--with-agenda
    (let ((org-agenda-with-colors nil) (org-presentation nil))
      (org-todo-list)
      (with-current-buffer org-agenda-buffer-name
        (org-display-tests--styles-and-restores)))))

(ert-deftest org-display-restores-an-agenda-styled-twice ()
  "A second finalize after filtering keeps a single set of remaps."
  (org-display-tests--with-agenda
    (let ((org-presentation nil))
      (org-todo-list)
      (with-current-buffer org-agenda-buffer-name
        (org-display-tests--styles-and-restores
         (lambda ()
           (let ((styled (copy-tree face-remapping-alist)))
             (org-agenda-filter-remove-all)
             (should (equal styled face-remapping-alist)))))))))

(ert-deftest org-display-keeps-an-agenda-presented-on-rebuild ()
  "An agenda built and rebuilt while the option is on stays presented."
  (org-display-tests--with-agenda
    (let ((org-presentation t))
      (org-todo-list)
      (with-current-buffer org-agenda-buffer-name
        (should (org-display-tests--styled-todo-p "TODO [#A] Agenda"))
        (org-agenda-redo t)
        (should (org-display-tests--styled-todo-p "TODO [#A] Agenda"))))))

(ert-deftest org-display-restoring-an-agenda-keeps-undo ()
  "Remote undo survives restoring a presented agenda."
  (org-display-tests--with-agenda
    (let ((org-agenda-allow-remote-undo t) (org-presentation t))
      (org-todo-list)
      (let ((source (find-buffer-visiting org-display-tests--file))
            (has (lambda (buffer text)
                   (with-current-buffer buffer
                     (save-excursion (goto-char (point-min)) (search-forward text nil t))))))
        (with-current-buffer org-agenda-buffer-name
          (should (org-display-tests--styled-todo-p "TODO [#A] Agenda"))
          (undo-boundary)
          (with-current-buffer source (undo-boundary))
          (goto-char (point-min))
          (search-forward "Other task")
          (org-agenda-todo "DONE")
          (should (funcall has source "* DONE Other task"))
          (org-display-tests--present nil)
          (should-not (org-display-tests--styled-todo-p "TODO [#A] Agenda"))
          (let ((this-command 'org-agenda-undo) (last-command nil))
            (org-agenda-undo))
          (should (funcall has source "* TODO Other task"))
          ;; Its next rebuild comes up plain.
          (org-agenda-redo t)
          (should-not (org-display-tests--styled-todo-p "TODO [#A] Agenda")))))))

(ert-deftest org-display-restoring-an-agenda-keeps-columns ()
  "Restoring leaves an agenda's Columns view open: a rebuild would close it."
  (org-display-tests--with-agenda
    (let ((org-presentation t))
      (org-todo-list)
      (with-current-buffer org-agenda-buffer-name
        (should (org-display-tests--styled-todo-p "TODO [#A] Agenda"))
        (org-agenda-columns)
        (should org-agenda-columns-active)
        (should org-columns-overlays)
        (org-display-tests--present nil)
        (should-not (org-display-tests--styled-todo-p "TODO [#A] Agenda"))
        (should org-agenda-columns-active)
        (should org-columns-overlays)
        (org-columns-quit)))))

;;;; Tables

(ert-deftest org-display-table-solves-fitting-and-overflowing-widths ()
  "Tables fitting budget keep natural widths; wide tables wrap overflowing columns."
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

(ert-deftest org-display-table-formats-inline-and-wraps-preserving-faces ()
  "Cells hide emphasis markers, prettify arrows, and keep faces across wrapped lines."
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

(ert-deftest org-display-table-accounts-for-wide-arrow-glyphs ()
  "Cells containing typographic arrows reserve extra width to prevent soft-wrap."
  (let* ((cell (romacs-org-table-format-cell "alpha -> beta"))
         (lines (romacs-org-table-wrap-cell cell 12)))
    (should (> (romacs-org-table--display-width cell) (string-width cell)))
    (should (= (length lines) 2))))

(ert-deftest org-display-table-aligns-numbers-and-folds-rules ()
  "Numeric columns stay aligned through highlighting and section breaks."
  (let ((org-presentation t))
    (org-display-tests--shown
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

(ert-deftest org-display-table-renders-and-toggles-raw-editing ()
  "Tables render with header overlays, open for raw editing, and clean up."
  (let ((org-presentation t))
    (org-display-tests--shown
      (insert "* Extraocular muscles\n\n"
              "| Muscle | Innervation | Action |\n"
              "|--------+-------------+--------|\n"
              "| *Superior rectus* | CN III | Elevation, intorsion |\n"
              "| *Lateral rectus*  | *CN VI* | Abduction |\n")
      (org-mode)
      (goto-char (point-min))
      (search-forward "| Muscle")
      (let ((header (org-display-tests--table-at-line)))
        (should header)
        (should (eq (plist-get (overlay-get header 'romacs-org-table-meta) :kind) 'header-ruled))
        (should (stringp (overlay-get header 'display))))
      ;; Raw editing opens the table; leaving it fits the table again.
      (romacs-org-table-toggle-raw)
      (should-not (org-display-tests--table-at-line))
      (goto-char (point-min))
      (run-hooks 'post-command-hook)
      (search-forward "| Muscle")
      (should (org-display-tests--table-at-line))
      (org-display-tests--present nil)
      (should-not (org-display-tests--tables)))))

(ert-deftest org-display-table-newline-exits-raw-editing ()
  "Inserting a newline after the last row of a raw-edited table crystallizes it."
  (let ((org-presentation t))
    (org-display-tests--shown
      (insert "| Col | Value |\n|-----+-------|\n| A   | 1     |")
      (org-mode)
      (goto-char (point-min))
      (search-forward "| A")
      (let ((this-command 'self-insert-command))
        (run-hooks 'pre-command-hook))
      (should romacs-org-table--editing)
      ;; RET at the end of the last row moves onto a fresh line below.
      (end-of-line)
      (insert "\n")
      (run-hooks 'post-command-hook)
      (should-not romacs-org-table--editing)
      (should (org-display-tests--tables)))))

;;;; Headings, blocks and prose

(ert-deftest org-display-scroll-bounds-chrome-and-tables ()
  "Showing a hidden buffer, scrolling and hiding it again bound both overlay sets."
  (let ((org-presentation t) (org-startup-folded 'nofold))
    (with-temp-buffer
      (dotimes (_ 256) (insert "* Heading\n| Cell |\n"))
      (goto-char 1)
      (org-mode)
      (should-not (org-display-tests--chrome))
      (should-not (org-display-tests--tables))
      (save-window-excursion
        (switch-to-buffer (current-buffer))
        (romacs-org-table--windows-changed nil)
        (let ((old (append (org-display-tests--chrome) (org-display-tests--tables))))
          (should (org-display-tests--chrome))
          (should (org-display-tests--tables))
          (should (< (length old) (* 3 (+ 16 (window-body-height))))))
        (goto-char (point-max))
        (forward-line -18)
        (set-window-start nil (point))
        (run-window-scroll-functions (selected-window))
        (should (org-display-tests--chrome))
        (should (org-display-tests--tables))
        (should (cl-every (lambda (ov) (> (overlay-start ov) (/ (point-max) 2)))
                          (append (org-display-tests--chrome) (org-display-tests--tables)))))
      (romacs-org-table--windows-changed nil)
      (should-not (org-display-tests--chrome))
      (should-not (org-display-tests--tables)))))

(ert-deftest org-display-raw-table-deletion-exposes-next-section ()
  "Leaving a shortened raw table exposes headings and tables at a fixed start."
  (let ((org-presentation t) (org-startup-folded 'nofold))
    (org-display-tests--shown
      (dotimes (_ (+ (window-body-height) 24)) (insert "| old |\n"))
      (insert "\n* Exposed\n| new |\n")
      (goto-char 1)
      (org-mode)
      (should-not (org-display-tests--chrome))
      (romacs-org-table-toggle-raw)
      (delete-region 1 (save-excursion (search-forward "\n\n")
                                       (forward-line -2) (point)))
      (should romacs-org-table--editing)
      (forward-line 1)
      (romacs-org-table--post-command)
      (should-not romacs-org-table--editing)
      (should (= (window-start) 1))
      (should (org-display-tests--chrome))
      (search-forward "| new")
      (should (romacs-org-table--overlay-at (point))))))

(ert-deftest org-display-scroll-on-new-and-selected-windows ()
  "The first scroll registers a new window, and nil names the selected one."
  (let ((org-presentation t) (org-startup-folded 'nofold))
    (with-temp-buffer
      (insert "* First\n| first |\n" (make-string 128 ?\n) "* Last\n| last |\n")
      (goto-char 1)
      (org-mode)
      (save-window-excursion
        (switch-to-buffer (current-buffer))
        (run-window-scroll-functions (selected-window))
        (should (org-display-tests--chrome))
        (should (org-display-tests--tables))
        (search-forward "* Last")
        (set-window-start nil (line-beginning-position))
        (run-window-scroll-functions)
        (should (cl-some (lambda (ov) (= (overlay-start ov) (line-beginning-position)))
                         (org-display-tests--chrome)))
        (search-forward "| last")
        (should (romacs-org-table--overlay-at (point)))))))

(ert-deftest org-display-silent-unfold-without-scrolling ()
  "Direct visibility changes refresh both views at the same window start."
  (let ((org-presentation t) (org-startup-folded 'nofold))
    (org-display-tests--shown
      (insert "* Top\n")
      (dotimes (_ 6) (insert "body\n"))
      (let ((child (point)))
        (insert "** Child\n| exposed |\n")
        (dotimes (_ 128) (insert "body\n"))
        (insert "* Next\n")
        (goto-char 1)
        (org-mode)
        (org-cycle)
        (let ((start (window-start)))
          (should-not (org-display-tests--tables))
          (org-fold-show-all)
          (run-hook-with-args 'pre-redisplay-functions (selected-window))
          (should (= (window-start) start))
          (should (cl-some (lambda (ov) (= (overlay-start ov) child))
                           (org-display-tests--chrome)))
          (should (org-display-tests--tables))
          (should-not (memq #'romacs-org-table--after-fold pre-redisplay-functions)))))))

(ert-deftest org-display-long-fold-exposes-later-heading ()
  "A large fold leaves its count and the next visible heading in the viewport."
  (let ((org-presentation t) (org-startup-folded 'nofold))
    (org-display-tests--shown
      (insert "* Top\n")
      (dotimes (_ 512) (insert "** Child\n"))
      (let ((next (point)))
        (insert "* Last\n| Row |\n")
        (goto-char 1)
        (org-mode)
        (org-cycle)
        (should (< (length (org-display-tests--chrome)) 30))
        (should (cl-some (lambda (ov) (= (overlay-start ov) next))
                         (org-display-tests--chrome)))
        (should (cl-some (lambda (ov) (let ((str (overlay-get ov 'display)))
                                        (and (stringp str) (string-match-p "512 lines" str))))
                         (org-display-tests--chrome)))
        (should (org-display-tests--tables))))))

(ert-deftest org-display-reentering-org-removes-old-overlays ()
  "Re-entering Org must not leave the previous decoration behind."
  (let ((org-presentation t))
    (org-display-tests--in-org
      (let ((old (org-display-tests--chrome)))
        (should old)
        (org-mode)
        (should org-display--active)
        (should-not (cl-some #'overlay-buffer old))))))

(ert-deftest org-display-indirect-mode-change-keeps-the-base ()
  "Leaving Org in a clone removes only the clone's decoration."
  (let ((org-presentation t))
    (org-display-tests--in-org
      (font-lock-ensure)
      (let ((base (current-buffer))
            (heading (car (org-display-tests--chrome 'heading)))
            (clone (clone-indirect-buffer nil nil)))
        (should heading)
        (unwind-protect
            (with-current-buffer clone
              (fundamental-mode)
              (should-not (org-display-tests--chrome)))
          (kill-buffer clone))
        (should (eq (overlay-buffer heading) base))
        (should org-display--active)
        (should (org-display-tests--display-at "[-]"))))))

(ert-deftest org-display-mode-change-inside-narrowed-emphasis ()
  "A restriction inside revealed emphasis must not prevent changing mode."
  (let ((org-hide-emphasis-markers t) (org-presentation t))
    (with-temp-buffer
      (insert "Some *bold* text.\n")
      (org-mode)
      (font-lock-ensure)
      (goto-char 8)
      (run-hooks 'post-command-hook)
      (should romacs-org-chrome--reveal-range)
      (narrow-to-region (point) (point-max))
      (fundamental-mode)
      (should (eq major-mode 'fundamental-mode)))))

(ert-deftest org-display-narrowed-refresh-keeps-whole-document ()
  "Refresh and cycle in a subtree without losing the rest of the chrome."
  (let ((org-presentation t))
    (org-display-tests--shown
      (buffer-enable-undo)
      (insert "#+title: Notes\n* First\n#+begin_quote\nA\n#+end_quote\n"
              (make-string 3000 ?x) "\n* Later\n#+begin_quote\nB\n#+end_quote\n")
      (org-mode)
      (let ((text (buffer-string)) (undo buffer-undo-list))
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
          (should (= (length (org-display-tests--chrome 'heading)) 2))
          (should-not (org-display-tests--chrome 'title))
          (should-not (org-display-tests--chrome 'block-end)))))))

(ert-deftest org-display-styles-headings-blocks-and-arrows ()
  "Show heading nodes and quotes, and replace arrows only in prose."
  (let ((org-presentation t))
    (org-display-tests--shown
      (insert "* Lens\n"
              "+ *Accommodation*: contracts -> relaxes\n"
              "** Fibrous layer\n"
              "#+begin_quote\nStudy note\n#+end_quote\n"
              "#+begin_src rust\nfn f() -> i32 { 1 }\n#+end_src\n")
      (org-mode)
      (font-lock-ensure)
      (goto-char (point-min))
      (should (= (cl-count-if (lambda (ov) (eq (overlay-get ov 'romacs-org-chrome) 'heading))
                              (overlays-in (point) (line-end-position)))
                 1))
      ;; A prose arrow is prettified; a source block's arrow is untouched.
      (should (equal (org-display-tests--display-at "->") "→"))
      (search-forward "fn f() ")
      (search-forward "->")
      (should-not (get-text-property (match-beginning 0) 'display))
      (goto-char (point-min))
      (search-forward "Study note")
      (should (memq 'org-presentation-blocks-quotation
                    (ensure-list (get-text-property (point) 'face))))
      ;; Restoring clears every overlay and prose arrow display.
      (org-display-tests--present nil)
      (should-not (org-display-tests--chrome))
      (should-not (org-display-tests--display-at "->")))))

(ert-deftest org-display-hides-and-dims-emphasis-markers ()
  "Emphasis markers are hidden and dimmed; code and comments stay untouched."
  (let ((org-presentation t))
    (with-temp-buffer
      (insert "* Heading\n"
              "+ *Optic vesicle* and /cup/ and =code=\n"
              "# *commented*\n"
              "#+begin_src rust\nlet x = *a + *b;\n#+end_src\n")
      (org-mode)
      (font-lock-ensure)
      (should org-hide-emphasis-markers)
      (let ((marker-p (lambda (text &optional offset)
                        (goto-char (point-min))
                        (search-forward text)
                        (memq 'romacs-org-chrome-emphasis-marker
                              (ensure-list (get-text-property (+ (match-beginning 0) (or offset 0))
                                                              'face))))))
        (goto-char (point-min))
        (search-forward "*Optic vesicle*")
        (should (get-text-property (match-beginning 0) 'invisible))
        (should (funcall marker-p "*Optic vesicle*"))
        (should (funcall marker-p "*Optic vesicle*" 14))
        (should-not (funcall marker-p "*Optic vesicle*" 1))
        (should (memq 'bold (ensure-list (get-text-property (1+ (match-beginning 0)) 'face))))
        (should (funcall marker-p "/cup/"))
        (should (memq 'italic (ensure-list (get-text-property (1+ (match-beginning 0)) 'face))))
        (should (funcall marker-p "=code="))
        (should-not (funcall marker-p "*commented*"))
        (should-not (funcall marker-p "*a"))
        (org-display-tests--present nil)
        (font-lock-ensure)
        (should-not (local-variable-p 'org-hide-emphasis-markers))
        (should-not (funcall marker-p "*Optic vesicle*"))))))

(ert-deftest org-display-reveals-emphasis-markers-at-point ()
  "Hidden emphasis markers reveal when point enters the span and re-hide on exit."
  (let ((org-hide-emphasis-markers t) (org-presentation t))
    (with-temp-buffer
      (insert "* Heading\n+ *Optic vesicle* -> lens\n")
      (org-mode)
      (font-lock-ensure)
      (goto-char (point-min))
      (search-forward "*Optic")
      (let ((star (match-beginning 0)))
        (dolist (step `((,(point-min) . t) (,(+ star 2) . nil) (,(point-min) . t)))
          (goto-char (car step))
          (run-hooks 'post-command-hook)
          (should (eq (cdr step) (and (get-text-property star 'invisible) t))))))))

(ert-deftest org-display-block-delimiters-are-text ()
  "Keep both lines visible before, during and after editing a block."
  (let ((org-presentation t))
    (with-temp-buffer
      (insert "#+begin_quote\nHello\n#+end_quote\n")
      (org-mode)
      (font-lock-ensure)
      (dolist (pos '(1 16 24 1))
        (goto-char pos)
        (run-hooks 'post-command-hook)
        (should-not (get-text-property pos 'display))
        (when (= pos 16)
          (should (equal (get-text-property 1 'display) "Quote"))
          (should (equal (get-text-property 24 'display) " ")))
        (should-not (text-property-not-all 1 (point-max) 'invisible nil)))
      (should org-display--active)
      (org-display-tests--present nil)
      (font-lock-ensure)
      (should-not org-block-faces)
      (should-not (memq 'org-presentation-blocks-quotation
                        (ensure-list (get-text-property 16 'face)))))))

(ert-deftest org-display-motion-classifies-newline-commits ()
  "The newline classifier detects title, heading and horizontal rules."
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

(provide 'org-display-tests)
;;; org-display-tests.el ends here
