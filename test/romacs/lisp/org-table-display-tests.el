;;; org-table-display-tests.el --- Org tables fitted to each window  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; Every window showing an Org buffer gets table rows fitted to its own
;; width, through the `window' overlay property, and the buffer's text and
;; undo stay untouched.  These tests drive `org-table-display--setup' and
;; `--teardown' directly, without the rest of Org's presentation.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'org)
(require 'org-table-display)

(defvar org-display--active)

(defmacro org-table-display-tests--with (text &rest body)
  "Run BODY in a lone window on a new Org buffer holding TEXT, tables set up."
  (declare (indent 1))
  `(let ((buf (generate-new-buffer "otd.org")))
     (save-window-excursion
       (unwind-protect
           (progn
             (delete-other-windows)
             (switch-to-buffer buf)
             (insert ,text)
             (let ((org-mode-hook nil)) (org-mode))
             (setq-local org-display--active t)
             (org-table-display--setup)
             (goto-char (point-min))
             ,@body)
         (when (buffer-live-p buf)
           (with-current-buffer buf (org-table-display--teardown))
           (kill-buffer buf))))))

(defun org-table-display-tests--ovs (&optional window)
  "The table overlays of the current buffer, only WINDOW's when non-nil."
  (save-restriction
    (widen)
    (romacs-org-table--overlays-in (point-min) (point-max) window)))

(defun org-table-display-tests--on (text window)
  "WINDOW's table overlay on the first line holding TEXT."
  (save-excursion
    (goto-char (point-min))
    (search-forward text)
    (romacs-org-table--overlay-at (line-beginning-position) window)))

(defun org-table-display-tests--widest (window)
  "The widest display line among WINDOW's table rows."
  (cl-loop for ov in (org-table-display-tests--ovs window)
           for disp = (overlay-get ov 'display)
           when (stringp disp)
           maximize (cl-loop for line in (split-string disp "\n") maximize (string-width line))))

(defun org-table-display-tests--same (a b)
  "Non-nil when overlay lists A and B hold the same live objects."
  (and (cl-every #'overlay-buffer a) (seq-set-equal-p a b #'eq)))

(defun org-table-display-tests--command (&optional command)
  "Run the command hooks as around COMMAND."
  (let ((this-command (or command 'next-line)))
    (run-hooks 'pre-command-hook)
    (run-hooks 'post-command-hook)))

(defconst org-table-display-tests--wide
  (concat "| Name | Description that runs long enough to wrap in a narrow pane | N |\n"
          "|------+------------------------------------------------------------+---|\n"
          "| a    | a fairly long cell of prose that should wrap when narrow  | 1 |\n"
          "| b    | short                                                      | 22 |\n")
  "A table wider than a half-width window.")

(ert-deftest org-table-display-scroll-inside-table-and-source ()
  "A clipped table keeps its column layout and offscreen fences stay effective."
  (org-table-display-tests--with
      (concat "| widest | col |\n" (apply #'concat (make-list 160 "| X | Y |\n"))
              "#+begin_src text\n" (make-string 120 ?\n) "| raw |\n#+end_src\n")
    (let* ((w (selected-window))
           (layout (lambda () (plist-get (overlay-get (romacs-org-table--overlay-at (point) w)
                                                      'romacs-org-table-meta)
                                         :widths)))
           (first (funcall layout)))
      (should first)
      (forward-line 100)
      (set-window-start w (point))
      (run-window-scroll-functions w)
      (should (equal first (funcall layout)))
      (should (<= (length (org-table-display-tests--ovs w)) (+ 16 (window-body-height w))))
      (search-forward "| raw")
      (beginning-of-line)
      (set-window-start w (point))
      (run-window-scroll-functions w)
      (should-not (org-table-display-tests--ovs w)))))

(ert-deftest org-table-display-indexed-block-context ()
  "Structural lookup returns character positions and defers on incomplete blocks."
  (org-table-display-tests--with "λβ\n#+begin_src text\n| raw |\n#+end_src\n| real |\n"
    (search-forward "| raw")
    (should (= 4 (romacs-org--heading-nav 'block-start (line-beginning-position))))
    (should (romacs-org-table--in-block-p (line-beginning-position)))
    (search-forward "| real")
    (should-not (romacs-org--heading-nav 'block-start (line-beginning-position)))
    (forward-line -1)
    (delete-region (point) (line-end-position))
    (forward-line 1)
    (should (eq 'fallback (romacs-org--heading-nav 'block-start (point))))
    (should (romacs-org-table--in-block-p (point)))))

(ert-deftest org-table-display-scroll-reuses-widths-and-index ()
  "Repeated scrolls across a large table only visit the requested rows."
  (dolist (n '(128 512))
    (org-table-display-tests--with
        (concat (make-string n ?\n) (apply #'concat (make-list n "| X | Y |\n")))
      (forward-line n)
      (set-window-start nil (point))
      (run-window-scroll-functions (selected-window))
      (let ((layout (car romacs-org-table--layouts))
            (visits 0)
            (render (symbol-function 'romacs-org-table--make-overlay)))
        (should layout)
        (cl-letf (((symbol-function 'romacs-org-table--prepare)
                   (lambda (&rest _) (ert-fail "remeasured unchanged table")))
                  ((symbol-function 'romacs-org-table--in-block-p)
                   (lambda (&rest _) (ert-fail "rescanned unchanged table")))
                  ((symbol-function 'romacs-org-table--make-overlay)
                   (lambda (&rest args) (cl-incf visits) (apply render args))))
          (forward-line (/ n 2))
          (set-window-start nil (point))
          (run-window-scroll-functions (selected-window))
          (should (<= 1 visits (+ 16 (window-body-height))))
          (should (eq layout (car romacs-org-table--layouts))))
        (insert "x")
        (romacs-org-table-refresh)
        (should-not (memq layout romacs-org-table--layouts))))))

;;;; Per-window fitting

(ert-deftest org-table-display-fits-each-window-to-its-width ()
  "Two windows on one buffer each get rows fitted to their own width."
  (org-table-display-tests--with org-table-display-tests--wide
    (let* ((w1 (selected-window)) (w2 (split-window w1 30 'right)))
      (romacs-org-table--sync)
      (should (org-table-display-tests--ovs w1))
      (should (org-table-display-tests--ovs w2))
      (dolist (w (list w1 w2))
        (should (<= (org-table-display-tests--widest w) (window-body-width w))))
      (should (< (org-table-display-tests--widest w1) (org-table-display-tests--widest w2)))
      (search-forward "| a")
      (should-not (equal (get-char-property (point) 'display w1)
                         (get-char-property (point) 'display w2)))
      (should (equal (sort (mapcar #'cdr romacs-org-table--views) #'<)
                     (sort (list (window-body-width w1) (window-body-width w2)) #'<))))))

(ert-deftest org-table-display-resizing-one-window-keeps-the-others ()
  "Resizing a window re-fits its rows alone: another view's overlays stay."
  (org-table-display-tests--with org-table-display-tests--wide
    (let* ((w1 (selected-window))
           (w3 (split-window w1 nil 'right))
           (mid (split-window w1 nil 'right))
           (other (get-buffer-create " otd-other")))
      (unwind-protect
          (progn
            (set-window-buffer mid other)
            (romacs-org-table--sync)
            (let ((kept (org-table-display-tests--ovs w3))
                  (width (window-body-width w3))
                  (old (org-table-display-tests--ovs w1)))
              (window-resize w1 6 t)
              (should (= width (window-body-width w3)))
              (romacs-org-table--windows-changed nil)
              (should (org-table-display-tests--same kept (org-table-display-tests--ovs w3)))
              (should-not (cl-some #'overlay-buffer old))
              (should (= (alist-get w1 romacs-org-table--views) (window-body-width w1)))
              (should (<= (org-table-display-tests--widest w1) (window-body-width w1)))))
        (kill-buffer other)))))

(ert-deftest org-table-display-new-split-and-deleted-window ()
  "A new split gets its own rows; a deleted window's rows go."
  (org-table-display-tests--with org-table-display-tests--wide
    (let* ((w1 (selected-window)) (kept (org-table-display-tests--ovs w1))
           (w2 (split-window-below))
           (shown (org-table-display-tests--ovs w2)))
      ;; Splitting runs the scroll hook before the window-state hook.
      (should shown)
      (romacs-org-table--windows-changed nil)
      (should (org-table-display-tests--same shown (org-table-display-tests--ovs w2)))
      (should (org-table-display-tests--same kept (org-table-display-tests--ovs w1)))
      (should (= (length kept) (length (org-table-display-tests--ovs w2))))
      (delete-window w2)
      (romacs-org-table--windows-changed nil)
      (should-not (org-table-display-tests--ovs w2))
      (should-not (assq w2 romacs-org-table--views))
      (should (org-table-display-tests--same kept (org-table-display-tests--ovs w1))))))

(ert-deftest org-table-display-hidden-buffer-renders-when-shown ()
  "A buffer no window shows holds no rows; showing it fits them."
  (org-table-display-tests--with "| a | b |\n| 1 | 2 |\n"
    (let ((buf (current-buffer)) (w (selected-window)))
      (switch-to-buffer (get-buffer-create "*scratch*"))
      (romacs-org-table--windows-changed nil)
      (with-current-buffer buf
        (should-not (org-table-display-tests--ovs))
        (should-not romacs-org-table--views))
      (switch-to-buffer buf)
      (romacs-org-table--windows-changed nil)
      (should (org-table-display-tests--on "| 1" w)))))

(ert-deftest org-table-display-setup-in-undisplayed-buffer ()
  "Setting up a buffer no window shows renders nothing until shown."
  (let ((buf (generate-new-buffer "otd-hidden.org")))
    (unwind-protect
        (with-current-buffer buf
          (insert "| a | b |\n")
          (let ((org-mode-hook nil)) (org-mode))
          (setq-local org-display--active t)
          (org-table-display--setup)
          (should-not (org-table-display-tests--ovs))
          (save-window-excursion
            (switch-to-buffer buf)
            (romacs-org-table--windows-changed nil)
            (should (org-table-display-tests--ovs (selected-window)))))
      (with-current-buffer buf (org-table-display--teardown))
      (kill-buffer buf))))

(ert-deftest org-table-display-narrowing ()
  "Narrowing neither hides tables outside it from fitting nor from teardown."
  (org-table-display-tests--with "| a | b |\n\nprose\n\n| c | d |\n"
    (narrow-to-region (point-min) (line-end-position))
    (romacs-org-table-refresh)
    (widen)
    (should (org-table-display-tests--on "| c" (selected-window)))
    (narrow-to-region (point-min) (line-end-position))
    (org-table-display--teardown)
    (widen)
    (should-not (org-table-display-tests--ovs))))

(ert-deftest org-table-display-indirect-clone-owns-its-views ()
  "An indirect clone drops copied state, fits its own windows, and leaves
the base's rows alone; an edit in it re-fits the base on idle."
  (org-table-display-tests--with "| a | b |\n| 1 | 2 |\n"
    (let* ((base (current-buffer))
           (w1 (selected-window))
           (kept (org-table-display-tests--ovs w1))
           (clone (clone-indirect-buffer "otd-clone.org" nil)))
      (unwind-protect
          (let ((w2 (split-window-below)))
            (with-current-buffer clone
              (should (eq romacs-org-table--owner clone))
              (should-not (org-table-display-tests--ovs)))
            (set-window-buffer w2 clone)
            (romacs-org-table--windows-changed nil)
            (with-current-buffer clone
              (should (org-table-display-tests--ovs w2))
              (should (cl-every (lambda (ov) (eq (overlay-get ov 'window) w2))
                                (org-table-display-tests--ovs))))
            (should (org-table-display-tests--same kept (org-table-display-tests--ovs)))
            (with-current-buffer clone
              (goto-char (point-min))
              (search-forward "| 1")
              (insert "Z"))
            (let ((timer (buffer-local-value 'romacs-org-table--refresh-timer base)))
              (should (timerp timer))
              (apply (timer--function timer) (timer--args timer))
              (cancel-timer timer))
            (should (string-match-p "1Z" (overlay-get (org-table-display-tests--on "| 1Z" w1) 'display))))
        (with-current-buffer clone (org-table-display--teardown))
        (kill-buffer clone)))))

;;;; Raw editing

(ert-deftest org-table-display-raw-edit-in-two-windows ()
  "Editing a table opens it raw in every window; leaving re-fits both."
  (org-table-display-tests--with "| a | b |\n| 1 | 2 |\n\nprose\n\n| c | d |\n"
    (let ((w1 (selected-window)) (w2 (split-window-below)))
      (romacs-org-table--sync)
      (search-forward "| 1")
      (let ((this-command 'org-self-insert-command)) (run-hooks 'pre-command-hook))
      (should romacs-org-table--editing)
      (dolist (w (list w1 w2))
        (should-not (org-table-display-tests--on "| a" w))
        (should (org-table-display-tests--on "| c" w)))
      (insert "0")
      (run-hooks 'post-command-hook)
      (should romacs-org-table--editing)
      (search-forward "prose")
      (org-table-display-tests--command)
      (should-not romacs-org-table--editing)
      (dolist (w (list w1 w2))
        (should (string-match-p "10" (overlay-get (org-table-display-tests--on "| 10" w) 'display)))))))

(ert-deftest org-table-display-crystallize-keeps-other-tables ()
  "Leaving one raw-edited table re-renders it alone."
  (org-table-display-tests--with "| a | b |\n|---+---|\n| 1 | 2 |\n\nprose\n\n| c | d |\n| 3 | 4 |\n"
    (let* ((w (selected-window)) (other (org-table-display-tests--on "| 3" w)))
      (should other)
      (search-forward "| 1")
      (insert "0")
      (should-not (org-table-display-tests--on "| a" w))
      (search-forward "prose")
      (org-table-display-tests--command)
      (should (org-table-display-tests--on "| a" w))
      (should (eq other (org-table-display-tests--on "| 3" w))))))

(ert-deftest org-table-display-prose-typing-arms-nothing ()
  "Typing prose arms no refresh; opening a table raw clears it alone."
  (org-table-display-tests--with "prose\n\n| a | b |\n\n| c | d |\n"
    (end-of-line)
    (insert "more prose")
    (should-not romacs-org-table--refresh-timer)
    (should-not (romacs-org-table--overlay-at (point)))
    (search-forward "| c")
    (romacs-org-table-toggle-raw)
    (should-not (org-table-display-tests--on "| c" (selected-window)))
    (should (org-table-display-tests--on "| a" (selected-window)))))

(ert-deftest org-table-display-row-end-and-mode-menu ()
  "A row is found at its end too, and the mode menu leaves it rendered."
  (org-table-display-tests--with "| a | b |\n| c | d |\n"
    (end-of-line)
    (should (romacs-org-table--overlay-at (point)))
    (let ((this-command 'romacs-mode-menu)) (run-hooks 'pre-command-hook))
    (should-not romacs-org-table--editing)
    (romacs-org-table-toggle-raw)
    (should romacs-org-table--editing)
    (should-not (org-table-display-tests--on "| a" (selected-window)))))

(ert-deftest org-table-display-split-renders-both-halves ()
  "RET at a row's start splits a raw table; leaving renders both parts."
  (org-table-display-tests--with "| a | b |\n| c | d |\n\nprose\n"
    (search-forward "| c")
    (beginning-of-line)
    (let ((this-command 'org-return))
      (run-hooks 'pre-command-hook)
      (org-return)
      (run-hooks 'post-command-hook))
    (should (equal (buffer-substring-no-properties 1 21) "| a | b |\n\n| c | d |"))
    (should romacs-org-table--editing)
    (search-forward "prose")
    (org-table-display-tests--command)
    (should-not romacs-org-table--editing)
    (should (org-table-display-tests--on "| a" (selected-window)))
    (should (org-table-display-tests--on "| c" (selected-window)))))

(ert-deftest org-table-display-table-in-block-stays-raw ()
  "A table inside a `#+begin_' block is never rendered."
  (org-table-display-tests--with "#+begin_example\n| a | b |\n#+end_example\nprose\n"
    (should-not (org-table-display-tests--ovs))
    (search-forward "| a")
    (insert "z")
    (search-forward "prose")
    (org-table-display-tests--command)
    (should-not (org-table-display-tests--ovs))))

;; Review r1: a table merged into the raw one goes raw too.
(ert-deftest org-table-display-merged-table-goes-raw ()
  "Joining the next table to a raw one clears the joined rows."
  (org-table-display-tests--with "| a |\n\n| b |\n"
    (end-of-line)
    (romacs-org-table-toggle-raw)
    (delete-char 1)
    (should (equal (buffer-substring-no-properties 1 (point-max)) "| a |\n| b |\n"))
    (should-not (org-table-display-tests--on "| b" (selected-window)))))

;; Review r1: narrowing never cuts a raw table short.
(ert-deftest org-table-display-raw-while-narrowed ()
  "Opening a table raw inside a narrowing opens all of it."
  (org-table-display-tests--with "| a |\n| b |\n| c |\n"
    (forward-line 1)
    (narrow-to-region (point) (line-end-position))
    (romacs-org-table-toggle-raw)
    (widen)
    (should-not (org-table-display-tests--ovs))))

;; Review r1: an idle refresh runs while another table is raw.
(ert-deftest org-table-display-refresh-while-another-table-is-raw ()
  "An edit elsewhere re-fits its table though another one stays raw."
  (org-table-display-tests--with "| a |\n\nprose\n\n| b |\n"
    (romacs-org-table-toggle-raw)
    (search-forward "| b")
    (let ((inhibit-read-only t))
      (save-selected-window
        (with-selected-window (split-window-below)
          (switch-to-buffer (get-buffer-create "*scratch*"))
          (with-current-buffer (window-buffer (previous-window))
            (insert "Z")))))
    (let ((timer romacs-org-table--refresh-timer))
      (should (timerp timer))
      (apply (timer--function timer) (timer--args timer))
      (cancel-timer timer))
    (should romacs-org-table--editing)
    (should-not (org-table-display-tests--on "| a" (selected-window)))
    (should (string-match-p "bZ" (overlay-get (org-table-display-tests--on "| bZ" (selected-window))
                                              'display)))))

;; Review r1: deleting a fence's `#' re-fits the table it enclosed.
(ert-deftest org-table-display-broken-fence-arms-refresh ()
  "Deleting one character of a block fence arms a refresh."
  (org-table-display-tests--with "#+begin_example\n| a |\n#+end_example\n"
    (delete-char 1)
    (should (timerp romacs-org-table--refresh-timer))
    (cancel-timer romacs-org-table--refresh-timer)))

;; Review r2: a narrowing inside a cell keeps the table raw while typing.
(ert-deftest org-table-display-typing-in-a-narrowed-cell-stays-raw ()
  "Typing inside a cell narrowed to keeps the table raw."
  (org-table-display-tests--with "| abc | d |\n\nprose\n"
    (search-forward "ab")
    (narrow-to-region (point) (+ (point) 1))
    (let ((this-command 'org-self-insert-command)) (run-hooks 'pre-command-hook))
    (insert "Z")
    (run-hooks 'post-command-hook)
    (widen)
    (should romacs-org-table--editing)
    (should-not (org-table-display-tests--ovs))))

;; Review r2: deleting a table's only pipe in a sibling re-fits the base.
(ert-deftest org-table-display-sibling-deletion-arms-base-refresh ()
  "Any deletion in an indirect buffer re-fits the buffers sharing its text."
  (org-table-display-tests--with "| abc\n"
    (let* ((base (current-buffer))
           (clone (clone-indirect-buffer "otd-clone2.org" nil)))
      (unwind-protect
          (progn
            (with-current-buffer clone
              (goto-char (point-min))
              (delete-char 1))
            (let ((timer (buffer-local-value 'romacs-org-table--refresh-timer base)))
              (should (timerp timer))
              (apply (timer--function timer) (timer--args timer))
              (cancel-timer timer))
            (should-not (org-table-display-tests--ovs)))
        (with-current-buffer clone (org-table-display--teardown))
        (kill-buffer clone)))))

;;;; Text, undo and lifecycle

(ert-deftest org-table-display-leaves-text-and-undo-alone ()
  "Setup, fitting, fontifying and teardown never touch text, the modified
flag or undo."
  (org-table-display-tests--with org-table-display-tests--wide
    (org-table-display--teardown)
    (should (listp buffer-undo-list))
    (set-buffer-modified-p nil)
    (let ((tick (buffer-chars-modified-tick)) (mod (buffer-modified-tick))
          (undo buffer-undo-list) (text (buffer-string)))
      (org-table-display--setup)
      (split-window-right)
      (romacs-org-table--windows-changed nil)
      (romacs-org-table-refresh)
      (should (= mod (buffer-modified-tick)))
      ;; Faces bump `buffer-modified-tick', as font-lock's do; nothing else.
      (org-table-display--fontify (point-min) (point-max))
      (org-table-display--teardown)
      (should-not (buffer-modified-p))
      (should (= tick (buffer-chars-modified-tick)))
      (should (eq undo buffer-undo-list))
      (should (equal text (buffer-string))))))

(ert-deftest org-table-display-teardown-removes-everything ()
  "Teardown drops overlays, hooks, the registry entry and the face remap."
  (org-table-display-tests--with "| a | b |\n"
    (should (memq (current-buffer) romacs-org-table--buffers))
    (should romacs-org-table--raw-remap)
    (org-table-display--teardown)
    (should-not (org-table-display-tests--ovs))
    (should-not (memq (current-buffer) romacs-org-table--buffers))
    (should-not romacs-org-table--raw-remap)
    (should-not (memq #'romacs-org-table--post-command post-command-hook))
    (should-not (memq #'romacs-org-table--schedule-refresh after-change-functions))
    (unless romacs-org-table--buffers
      (should-not (memq #'romacs-org-table--windows-changed
                        (default-value 'window-state-change-functions))))))

(ert-deftest org-table-display-inactive-renders-nothing ()
  "Without `org-display--active' a refresh or sync renders nothing."
  (org-table-display-tests--with "| a | b |\n"
    (setq-local org-display--active nil)
    (romacs-org-table--clear)
    (romacs-org-table-refresh)
    (split-window-below)
    (romacs-org-table--windows-changed nil)
    (should-not (org-table-display-tests--ovs))))

(ert-deftest org-table-display-fontify-quiets-pipes ()
  "Raw pipes and rules take the rule face; cell text keeps its own."
  (with-temp-buffer
    (insert "| a | b |\n|---+---|\nprose | here\n")
    (org-table-display--fontify (point-min) (point-max))
    (should (eq (get-text-property 1 'face) 'romacs-ui-rule-label))
    (should-not (get-text-property 3 'face))
    (should (eq (get-text-property 15 'face) 'romacs-ui-rule-label))
    (should-not (get-text-property (- (point-max) 7) 'face))))

;;;; Rendering

(ert-deftest org-table-display-solves-fitting-and-overflowing-widths ()
  "Fitting tables keep natural widths; wide ones wrap overflowing columns."
  (should (equal (romacs-org-table-solve-widths '(10 12 15) '(10 12 15) 80) '(10 12 15)))
  (should (= (romacs-org-table--span (romacs-org-table-solve-widths '(13 5 7 6 9) '(7 4 3 3 6) 44)) 44))
  (let ((fitted (romacs-org-table-solve-widths '(28 54 55) '(16 6 41) 108)))
    (should (<= (apply #'+ fitted) 100))
    (should (= (nth 0 fitted) 28))
    (should (>= (nth 1 fitted) 18))
    (should (>= (nth 2 fitted) 35))))

(ert-deftest org-table-display-formats-inline-and-wraps-preserving-faces ()
  "Cells hide emphasis markers, prettify arrows, and keep faces when wrapped."
  (let* ((cell (romacs-org-table-format-cell "*Superior oblique* -> CN IV"))
         (lines (romacs-org-table-wrap-cell cell 12)))
    (should-not (string-match-p "\\*" cell))
    (should (string-match-p "→" cell))
    (should (eq (get-text-property 0 'face cell) 'bold))
    (should (cl-every (lambda (l) (<= (string-width l) 12)) lines))
    (should (eq (get-text-property 0 'face (car lines)) 'bold)))
  (should (equal (substring-no-properties (romacs-org-table-format-cell "CPU / GTK / X11 and a + b + c"))
                 "CPU / GTK / X11 and a + b + c")))

(ert-deftest org-table-display-aligns-numbers-and-folds-rules ()
  "Numeric columns stay aligned through highlighting and section breaks."
  (org-table-display-tests--with (concat "| Item | Count | Rate |\n|--+--+--|\n| A | 123 | -2.5% |\n"
                                         "| 2 | 4 | 8% |\n|--+--+--|\n| Total | 127 | |\n")
    (forward-line 3)
    (let ((ov (romacs-org-table--overlay-at (point))))
      (dolist (active '(nil t nil))
        (romacs-org-table--set-row-active ov active)
        (should (equal (overlay-get ov 'display) " 2           4      8% ")))
      (should (plist-get (overlay-get ov 'romacs-org-table-meta) :bottom)))
    (forward-line 1)
    (should (overlay-get (romacs-org-table--overlay-at (point)) 'invisible))
    (goto-char (point-min))
    (should (eq (plist-get (overlay-get (romacs-org-table--overlay-at (point)) 'romacs-org-table-meta) :kind)
                'header-ruled))))

(provide 'org-table-display-tests)
;;; org-table-display-tests.el ends here
