;;; org-typing.el --- scaling probe  -*- lexical-binding: t -*-

;; Words typed in the middle of an Org document with `org-presentation'
;; enabled, each step a word and a space through `org-self-insert-command'
;; and the hooks a key runs, each followed by a frame.  The document is
;; N lines of sections, each a level-1 and a level-2 headline, prose with
;; emphasis, a source block and a table: what a key does follows the line
;; and the section it edits, never how many headings, blocks and tables
;; the buffer holds.  A step that walked the buffer's blocks or searched
;; back for its section grows with N (exponent 0.83 when they did).  An
;; exponent rather than a slope: a step's collection marks every overlay
;; the chrome keeps, which a 4N document has more of.
(defvar org-presentation)
(defvar org-display--active)

(scaling-probe org-typing :gui t :n 1100 :k 4 :steps 20 :budget 0.1
  :setup (progn
           (require 'org)
           (setq org-presentation t)
           (with-current-buffer (switch-to-buffer (get-buffer-create "scaling-org.org"))
             (erase-buffer)
             (insert "#+title: Scaling\n")
             (let ((i 0))
               (while (< (count-lines (point-min) (point-max)) n)
                 (insert (format "* Section %d :tag:\n** Part %d\n" i i))
                 (dotimes (j 8)
                   (insert (format "Line %d of *some* ordinary prose -> text, about sixty bytes.\n" j)))
                 (insert "#+begin_src emacs-lisp\n(+ 1 2)\n#+end_src\n| a | b |\n|---+---|\n| 1 | 2 |\n\n")
                 (setq i (1+ i))))
             (org-mode)
             (unless (bound-and-true-p org-display--active)
               (error "org-typing: Org presentation is not active (org-display--active is %s)"
                      (if (boundp 'org-display--active) org-display--active "unbound")))
             (goto-char (/ (point-max) 2))
             (re-search-forward "^Line 3 ")
             (end-of-line)
             (recenter)
             ;; Point has moved to its section: what that costs is no key's.
             (run-hooks 'post-command-hook)
             (current-buffer)))
  :body (with-current-buffer it
          (dolist (c (append "typo " nil))
            (let ((last-command-event c) (this-command 'org-self-insert-command))
              (run-hooks 'pre-command-hook)
              (call-interactively #'org-self-insert-command)
              (run-hooks 'post-command-hook)
              (setq last-command 'org-self-insert-command)))))
