;;; org-presentation-items-tests.el --- Org task presentation tests  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(require 'ert)
(require 'org-presentation-items)

(defmacro org-presentation-items-tests--with (text &rest body)
  (declare (indent 1))
  `(with-temp-buffer
     (insert ,text)
     (org-mode)
     (goto-char (point-min))
     (org-presentation-items-mode 1)
     (font-lock-ensure)
     ,@body))

(defun org-presentation-items-tests--at (string &optional property)
  (save-excursion
    (goto-char (point-min))
    (search-forward string)
    (get-text-property (match-beginning 0) (or property 'display))))

(ert-deftest org-presentation-items-keeps-values-and-org-actions ()
  (let ((text (concat "* TODO [#A] Write [12345/123456789012] :draft:work:\n"
                      "SCHEDULED: <2026-12-16 Wed 14:30> [2026-12-15 Tue]\n"
                      "#+ATTR_HTML: :width 100%\n")))
    (org-presentation-items-tests--with text
      (should (equal text (buffer-string)))
      (should-not (text-property-not-all (point-min) (point-max) 'display nil))
      (should (equal (org-get-todo-state) "TODO"))
      (should (equal (org-get-tags nil t) '("draft" "work")))
      (should (org-presentation-items-tests--at "<2026" 'keymap))
      (should (memq 'org-presentation-items-secondary
                    (org-presentation-items-tests--at "[2026" 'face)))
      (should (equal (org-presentation-items-tests--at "ATTR_HTML" 'face)
                     '(org-presentation-items-secondary org-meta-line)))
      (should (eq (car (org-presentation-items-tests--at "100%" 'face)) 'org-presentation-items-secondary))
      (dolist (face '(org-todo org-done org-priority org-tag org-date
                      org-checkbox-statistics-todo org-checkbox-statistics-done))
        (should (assq face face-remapping-alist)))
      (org-presentation-items-mode -1)
      (should-not (assq 'org-todo face-remapping-alist)))))

(ert-deftest org-presentation-items-list-markers-respect-structure ()
  (org-presentation-items-tests--with
      (concat "* [ ] Heading\n- [ ] open\n+ [-] part\n  * [X] complete\n"
              "1. [ ] numbered\n- plain\n#+begin_src text\n- [X] raw\n#+end_src\n")
    (should-not (org-presentation-items-tests--at "* [ ] Heading"))
    (dolist (row '("- [ ] open" "+ [-] part" "* [X] complete"))
      (should (equal "" (org-presentation-items-tests--at row))))
    (should (equal "□" (org-presentation-items-tests--at "[ ] open")))
    (should (equal "◩" (org-presentation-items-tests--at "[-] part")))
    (should (equal "☑" (org-presentation-items-tests--at "[X] complete")))
    (should (equal "–" (org-presentation-items-tests--at "- plain")))
    (should-not (org-presentation-items-tests--at "1. [ ]"))
    (should (equal "□" (org-presentation-items-tests--at "[ ] numbered")))
    (should-not (org-presentation-items-tests--at "- [X] raw"))
    (should-not (org-presentation-items-tests--at "[X] raw"))))

(ert-deftest org-presentation-items-respects-partial-boxes-and-user-faces ()
  (cl-progv '(org-modern-checkbox org-modern-todo-faces org-modern-tag-faces
              org-modern-priority-faces)
      '(((?X . "✓")) (("TODO" . italic)) (("tag" . bold)) ((?A . underline)))
    (org-presentation-items-tests--with "* TODO [#A] Draft :tag:\n- [X] done\n- [ ] open\n"
      (should (equal "✓" (org-presentation-items-tests--at "[X]")))
      (should (equal "–" (org-presentation-items-tests--at "- [ ]")))
      (should-not (org-presentation-items-tests--at "[ ]"))
      (should (memq 'italic (org-presentation-items-tests--at "TODO" 'face)))
      (should (memq 'underline (org-presentation-items-tests--at "[#A]" 'face)))
      (should (memq 'bold (org-presentation-items-tests--at "tag" 'face))))))

(ert-deftest org-presentation-items-refontifies-edits-without-undo-or-point-changes ()
  (org-presentation-items-tests--with "intro\n- [ ] task\nmore\n"
    (forward-line 1)
    (narrow-to-region (point) (line-beginning-position 2))
    (buffer-enable-undo)
    (set-buffer-modified-p nil)
    (org-toggle-checkbox)
    (let ((pos (point)) (beg (point-min)) (end (point-max)) (undo buffer-undo-list))
      (font-lock-fontify-region beg end)
      (should (equal (buffer-string) "- [X] task\n"))
      (should (equal "☑" (org-presentation-items-tests--at "[X]")))
      (should (equal (list pos beg end) (list (point) (point-min) (point-max))))
      (should (eq undo buffer-undo-list))
      (primitive-undo 1 undo)
      (font-lock-fontify-region (point-min) (point-max))
      (should (equal (buffer-string) "- [ ] task\n"))
      (should (equal "□" (org-presentation-items-tests--at "[ ]")))
      (should-not (buffer-modified-p)))))

(ert-deftest org-presentation-items-clears-stale-glyphs-only ()
  (org-presentation-items-tests--with "- [ ] one\n- [X] two\n"
    (delete-char 1)
    (font-lock-fontify-region (point-min) (line-end-position))
    (should-not (org-presentation-items-tests--at "[ ]"))
    (search-forward "[X]")
    (put-text-property (match-beginning 0) (point) 'display "mine")
    (narrow-to-region (point-min) (line-beginning-position))
    (org-presentation-items-mode -1)
    (widen)
    (should (equal "mine" (org-presentation-items-tests--at "[X]")))
    (should-not (org-presentation-items-tests--at "- [X]"))))

(provide 'org-presentation-items-tests)
;;; org-presentation-items-tests.el ends here
