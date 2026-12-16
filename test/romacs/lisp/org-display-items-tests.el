;;; org-display-items-tests.el --- Org display items tests  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'org)
(require 'org-display)
(require 'org-display-items)
(require 'org-presentation-blocks)

(defmacro org-display-items-tests--with (text native &rest body)
  (declare (indent 2))
  `(with-temp-buffer
     (insert ,text)
     (let ((org-presentation t)
           (org-romacs-native-engine ,native))
       (org-mode)
       (goto-char (point-min))
       (font-lock-ensure)
       ,@body)))

(defun org-display-items-tests--at (string &optional property)
  (save-excursion
    (goto-char (point-min))
    (search-forward string)
    (get-text-property (match-beginning 0) (or property 'display))))

(ert-deftest org-display-items-keeps-values-and-metadata ()
  (let ((text (concat "* TODO [#A] Write [12345/123456789012] [2026-12-13 Sun] :draft:work:\n"
                      "SCHEDULED: <2026-12-16 Wed 14:30> CLOSED: [2026-12-15 Tue]\n"
                      "Logged [2026-12-14 Mon]\n"
                      "| [2026-12-12 Sat] |\n"
                      "#+ATTR_HTML: :width 100%\n"
                      "#+OPTIONS: toc:nil\n"
                      "#+EMPTY:\n")))
    (dolist (native '(t nil))
      (org-display-items-tests--with text native
        (when native
          (should (org-romacs-engine--fontify-eligible-p)))
        (should (equal text (buffer-string)))
        (dolist (token '("TODO" "[#A]" "[12345/" ":draft:work:"
                         "<2026" "[2026-12-15" "[2026-12-14" "#+OPTIONS:" "#+EMPTY:"))
          (should-not (org-display-items-tests--at token)))
        (should (equal "HTML" (org-display-items-tests--at "#+ATTR_HTML:")))
        (should (equal (org-get-todo-state) "TODO"))
        (should (equal (org-get-tags nil t) '("draft" "work")))
        (should (org-display-items-tests--at "<2026" 'keymap))
        (should-not (memq 'org-presentation-items-secondary
                          (ensure-list (org-display-items-tests--at "<2026" 'face))))
        (dolist (ts '("[2026-12-15" "[2026-12-14" "[2026-12-13" "[2026-12-12"))
          (should (memq 'org-presentation-items-secondary
                        (ensure-list (org-display-items-tests--at ts 'face)))))
        (should (equal (org-display-items-tests--at "ATTR_HTML" 'face)
                       '(org-presentation-items-secondary org-meta-line)))
        (should (eq (car (org-display-items-tests--at "100%" 'face))
                    'org-presentation-items-secondary))
        (should (eq (car (org-display-items-tests--at "OPTIONS" 'face))
                    'org-presentation-items-secondary))
        (should (eq (car (org-display-items-tests--at "toc:nil" 'face)) 'default))
        (should (equal (org-display-items-tests--at "EMPTY" 'face)
                       '(org-presentation-items-secondary org-meta-line)))))))

(ert-deftest org-display-items-native-dispatch-and-remaps ()
  (let ((native-calls 0)
        (orig (symbol-function 'org-romacs-engine--fontify-native)))
    (cl-letf (((symbol-function 'org-romacs-engine--fontify-native)
               (lambda (beg end)
                 (setq native-calls (1+ native-calls))
                 (funcall orig beg end))))
      (org-display-items-tests--with "* TODO Task\n- [X] done\n" t
        (should (org-romacs-engine--fontify-eligible-p))
        (should (> native-calls 0))
        (should (equal "☑" (org-display-items-tests--at "[X]")))
        (dolist (face '(org-code org-verbatim org-link org-headline-done
                        org-todo org-done org-priority org-tag org-date
                        org-special-keyword org-drawer
                        org-checkbox-statistics-todo org-checkbox-statistics-done))
          (should (assq face face-remapping-alist)))
        (org-display-items--setup)
        (should (equal '(org-presentation-items-open org-todo)
                       (alist-get 'org-todo face-remapping-alist)))
        (setq-local org-presentation nil)
        (org-display-refresh)
        (should-not (assq 'org-todo face-remapping-alist))))))

(ert-deftest org-display-items-attr-delimiter-respects-active-and-quote ()
  (let ((text "Intro\n#+ATTR_HTML: :width 100%\n"))
    (dolist (native '(t nil))
      (org-display-items-tests--with text native
        (should (equal "HTML" (org-display-items-tests--at "#+ATTR_HTML:"))))
      (with-temp-buffer
        (insert text)
        (let ((org-presentation nil)
              (org-romacs-native-engine native))
          (org-mode)
          (font-lock-ensure)
          (org-display-items--fontify (point-min) (point-max))
          (should-not (org-display-items-tests--at "#+ATTR_HTML:"))))))
  (let ((quoted "#+begin_quote\n#+ATTR_HTML: :width 100%\nText\n#+end_quote\n"))
    (dolist (native '(t nil))
      (org-display-items-tests--with quoted native
        (should-not (org-display-items-tests--at "#+ATTR_HTML:"))
        (setq-local org-presentation nil)
        (org-display-refresh)
        (should-not (memq 'org-presentation-blocks-quotation
                          (ensure-list (org-display-items-tests--at "#+ATTR_HTML:" 'face))))))))

(ert-deftest org-display-items-list-markers-respect-structure ()
  (let ((text (concat "* [ ] Heading\n- [ ] open\n+ [-] part\n  * [X] complete\n"
                      "1. [ ] numbered\n- [@3] [ ] counter\n- [x] lower\n"
                      "- plain\n+ plus\n  * star\n")))
    (dolist (native '(t nil))
      (org-display-items-tests--with text native
        (should-not (org-display-items-tests--at "[ ] Heading"))
        (dolist (row '("- [ ] open" "+ [-] part" "* [X] complete"))
          (should (equal "" (org-display-items-tests--at row))))
        (should (equal "□" (org-display-items-tests--at "[ ] open")))
        (should (equal "◩" (org-display-items-tests--at "[-] part")))
        (should (equal "☑" (org-display-items-tests--at "[X] complete")))
        (should (memq 'org-presentation-items-secondary
                      (ensure-list (get-text-property 0 'face (org-display-items-tests--at "[ ] open")))))
        (should (memq 'org-presentation-items-open
                      (ensure-list (get-text-property 0 'face (org-display-items-tests--at "[-] part")))))
        (should (memq 'org-presentation-items-done
                      (ensure-list (get-text-property 0 'face (org-display-items-tests--at "[X] complete")))))
        (should-not (org-display-items-tests--at "1. [ ]"))
        (should (equal "□" (org-display-items-tests--at "[ ] numbered")))
        (should (equal "–" (org-display-items-tests--at "- [@3]")))
        (should (equal "□" (org-display-items-tests--at "[ ] counter")))
        (should (equal "–" (org-display-items-tests--at "- [x] lower")))
        (should-not (org-display-items-tests--at "[x] lower"))
        (should (equal "–" (org-display-items-tests--at "- plain")))
        (should (equal "•" (org-display-items-tests--at "+ plus")))
        (should (equal "◦" (org-display-items-tests--at "* star")))))))

(ert-deftest org-display-items-skips-protected-blocks ()
  (let ((text (concat "#+begin_src text\n- [X] raw\n-----\n#+ATTR_HTML: :w 1\n"
                      "[2026-12-15 Tue]\n#+end_src\n"
                      "#+begin_example\n- [X] example\n-----\n#+end_example\n")))
    (dolist (native '(t nil))
      (org-display-items-tests--with text native
        (should-not (org-display-items-tests--at "- [X] raw"))
        (should-not (org-display-items-tests--at "[X] raw"))
        (should-not (org-display-items-tests--at "- [X] example"))
        (should-not (memq 'org-presentation-items-secondary
                          (ensure-list (org-display-items-tests--at "ATTR_HTML" 'face))))
        (should-not (memq 'org-presentation-items-secondary
                          (ensure-list (org-display-items-tests--at "[2026-12-15" 'face)))))))
  (dolist (native '(t nil))
    (org-display-items-tests--with
        "#+begin_comment\n- [X] hidden\n-----\n[2026-12-15 Tue]\n#+end_comment\n" native
      (should-not (org-display-items-tests--at "- [X] hidden"))
      (should-not (org-display-items-tests--at "-----"))
      (should-not (memq 'org-presentation-items-secondary
                        (ensure-list (org-display-items-tests--at "[2026-12-15" 'face)))))))

(ert-deftest org-display-items-rules-and-tag-alignment ()
  (let ((text "* Aligned      :work:\n* Tight :a:\n-----\n  ------  \n----\n"))
    (dolist (native '(t nil))
      (let ((org-tags-column -60))
        (org-display-items-tests--with text native
          (goto-char (point-min))
          (search-forward "Aligned")
          (should-not (get-text-property (point) 'display))
          (should (equal '(space :align-to 54) (get-text-property (1+ (point)) 'display)))
          (search-forward "Tight")
          (should-not (get-text-property (point) 'display))
          (should (equal '(space :width text :rule hairline)
                         (org-display-items-tests--at "-----")))
          (should (eq 'romacs-ui-rule (org-display-items-tests--at "-----" 'face)))
          (should (equal '(space :width text :rule hairline)
                         (org-display-items-tests--at "------")))
          (goto-char (point-min))
          (search-forward "\n----\n")
          (should-not (get-text-property (1+ (match-beginning 0)) 'display))))
      (dolist (case '((40 . 40) (5 . 5) (-10 . 4) (-3 . 0)))
        (let ((org-tags-column (car case)))
          (org-display-items-tests--with "* Long heading      :work:\n" native
            (goto-char (point-min))
            (search-forward "heading")
            (should-not (get-text-property (point) 'display))
            (should (equal `(space :align-to ,(cdr case))
                           (get-text-property (1+ (point)) 'display))))))
      (let ((org-tags-column 0))
        (org-display-items-tests--with "* Zero      :work:\n" native
          (goto-char (point-min))
          (search-forward "Zero")
          (should-not (get-text-property (1+ (point)) 'display)))))))

(ert-deftest org-display-items-respects-org-customizations ()
  (let ((org-todo-keyword-faces '(("TODO" . italic)))
        (org-priority-faces '((?A . underline)))
        (org-tag-faces '(("tag" . bold)))
        (org-tags-special-faces-re ":\\(tag\\):"))
    (org-display-items-tests--with "* TODO [#A] Draft :tag:\n" t
      (should (memq 'italic (ensure-list (org-display-items-tests--at "TODO" 'face))))
      (should (memq 'underline (ensure-list (org-display-items-tests--at "[#A]" 'face))))
      (should (memq 'bold (ensure-list (org-display-items-tests--at "tag" 'face))))))
  (should-not (default-value 'org-tag-faces))
  (let ((org-highlight-links '(bracket angle plain radio tag footnote)))
    (org-display-items-tests--with "Date [2026-12-15 Tue]\n" t
      (should-not (org-display-items-tests--at "[2026" 'face)))))

(ert-deftest org-display-items-partial-refontify-preserves-neighbors ()
  (dolist (native '(t nil))
    (org-display-items-tests--with
        "- [X] task\n#+OPTIONS: toc:nil\nLogged [2026-12-15 Tue]\n" native
      (goto-char (point-min))
      (search-forward "[X]")
      (let ((x-pos (1+ (match-beginning 0))))
        (dotimes (_ 2) (org-display-items--fontify x-pos (1+ x-pos)))
        (should (equal "" (org-display-items-tests--at "- [X]")))
        (dotimes (offset 3)
          (should (equal "☑" (get-text-property (+ (- x-pos 1) offset) 'display)))))
      (goto-char (point-min))
      (search-forward "task")
      (put-text-property (match-beginning 0) (point) 'foo 'keep)
      (org-display-items--fontify (match-beginning 0) (point))
      (should (eq 'keep (get-text-property (match-beginning 0) 'foo)))
      (should (equal "☑" (org-display-items-tests--at "[X]")))
      (goto-char (point-min))
      (search-forward "nil")
      (dotimes (_ 2) (org-display-items--fontify (match-beginning 0) (point)))
      (should (eq (car (org-display-items-tests--at "OPTIONS" 'face))
                  'org-presentation-items-secondary))
      (should (eq (car (org-display-items-tests--at "toc:nil" 'face)) 'default))
      (should (eq (car (org-display-items-tests--at "nil" 'face)) 'default))
      (goto-char (point-min))
      (search-forward "Tue]")
      (dotimes (_ 2) (org-display-items--fontify (match-beginning 0) (point)))
      (should (memq 'org-presentation-items-secondary
                    (ensure-list (org-display-items-tests--at "[2026" 'face))))
      (should (memq 'org-presentation-items-secondary
                    (ensure-list (org-display-items-tests--at "Tue]" 'face)))))))

(ert-deftest org-display-items-partial-first-fontify-respects-bounds ()
  (org-display-items-tests--with "-----\n- [X] done\n" t
    (org-display-items--clear (point-min) (point-max))
    (org-display-items--fontify 3 4)
    (should-not (text-property-not-all 1 6 'display nil))
    (should-not (text-property-not-all 1 6 'face nil))
    (goto-char (point-min))
    (search-forward "[X]")
    (let ((x-pos (1+ (match-beginning 0))))
      (org-display-items--fontify x-pos (1+ x-pos))
      (should-not (text-property-not-all (line-beginning-position) (line-end-position) 'display nil)))))

(ert-deftest org-display-items-preserves-match-data-undo-point-and-idempotency ()
  (dolist (native '(t nil))
    (org-display-items-tests--with "intro\n- [ ] task\n-----\n#+OPTIONS: toc:nil\n" native
      (forward-line 1)
      (narrow-to-region (point) (line-beginning-position 2))
      (buffer-enable-undo)
      (set-buffer-modified-p nil)
      (org-toggle-checkbox)
      (let ((pos (point)) (beg (point-min)) (end (point-max)) (undo buffer-undo-list))
        (save-excursion (font-lock-fontify-region beg end))
        (should (equal (buffer-string) "- [X] task\n"))
        (should (equal "☑" (org-display-items-tests--at "[X]")))
        (string-match "\\(sentinel\\)" "sentinel")
        (let ((md (match-data)))
          (org-display-items--fontify beg end)
          (should (equal md (match-data)))
          (should (equal (list pos beg end) (list (point) (point-min) (point-max))))
          (should (eq undo buffer-undo-list)))
        (primitive-undo 1 undo)
        (save-excursion (font-lock-fontify-region (point-min) (point-max)))
        (should (equal (buffer-string) "- [ ] task\n"))
        (should (equal "□" (org-display-items-tests--at "[ ]")))
        (should-not (buffer-modified-p)))
      (widen)
      (org-display-items--fontify (point-min) (point-max))
      (should (equal '(space :width text :rule hairline)
                     (org-display-items-tests--at "-----")))
      (should (eq 'romacs-ui-rule (org-display-items-tests--at "-----" 'face)))
      (should (equal '(org-presentation-items-secondary org-meta-line)
                     (org-display-items-tests--at "OPTIONS" 'face))))))

(ert-deftest org-display-items-clears-stale-glyphs-and-faces-only ()
  (dolist (native '(t nil))
    (org-display-items-tests--with
        "- [ ] one\n- [X] two\n- [-] three\n-----\n#+OPTIONS: toc:nil\nLogged [2026-12-15 Tue]\n"
        native
      (delete-char 1)
      (save-excursion (font-lock-fontify-region (point-min) (line-end-position)))
      (should-not (org-display-items-tests--at "[ ]"))
      (search-forward "[X]")
      (put-text-property (1+ (match-beginning 0)) (1- (point)) 'display "partial")
      (search-forward "[-]")
      (put-text-property (match-beginning 0) (point) 'display "full")
      (narrow-to-region (point-min) (line-beginning-position))
      (setq-local org-presentation nil)
      (org-display-refresh)
      (widen)
      (goto-char (point-min))
      (search-forward "[X]")
      (should-not (get-text-property (match-beginning 0) 'display))
      (should (equal "partial" (get-text-property (1+ (match-beginning 0)) 'display)))
      (should-not (get-text-property (1- (point)) 'display))
      (should (equal "full" (org-display-items-tests--at "[-]")))
      (should-not (org-display-items-tests--at "- [X]"))
      (should-not (org-display-items-tests--at "-----"))
      (should-not (org-display-items-tests--at "-----" 'face))
      (should (eq 'org-meta-line (org-display-items-tests--at "OPTIONS" 'face)))
      (should (eq 'org-meta-line (org-display-items-tests--at "toc:nil" 'face)))
      (should-not (memq 'org-presentation-items-secondary
                        (ensure-list (org-display-items-tests--at "[2026" 'face)))))))

(provide 'org-display-items-tests)
;;; org-display-items-tests.el ends here
