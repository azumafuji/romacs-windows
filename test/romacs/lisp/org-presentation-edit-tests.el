;;; org-presentation-edit-tests.el --- Keep Org edits independent of display  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Code:

(require 'ert)
(require 'org)
(require 'org-display)
(require 'org-display-headings)

(defmacro org-presentation-edit-tests--with (text &rest body)
  (declare (indent 1))
  `(with-temp-buffer
     (save-window-excursion
       (switch-to-buffer (current-buffer))
       (insert ,text)
       (org-mode)
       (goto-char 1)
       (setq-local org-presentation t)
       (org-display-refresh)
       (font-lock-ensure)
       ,@body)))

(ert-deftest org-presentation-edit-file-properties ()
  (let ((org-startup-folded 'nofold)
        (note ":PROPERTIES:\n:ID: file-id\n:VISIBILITY: folded\n:END:\n#+title: Notes\n* Entry\nBody\n"))
    (org-presentation-edit-tests--with note
      (should (invisible-p (line-beginning-position 2)))
      (should (equal (get-text-property 1 'display) "…"))
      (should-not (invisible-p (- (point-max) 2)))
      (org-cycle)
      (font-lock-ensure)
      (should-not (invisible-p (line-beginning-position 2)))
      (should-not (get-text-property 1 'display))
      (org-cycle)
      (font-lock-ensure)
      (should (equal (get-text-property 1 'display) "…"))
      (should (equal (buffer-string) note)))
    (org-presentation-edit-tests--with (concat note "#+startup: showeverything\n")
      (should-not (invisible-p (line-beginning-position 2)))
      (should-not (get-text-property 1 'display)))))

(ert-deftest org-presentation-edit-tags-use-source-columns ()
  (let ((org-tags-column -60))
    (dotimes (index 6)
      (let ((heading (concat (make-string (1+ index) ?*) " Read *bold*")))
        (org-presentation-edit-tests--with (concat heading " :old:\n")
          (romacs-org-chrome-refresh-headings)
          (org-align-tags)
          (should (= 60 (1- (line-end-position))))
          (org-set-tags '("ready"))
          (should (equal (buffer-substring-no-properties 1 (line-end-position))
                         (concat heading (make-string (- 53 (length heading)) ?\s)
                                 ":ready:"))))))))

(ert-deftest org-presentation-edit-checkbox-continuation ()
  (org-presentation-edit-tests--with "- [ ] Parent\n  - [X] Child\n\t  + [ ] Tabbed\n"
    (dolist (expected '(2 4 12))
      (should (= expected (org-list-item-body-column (point))))
      (forward-line 1))))

(ert-deftest org-presentation-edit-keep-manual-tag-column ()
  (let ((org-auto-align-tags nil))
    (org-presentation-edit-tests--with "**** Read this     :work:\n"
      (romacs-org-chrome-refresh-headings)
      (search-forward "Read")
      (org-return)
      (should (equal (buffer-string) "**** Read          :work:\nthis\n")))
    (org-presentation-edit-tests--with "**** Read          :work:\nthis\n"
      (romacs-org-chrome-refresh-headings)
      (forward-line)
      (org-delete-indentation nil)
      (should (equal (buffer-string) "**** Read this     :work:\n")))))

(ert-deftest org-presentation-edit-stay-inside-emphasis ()
  (org-presentation-edit-tests--with "a *bold* b\n"
    (goto-char 5)
    (romacs-org-chrome--update-reveal)
    (should-not (get-text-property 3 'invisible))
    (insert "x")
    (font-lock-flush)
    (font-lock-ensure)
    (forward-char)
    (romacs-org-chrome--update-reveal)
    (should-not (get-text-property 3 'invisible))
    (should-not (get-text-property 9 'invisible))
    (goto-char (point-max))
    (romacs-org-chrome--update-reveal)
    (should (get-text-property 3 'invisible))
    (should (get-text-property 9 'invisible))))

(ert-deftest org-presentation-edit-return-to-compact-closer ()
  (org-presentation-edit-tests--with "#+begin_quote\nText\n#+end_quote\n\nNext\n"
    (forward-line 2)
    (let ((close (point)))
      (should (equal " " (get-text-property (line-end-position) 'display)))
      (org-presentation-blocks--reveal)
      (should-not (get-text-property close 'display))
      (forward-line)
      (org-presentation-blocks--reveal)
      (should-not (get-text-property close 'display))
      (forward-line)
      (org-presentation-blocks--reveal)
      (should (equal " " (get-text-property close 'display)))
      (should-not (get-text-property (1- (point)) 'display)))))

(ert-deftest org-presentation-edit-tags-after-tab ()
  (let ((org-tags-column 20))
    (org-presentation-edit-tests--with "* A\tB :x:\n"
      (org-align-tags)
      (should (equal (buffer-string) (concat "* A\tB" (make-string 11 ?\s) ":x:\n"))))))

(ert-deftest org-presentation-edit-paragraph-after-closer ()
  (org-presentation-edit-tests--with "#+begin_quote\nText\n#+end_quote\n\nNext\n"
    (forward-line 3)
    (let ((newline (1- (point))))
      (should (get-text-property newline 'display))
      (org-presentation-blocks--reveal)
      (insert "AboveCode")
      (org-presentation-blocks--reveal)
      (font-lock-fontify-region (line-beginning-position) (line-end-position))
      (should-not (get-text-property newline 'display)))))

(ert-deftest org-presentation-edit-attribute-label ()
  (org-presentation-edit-tests--with "Intro\n#+ATTR_HTML: :width 100%\n[[file:plot.svg]]\n"
    (forward-line)
    (should (equal (get-text-property (point) 'display) "HTML"))
    (org-presentation-blocks--reveal)
    (should-not (get-text-property (point) 'display))
    (should (looking-at-p "#[+]ATTR_HTML: :width 100%"))))

(ert-deftest org-presentation-edit-arrow-follows-text ()
  (org-presentation-edit-tests--with "a -> b\n"
    (buffer-enable-undo)
    (should (equal (get-text-property 3 'display) "→"))
    (delete-region 4 5)
    (font-lock-ensure)
    (should-not (get-text-property 3 'display))
    (primitive-undo 1 buffer-undo-list)
    (font-lock-ensure)
    (should (equal (get-text-property 3 'display) "→"))
    (put-text-property 3 5 'display "foreign")
    (font-lock-flush)
    (font-lock-ensure)
    (should (equal (get-text-property 3 'display) "foreign"))))

(ert-deftest org-presentation-edit-reveal-does-not-hide-plain-text ()
  (org-presentation-edit-tests--with "a *bold* b\n"
    (goto-char 5)
    (romacs-org-chrome--update-reveal)
    (delete-region 3 4)
    (font-lock-ensure)
    (goto-char (point-max))
    (romacs-org-chrome--update-reveal)
    (should-not (text-property-not-all 1 (point-max) 'invisible nil))))

(ert-deftest org-presentation-edit-metadata-at-point ()
  (org-presentation-edit-tests--with "  #+title: Read me\n#+author: A\n"
    (buffer-enable-undo)
    (goto-char 5)
    (org-presentation-blocks--reveal)
    (should-not (get-text-property 3 'display))
    (should (equal (get-text-property (line-beginning-position 2) 'display) "Author "))
    (forward-line)
    (org-presentation-blocks--reveal)
    (should-not (get-text-property (point) 'display))
    (should (equal (get-text-property 3 'display) ""))
    (should-not (get-text-property 2 'display))
    (should-not buffer-undo-list)))

(ert-deftest org-presentation-edit-release-while-narrowed ()
  (org-presentation-edit-tests--with
      "* Head\na -> b\n#+begin_example\nText\n#+end_example\n* Second\nBody\n"
    (buffer-enable-undo)
    (search-forward "* Second")
    (let ((pos (point)))
      (save-restriction
        (narrow-to-region (line-beginning-position) (point-max))
        (let ((low (point-min)))
          (setq-local org-presentation nil)
          (org-display-refresh)
          (should (= (point-min) low))
          (should (= (point) pos))))
      (font-lock-ensure)
      (should-not buffer-undo-list)
      (should-not (text-property-not-all 1 pos 'display nil))
      (goto-char 1)
      (search-forward "Text")
      (should-not (memq 'romacs-org-chrome-src-band
                        (ensure-list (get-text-property (1- (point)) 'face)))))))

(provide 'org-presentation-edit-tests)
;;; org-presentation-edit-tests.el ends here
