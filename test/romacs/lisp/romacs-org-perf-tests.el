;;; romacs-org-perf-tests.el --- Org typing stays O(1) and keeps Org's behaviour  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; Org's typing commands skip their parse on plain prose, and the Romacs
;; Org chrome and table surfaces do per-key work bounded by point's line:
;; these tests hold each short cut to the behaviour of the long way.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'org)
(require 'org-table)
(require 'romacs-org-modern)
(require 'romacs-org-chrome)
(require 'romacs-org-table)

(defmacro romacs-org-perf-tests--in-org (text &rest body)
  "Run BODY in an Org buffer holding TEXT, `romacs-org-modern-mode' on."
  (declare (indent 1))
  `(let ((was romacs-org-modern-mode))
     (unwind-protect
         (progn
           (romacs-org-modern-mode 1)
           (with-temp-buffer
             (insert ,text)
             (org-mode)
             (goto-char (point-min))
             ,@body))
       (romacs-org-modern-mode (if was 1 -1)))))

(defun romacs-org-perf-tests--type (string)
  "Type STRING with `org-self-insert-command', one key per character."
  (dolist (c (append string nil))
    (let ((last-command-event c) (this-command 'org-self-insert-command))
      (call-interactively #'org-self-insert-command)
      (setq last-command 'org-self-insert-command))))

(defun romacs-org-perf-tests--parses (thunk)
  "Call THUNK; return how many times it asked Org for an element."
  (let ((count 0))
    (cl-letf* ((at (symbol-function 'org-element-at-point))
               (context (symbol-function 'org-element-context))
               ((symbol-function 'org-element-at-point)
                (lambda (&rest args) (cl-incf count) (apply at args)))
               ((symbol-function 'org-element-context)
                (lambda (&rest args) (cl-incf count) (apply context args))))
      (funcall thunk))
    count))

(defun romacs-org-perf-tests--command (&optional command)
  "Run point's `post-command-hook' as after COMMAND."
  (let ((this-command (or command 'next-line)))
    (run-hooks 'pre-command-hook)
    (run-hooks 'post-command-hook)))

;;;; org-self-insert-command

(ert-deftest romacs-org-perf-self-insert-on-prose ()
  "Prose typing inserts and clusters undo as Org always did."
  (let ((org-self-insert-cluster-for-undo t))
    (romacs-org-perf-tests--in-org "Some prose\n"
      (end-of-line)
      (buffer-enable-undo)
      (romacs-org-perf-tests--type " typed")
      (should (equal (buffer-string) "Some prose typed\n"))
      (should (> org-self-insert-command-undo-counter 1)))))

(ert-deftest romacs-org-perf-self-insert-in-tables ()
  "A table field with room is overwritten, and a blanked field after
`org-cycle' auto-blanks, as `org-at-table-p' decides."
  (romacs-org-perf-tests--in-org "| a    | b |\n| c | d |\n"
    (search-forward "a")
    (romacs-org-perf-tests--type "x")
    (should (equal (buffer-substring (line-beginning-position) (line-end-position)) "| ax   | b |"))
    (let ((org-table-auto-blank-field t) (last-command 'org-cycle))
      (forward-line 1)
      (search-forward "| ")
      (let ((last-command-event ?z)) (org-self-insert-command 1))
      (should (string-prefix-p "| z" (buffer-substring (line-beginning-position) (line-end-position))))
      (should-not (string-match-p "c" (buffer-substring (line-beginning-position) (line-end-position)))))))

(ert-deftest romacs-org-perf-self-insert-aligns-tags ()
  "Typing in a tagged headline realigns its tags; so does the star that
makes a line a headline."
  (let ((org-auto-align-tags t) (org-tags-column -30))
    (romacs-org-perf-tests--in-org "* Head :tag:\n"
      (search-forward "Head")
      (romacs-org-perf-tests--type "ing")
      (let ((typed (buffer-string)))
        (erase-buffer)
        (insert "* Heading :tag:\n")
        (goto-char (point-min))
        (org-align-tags)
        (should (equal typed (buffer-string)))))
    (romacs-org-perf-tests--in-org " Head :tag:\n"
      (romacs-org-perf-tests--type "*")
      (should (equal (buffer-substring 1 (line-end-position))
                     (with-temp-buffer
                       (org-mode)
                       (insert "* Head :tag:")
                       (org-align-tags)
                       (buffer-string)))))))

(ert-deftest romacs-org-perf-self-insert-speed-commands ()
  "A speed key at a headline's start still runs its command."
  (let ((org-use-speed-commands t))
    (romacs-org-perf-tests--in-org "* One\ntext\n* Two\n"
      (let ((last-command-event ?n)
            (this-command 'org-self-insert-command))
        (cl-letf (((symbol-function 'this-command-keys-vector) (lambda () [?n])))
          (call-interactively #'org-self-insert-command)))
      (should (equal (buffer-string) "* One\ntext\n* Two\n"))
      (should (looking-at-p "\\* Two")))))

;;;; org-return

(ert-deftest romacs-org-perf-return-on-prose-skips-the-parse ()
  "RET on prose inserts its newline without asking for an element."
  (romacs-org-perf-tests--in-org "Plain prose here\n"
    (search-forward "prose")
    (should (zerop (romacs-org-perf-tests--parses #'org-return)))
    (should (equal (buffer-string) "Plain prose\n here\n"))
    (end-of-line)
    (should (zerop (romacs-org-perf-tests--parses #'org-return)))
    (should (equal (buffer-string) "Plain prose\n here\n\n"))))

(ert-deftest romacs-org-perf-return-in-tables-headings-and-lists ()
  "Tables, headlines and list items keep Org's own RET."
  (romacs-org-perf-tests--in-org "| a | b |\n| c | d |\n"
    (search-forward "a")
    (should (> (romacs-org-perf-tests--parses #'org-return) 0))
    (should (= (line-number-at-pos) 2))
    (should (looking-at-p "c "))
    (should (equal (count-lines (point-min) (point-max)) 2)))
  (let ((org-auto-align-tags nil))
    (romacs-org-perf-tests--in-org "* Head line :tag:\n"
      (search-forward "Head")
      (org-return)
      (should (equal (buffer-string) "* Head      :tag:\nline\n"))))
  (romacs-org-perf-tests--in-org "- item text\n  more text\n"
    (search-forward "item")
    (should-not (org--return-plain-p))
    (forward-line 1)
    (search-forward "more")
    (should-not (org--return-plain-p))
    (end-of-line)
    (should (org--return-plain-p))))

(ert-deftest romacs-org-perf-return-follows-links ()
  "With `org-return-follows-link', RET on a link, a timestamp or a radio
target still opens it."
  (let ((org-return-follows-link t) (opened 0))
    (cl-letf (((symbol-function 'org-open-at-point) (lambda (&rest _) (interactive) (cl-incf opened))))
      (romacs-org-perf-tests--in-org "See [[https://orgmode.org][Org]] now\n"
        (search-forward "Or")
        (org-return)
        (should (= opened 1))
        (should (equal (buffer-string) "See [[https://orgmode.org][Org]] now\n")))
      (romacs-org-perf-tests--in-org "Due <2026-12-10 Thu> here\n"
        (search-forward "2026")
        (org-return)
        (should (= opened 2)))
      (romacs-org-perf-tests--in-org "Plain prose\n"
        (search-forward "Plain")
        (should (org--return-plain-p))
        (setq-local org-target-link-regexp "\\<prose\\>")
        (should-not (org--return-plain-p))))))

;; L1-01: a bracket link's description may span lines with no bracket.
(ert-deftest romacs-org-perf-return-follows-a-multiline-link ()
  "RET on the middle line of a multi-line bracket link opens it; a
paragraph after the link is plain again."
  (let ((org-return-follows-link t) (opened 0))
    (cl-letf (((symbol-function 'org-open-at-point) (lambda (&rest _) (interactive) (cl-incf opened))))
      (romacs-org-perf-tests--in-org "[[https://orgmode.org][line one\nline two\nline three]]\n\nAfter it\n"
        (search-forward "line tw")
        (should-not (org--return-plain-p))
        (org-return)
        (should (= opened 1))
        (should (string-prefix-p "[[https://orgmode.org][line one\nline two\n" (buffer-string)))
        (search-forward "After")
        (should (org--return-plain-p))))))

;;;; romacs-org-chrome

(ert-deftest romacs-org-perf-chrome-block-typing ()
  "No per-line overlays, delayed rebuild or cap changes when editing."
  (romacs-org-perf-tests--in-org
      (concat "#+begin_quote\n" (apply #'concat (make-list 500 "word\n")) "#+end_quote\n")
    (font-lock-ensure)
    (forward-line 250)
    (insert "more")
    (romacs-org-perf-tests--command 'self-insert-command)
    (search-forward "#+end_quote")
    (romacs-org-perf-tests--command)
    (should-not romacs-org-chrome--refresh-timer)
    (should-not (cl-some (lambda (ov) (overlay-get ov 'romacs-org-chrome))
                         (overlays-in 1 (point-max))))))

(ert-deftest romacs-org-perf-chrome-level-1-section-cache ()
  "The active level-1 section follows point across sections and edits
without searching while point stays inside it."
  (romacs-org-perf-tests--in-org "#+title: T\n* A\ntext a\n* B\ntext b\n"
    (romacs-org-perf-tests--command)
    (should-not romacs-org-chrome--active-l1)
    (should (romacs-org-chrome--in-active-l1-p))
    (search-forward "text a")
    (romacs-org-perf-tests--command)
    (should (= (marker-position romacs-org-chrome--active-l1) (save-excursion (search-backward "* A"))))
    (cl-letf (((symbol-function 'romacs-org-chrome--l1-section) (lambda () (error "Searched"))))
      (insert "z")
      (romacs-org-perf-tests--command 'self-insert-command))
    (search-forward "text b")
    (romacs-org-perf-tests--command)
    (should (= (marker-position romacs-org-chrome--active-l1) (save-excursion (search-backward "* B"))))
    ;; Typing at the end of the last section keeps the cache.
    (goto-char (point-max))
    (insert "tail")
    (should (romacs-org-chrome--in-active-l1-p))
    ;; A new level-1 heading typed inside the section drops it.
    (insert "\n* C")
    (romacs-org-perf-tests--command 'self-insert-command)
    (should (= (marker-position romacs-org-chrome--active-l1) (line-beginning-position)))
    ;; A character typed before the next heading unmakes it.
    (search-backward "* B")
    (forward-line -1)
    (romacs-org-perf-tests--command)
    (should (romacs-org-chrome--in-active-l1-p))
    (save-excursion (search-forward "* B") (goto-char (match-beginning 0)) (insert "x"))
    (should-not (romacs-org-chrome--in-active-l1-p))))

(ert-deftest romacs-org-perf-chrome-prose-newline-is-not-structural ()
  "Only the insertion of a heading needs chrome to rebuild here.
Plain newlines in prose and source blocks stay local."
  (romacs-org-perf-tests--in-org "* A\ntext a\n#+begin_src c\nx\n#+end_src\n"
    (search-forward "text a")
    (should-not (romacs-org-chrome--structural-change-p (point) (progn (insert "\n") (point)) 0))
    (should-not (romacs-org-chrome--structural-change-p (point) (progn (insert "\n") (point)) 0))
    (should (romacs-org-chrome--structural-change-p (point) (progn (insert "\n* B") (point)) 0))
    (search-forward "x")
    (should-not (romacs-org-chrome--structural-change-p (point) (progn (insert "\n") (point)) 0))))

(ert-deftest romacs-org-perf-chrome-reveal-scans-only-emphasis ()
  "A prose line without emphasis never runs the emphasis scan."
  (let ((org-hide-emphasis-markers t))
    (romacs-org-perf-tests--in-org "* H\nplain words here\n*bold* words\n"
      (font-lock-ensure)
      (search-forward "plain")
      (cl-letf (((symbol-function 'romacs-org-chrome--emphasis-bounds) (lambda (_) (error "Scanned"))))
        (romacs-org-perf-tests--command))
      (search-forward "bol")
      (romacs-org-perf-tests--command)
      (should romacs-org-chrome--reveal-range))))

;;;; romacs-org-table

(defun romacs-org-perf-tests--table-overlay (text)
  "The table overlay on the line holding TEXT."
  (save-excursion
    (goto-char (point-min))
    (search-forward text)
    (cl-find-if (lambda (ov) (overlay-get ov 'romacs-org-table)) (overlays-at (line-beginning-position)))))

(ert-deftest romacs-org-perf-table-crystallize-keeps-other-tables ()
  "Leaving one raw-edited table re-renders it alone: another table's
overlays stay the same live objects."
  (romacs-org-perf-tests--in-org "| a | b |\n|---+---|\n| 1 | 2 |\n\nprose\n\n| c | d |\n| 3 | 4 |\n"
    (let ((other (romacs-org-perf-tests--table-overlay "| 3")))
      (should other)
      (search-forward "| 1")
      (insert "0")
      (should-not (romacs-org-perf-tests--table-overlay "| a"))
      (search-forward "prose")
      (romacs-org-perf-tests--command)
      (should (romacs-org-perf-tests--table-overlay "| a"))
      (should (eq other (romacs-org-perf-tests--table-overlay "| 3")))
      (should (overlay-buffer other)))))

(ert-deftest romacs-org-perf-table-prose-typing-arms-nothing ()
  "Typing prose arms no table refresh; opening a table raw after edits
above it clears that table's overlays alone."
  (romacs-org-perf-tests--in-org "prose\n\n| a | b |\n\n| c | d |\n"
    (end-of-line)
    (insert "more prose")
    (should-not romacs-org-table--refresh-timer)
    (should-not (romacs-org-table--overlay-at (point)))
    (insert "\nyet another line of prose\n")
    (when (timerp romacs-org-table--refresh-timer) (cancel-timer romacs-org-table--refresh-timer))
    (goto-char (point-min))
    (search-forward "| c")
    (romacs-org-table-toggle-raw)
    (should-not (romacs-org-perf-tests--table-overlay "| c"))
    (should (romacs-org-perf-tests--table-overlay "| a"))))

(ert-deftest romacs-org-perf-table-row-end-and-mode-menu ()
  "A rendered row is found at its end too, and the mode menu leaves the
table rendered."
  (romacs-org-perf-tests--in-org "| a | b |\n| c | d |\n"
    (end-of-line)
    (should (romacs-org-table--overlay-at (point)))
    (let ((this-command 'romacs-mode-menu))
      (run-hooks 'pre-command-hook))
    (should-not romacs-org-table--editing)
    (should (romacs-org-perf-tests--table-overlay "| a"))
    (romacs-org-table-toggle-raw)
    (should romacs-org-table--editing)
    (should-not (romacs-org-perf-tests--table-overlay "| a"))))

;; L1-02: a raw table split in two renders both halves on leaving.
(ert-deftest romacs-org-perf-table-split-renders-both-halves ()
  "RET at a row's start splits a raw table; leaving renders both parts."
  (romacs-org-perf-tests--in-org "| a | b |\n| c | d |\n\nprose\n"
    (search-forward "| c")
    (beginning-of-line)
    (let ((this-command 'org-return))
      (run-hooks 'pre-command-hook)
      (org-return)
      (run-hooks 'post-command-hook))
    (should (equal (buffer-substring 1 21) "| a | b |\n\n| c | d |"))
    (should romacs-org-table--editing)
    (search-forward "prose")
    (romacs-org-perf-tests--command)
    (should-not romacs-org-table--editing)
    (should (romacs-org-perf-tests--table-overlay "| a"))
    (should (romacs-org-perf-tests--table-overlay "| c"))))

;; L1-03: turning the mode off while narrowed leaves no overlay behind.
(ert-deftest romacs-org-perf-table-mode-off-while-narrowed ()
  "Turning `romacs-org-table-mode' off in a narrowed buffer clears every table."
  (romacs-org-perf-tests--in-org "| a | b |\n\nprose\n\n| c | d |\n"
    (should (romacs-org-perf-tests--table-overlay "| c"))
    (narrow-to-region (point-min) (line-end-position))
    (romacs-org-table-mode -1)
    (widen)
    (should-not (cl-some (lambda (ov) (overlay-get ov 'romacs-org-table))
                         (overlays-in (point-min) (point-max))))))

(ert-deftest romacs-org-perf-table-inside-a-block-stays-raw ()
  "A table edited inside a `#+begin_' block is not rendered on leaving."
  (romacs-org-perf-tests--in-org "#+begin_example\n| a | b |\n#+end_example\nprose\n"
    (search-forward "| a")
    (insert "z")
    (should romacs-org-table--editing)
    (search-forward "prose")
    (romacs-org-perf-tests--command)
    (should-not romacs-org-table--editing)
    (should-not (romacs-org-perf-tests--table-overlay "| az"))))

(ert-deftest romacs-org-perf-return-multiline-link-with-brackets ()
  "RET follows a multiline bracket link even when an earlier line ends in `[FILE]'."
  (romacs-org-perf-tests--in-org "[[https://example.org][Arguments [FILE]\ncontinuation\nend]]\n"
    (let ((org-return-follows-link t) opened)
      (search-forward "contin")
      (cl-letf (((symbol-function 'org-open-at-point) (lambda (&rest _) (interactive) (setq opened t))))
        (org-return))
      (should opened)
      (should (equal (buffer-string) "[[https://example.org][Arguments [FILE]\ncontinuation\nend]]\n")))))

(provide 'romacs-org-perf-tests)
;;; romacs-org-perf-tests.el ends here
