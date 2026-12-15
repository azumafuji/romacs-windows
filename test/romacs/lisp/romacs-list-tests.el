;;; romacs-list-tests.el --- Lists of rows -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
(require 'ert)
(require 'cl-lib)
(require 'romacs-list)
(require 'romacs-working)

(declare-function romacs--run-window-change-functions "window-change")

;;; A list of fruit by colour: groups, a level per colour, a live column

(defvar romacs-list-tests--fruit nil "(ID COLOUR RIPE) of each fruit the test list shows.")
(defvar romacs-list-tests--drawn 0 "How many times the test list was drawn.")

(defun romacs-list-tests--rows ()
  "The test list's rows: per colour, its row then its fruit; in a colour's
level, that colour's alone."
  (let ((level romacs-list-level) (rows nil))
    (dolist (colour (delete-dups (mapcar #'cadr romacs-list-tests--fruit)))
      (when (or (null level) (equal level colour))
        (push (list :kind 'colour :id colour) rows)
        (dolist (fruit romacs-list-tests--fruit)
          (when (equal (cadr fruit) colour)
            (push (list :kind 'fruit :id (car fruit) :ripe (nth 2 fruit)) rows)))))
    (nreverse rows)))

(defun romacs-list-tests-name (row) (symbol-name (plist-get row :id)))
(defun romacs-list-tests-ripe (row) (if (plist-get row :ripe) "ripe" "raw"))
(put 'romacs-list-tests-ripe 'romacs-list-live t)

(defvar romacs-list-tests--columns '((romacs-list-tests-name . fill) (romacs-list-tests-ripe . 4)))

(defun romacs-list-tests--line (row width)
  (if (eq (plist-get row :kind) 'colour)
      (format "# %s" (plist-get row :id))
    (romacs-list-cells romacs-list-tests--columns row width "  " t)))

(defun romacs-list-tests--redraw (&optional _changed)
  (cl-incf romacs-list-tests--drawn)
  (romacs-list-render (current-buffer) (romacs-list-tests--rows) 20))

(define-derived-mode romacs-list-tests-mode romacs-list-mode "Fruit"
  "A list for the tests."
  (setq-local romacs-list-redraw-function #'romacs-list-tests--redraw
              romacs-list-line-function #'romacs-list-tests--line
              romacs-list-group-kind 'colour
              romacs-list-empty-function (lambda () "No fruit.")
              romacs-list-hint-function (lambda (width) (substring "n next  p previous  q quit" 0 (min width 26)))
              romacs-list-banner t
              romacs-list-live-function (lambda (rows) (cl-some (lambda (row) (eq (plist-get row :ripe) 'now)) rows))
              romacs-list-fresh-function
              (lambda (row) (plist-put (copy-sequence row) :ripe (nth 2 (assq (plist-get row :id) romacs-list-tests--fruit))))))

(defmacro romacs-list-tests--with (fruit &rest body)
  "BODY in a drawn test list of FRUIT."
  (declare (indent 1))
  `(let ((romacs-list-tests--fruit ,fruit) (romacs-list-tests--drawn 0))
     (with-temp-buffer
       (romacs-list-tests-mode)
       (unwind-protect
           (progn (funcall romacs-list-redraw-function) ,@body)
         (romacs-working-stop (romacs-list--banner-id))))))

(defun romacs-list-tests--lines ()
  (split-string (buffer-substring-no-properties (point-min) (point-max)) "\n"))

(defun romacs-list-tests--at () (plist-get (romacs-list-row) :id))

(ert-deftest romacs-list-draws-a-banner-groups-with-rules-between-and-hints ()
  (romacs-list-tests--with '((apple red nil) (cherry red t) (lime green nil))
    (let ((lines (romacs-list-tests--lines)))
      ;; Nothing live: the banner is a crisp rule, as between groups.
      (should (equal (car lines) (make-string 20 ?─)))
      (should (equal (cdr lines)
                     '("# red" "  apple         raw " "  cherry        ripe"
                       "────────────────────" "# green" "  lime          raw "
                       "n next  p previous  "))))
    (should (equal (get-text-property (point-min) 'display) '(space :width 20 :rule hairline)))
    (should (eq (get-text-property (point-min) 'face) 'romacs-list-rule))
    (should (equal (romacs-list-shown-rows) (romacs-list-tests--rows)))
    ;; Shown anew: point on the first row.
    (should (eq (romacs-list-tests--at) 'red))))

(ert-deftest romacs-list-empty-mark-goes-before-the-empty-text ()
  (let ((romacs-animate--animations nil) (romacs-animate--elements nil))
    (romacs-list-tests--with nil
      (setq-local romacs-list-empty-mark 'romacs-list-tests-mark)
      (funcall romacs-list-redraw-function)
      ;; A blank line of room under the banner, then the mark and the text.
      (should (equal (seq-take (cdr (romacs-list-tests--lines)) 2) '("" " R⠀ No fruit.")))
      ;; A second line of empty text starts where the first's text does.
      (setq-local romacs-list-empty-function (lambda () "No fruit.\nPick some."))
      (funcall romacs-list-redraw-function)
      (should (equal (seq-take (cddr (romacs-list-tests--lines)) 2) '(" R⠀ No fruit." "    Pick some.")))
      (should (eq (romacs-animate-buffer 'romacs-list-tests-mark) (current-buffer)))
      (romacs-animate-stop 'romacs-list-tests-mark))))

(ert-deftest romacs-list-says-so-with-no-rows-and-shows-no-banner-when-told ()
  (romacs-list-tests--with nil
    (should (equal (cdr (romacs-list-tests--lines)) '("No fruit." "n next  p previous  ")))
    (should-not (romacs-list-row)))
  (let ((romacs-list-tests--fruit '((apple red nil))))
    (with-temp-buffer
      (romacs-list-tests-mode)
      (setq-local romacs-list-banner nil)
      (funcall romacs-list-redraw-function)
      (should (equal (car (romacs-list-tests--lines)) "# red")))))

(ert-deftest romacs-list-moves-by-row-past-rules-and-keeps-its-row ()
  (romacs-list-tests--with '((apple red nil) (cherry red t) (lime green nil) (kiwi green nil))
    (romacs-list-next 3)
    (should (eq (romacs-list-tests--at) 'green))
    (call-interactively (key-binding (kbd "C-p")))
    (should (eq (romacs-list-tests--at) 'cherry))
    (romacs-list-next 10)
    (should (eq (romacs-list-tests--at) 'kiwi))
    (romacs-list-previous 10)
    (should (eq (romacs-list-tests--at) 'red))
    ;; A fruit lands above: point stays on its row.
    (romacs-list-goto 'lime)
    (push '(fig red nil) romacs-list-tests--fruit)
    (revert-buffer)
    (should (eq (romacs-list-tests--at) 'lime))
    (should (romacs-list--find 'fig))
    ;; Its row gone: point keeps its line.
    (setq romacs-list-tests--fruit (assq-delete-all 'lime romacs-list-tests--fruit))
    (funcall romacs-list-redraw-function)
    (should (eq (romacs-list-tests--at) 'kiwi))))

(ert-deftest romacs-list-enters-a-level-and-comes-back-to-it ()
  (romacs-list-tests--with '((apple red nil) (lime green nil) (kiwi green nil))
    (romacs-list-enter 'green)
    (should (equal (mapcar (lambda (row) (plist-get row :id)) (romacs-list-shown-rows)) '(green lime kiwi)))
    ;; Entered: on its first row, its heading.
    (should (eq (romacs-list-tests--at) 'green))
    (romacs-list-up)
    (should-not romacs-list-level)
    (should (eq (romacs-list-tests--at) 'green))
    (should-error (romacs-list-up) :type 'user-error)
    ;; Drawn anew in a level: past its heading, on its first row.
    (setq romacs-list-level 'green)
    (let ((inhibit-read-only t)) (erase-buffer))
    (funcall romacs-list-redraw-function)
    (should (eq (romacs-list-tests--at) 'lime))))

(ert-deftest romacs-list-cells-fill-their-width-and-cut-from-the-end ()
  (let ((row '(:id banana :ripe t)))
    (should (equal (substring-no-properties (romacs-list-cells romacs-list-tests--columns row 20 "  ")) "  banana        ripe"))
    ;; Live: the live column says so; still: none does.
    (let ((line (romacs-list-cells romacs-list-tests--columns row 20 "  " t)))
      (should (equal (get-text-property 16 'romacs-list-live line) '(romacs-list-tests-ripe 4)))
      (should-not (get-text-property 2 'romacs-list-live line)))
    (should-not (text-property-not-all 0 20 'romacs-list-live nil (romacs-list-cells romacs-list-tests--columns row 20 "  ")))
    ;; Too narrow for every column: cut, and still.
    (let ((line (romacs-list-cells romacs-list-tests--columns row 10 "  " t)))
      (should (= (string-width line) 10))
      (should-not (text-property-not-all 0 (length line) 'romacs-list-live nil line))))
  (should (equal (romacs-list-cell "abc" 5) "abc  "))
  (should (= (string-width (romacs-list-cell "abcdefgh" 5)) 5)))

(ert-deftest romacs-list-asks-its-live-cells-again-while-it-shows ()
  (romacs-list-tests--with '((apple red nil) (cherry red t))
    (let ((before (buffer-string)))
      (setf (nth 2 (assq 'apple romacs-list-tests--fruit)) t)
      (setq romacs-list--ticker (run-at-time 3600 nil #'ignore))
      (cl-letf (((symbol-function 'romacs-list-windows) (lambda (_) (list (selected-window)))))
        (romacs-list--tick (current-buffer)))
      (should (string-search "apple         ripe" (buffer-string)))
      (should (= (length before) (length (buffer-string))))
      (should (= romacs-list-tests--drawn 1))
      (should romacs-list--ticker)
      ;; Not shown: the clock stops.
      (romacs-list--tick (current-buffer))
      (should-not romacs-list--ticker))))

(ert-deftest romacs-list-banner-is-the-working-thread-moving-only-while-live ()
  (romacs-list-tests--with '((apple red nil))
    (should-not (romacs-animate--get (romacs-list--banner-id)))
    (setq romacs-list-tests--fruit '((apple red now)))
    (funcall romacs-list-redraw-function)
    (should (eq (car (plist-get (romacs-working--element (romacs-list--banner-id)) :kind)) 'working))
    (setq romacs-list-tests--fruit '((apple red nil)))
    (funcall romacs-list-redraw-function)
    (should-not (romacs-animate--get (romacs-list--banner-id)))))

(ert-deftest romacs-list-window-hooks-draw-only-lists ()
  (save-window-excursion
    (romacs-list-tests--with '((apple red nil))
      (let ((list (current-buffer)))
        (set-window-buffer (selected-window) list)
        (romacs-list--shown-in (selected-window))
        (should (= romacs-list-tests--drawn 2))
        ;; As wide as it was drawn: not again.
        (cl-letf (((symbol-function 'romacs-list-columns) (lambda (_) 20)))
          (romacs-list--resized (selected-window)))
        (should (= romacs-list-tests--drawn 2))
        (cl-letf (((symbol-function 'romacs-list-columns) (lambda (_) 30)))
          (romacs-list--resized (selected-window)))
        (should (= romacs-list-tests--drawn 3))
        (with-temp-buffer
          (insert "the user's text")
          (set-window-buffer (selected-window) (current-buffer))
          (romacs-list--shown-in (selected-window))
          (romacs-list--resized (selected-window))
          (should (equal (buffer-string) "the user's text"))
          (should (= romacs-list-tests--drawn 3)))))))

(ert-deftest romacs-list-enters-on-its-heading-with-no-banner ()
  (let ((romacs-list-tests--fruit '((apple red nil) (lime green nil))))
    (with-temp-buffer
      (romacs-list-tests-mode)
      (setq-local romacs-list-banner nil)
      (funcall romacs-list-redraw-function)
      (romacs-list-enter 'green)
      (should (eq (romacs-list-tests--at) 'green)))))

(ert-deftest romacs-list-stops-its-clock-and-banner-when-it-leaves-its-mode ()
  (romacs-list-tests--with '((apple red now))
    (let ((timer (run-at-time 3600 1 #'ignore)) (id (romacs-list--banner-id)))
      (setq romacs-list--ticker timer)
      (should (romacs-animate--get id))
      (fundamental-mode)
      (should-not (memq timer timer-list))
      (should-not (romacs-animate--get id)))))

(ert-deftest romacs-list-shown-first-puts-each-window-on-its-first-row ()
  (save-window-excursion
    (let ((romacs-list-tests--fruit '((apple red nil))) (romacs-list-tests--drawn 0))
      (with-temp-buffer
        (romacs-list-tests-mode)
        (set-window-buffer (selected-window) (current-buffer))
        (funcall romacs-list-redraw-function)
        (should (eq (plist-get (save-excursion (goto-char (window-point)) (romacs-list-row)) :id) 'red))
        (romacs-working-stop (romacs-list--banner-id))))))

(ert-deftest romacs-list-a-window-switching-lists-draws-the-one-it-shows-once ()
  (save-window-excursion
    (let ((romacs-list-tests--fruit '((apple red nil))) (draws nil))
      (let ((one (generate-new-buffer "one")) (two (generate-new-buffer "two")))
        (unwind-protect
            (progn
              (dolist (buffer (list one two))
                (with-current-buffer buffer
                  (romacs-list-tests-mode)
                  (setq-local romacs-list-redraw-function
                              (lambda (&optional _)
                                (push (current-buffer) draws)
                                (setq romacs-list-drawn-width (romacs-list-columns (current-buffer)))))))
              (set-window-buffer (selected-window) one)
              (romacs--run-window-change-functions)
              (setq draws nil)
              ;; The buffer it showed runs its hook too: only TWO draws.
              (set-window-buffer (selected-window) two)
              (romacs--run-window-change-functions)
              (should (equal draws (list two))))
          (kill-buffer one)
          (kill-buffer two))))))

(ert-deftest romacs-list-highlights-unless-its-mode-hook-says-not ()
  (with-temp-buffer
    (romacs-list-tests-mode)
    (should hl-line-mode))
  (let ((romacs-list-tests-mode-hook (list (lambda () (hl-line-mode -1)))))
    (with-temp-buffer
      (romacs-list-tests-mode)
      (should-not hl-line-mode))))

(ert-deftest romacs-list-highlight-runs-its-hook-in-the-list ()
  "A list that marks its row itself is told after each draw."
  (with-temp-buffer
    (romacs-list-tests-mode)
    (let* ((buffer (current-buffer)) (seen nil))
      (add-hook 'romacs-list-highlight-hook (lambda () (push (current-buffer) seen)) nil t)
      (romacs-list-highlight)
      (should (equal seen (list buffer))))))

(ert-deftest romacs-list-tests-hl-line-loaded-under-a-local-face-keeps-its-default ()
  "hl-line loaded first from a list, whose face is buffer-local, still gives
`hl-line-face' its default: other buffers' highlight never reads it void."
  (let ((file (locate-library "hl-line.el"))
        (saved (default-value 'hl-line-face)))
    (makunbound 'hl-line-face)
    (unwind-protect
        (with-temp-buffer
          (setq-local hl-line-face 'romacs-list-row)
          (load file nil t)
          (should (eq hl-line-face 'romacs-list-row))
          (should (eq (default-value 'hl-line-face) 'hl-line)))
      (set-default 'hl-line-face saved))))

(ert-deftest romacs-list-multiline-rows-move-select-and-preserve-col-zero ()
  (with-temp-buffer
    (romacs-list-mode)
    (setq-local romacs-list-multiline t
                romacs-list-selection-bar (propertize "▎" 'face 'bold)
                romacs-list-banner t
                romacs-list-line-function (lambda (row _w)
                                            (format "%s\n  sub-%s" (plist-get row :id) (plist-get row :id))))
    (unwind-protect
        (progn
          (romacs-list-render (current-buffer) '((:kind item :id first) (:kind item :id second)) 24)
          (should (equal (mapcar (lambda (r) (plist-get r :id)) (romacs-list-shown-rows)) '(first second)))
          (should (eq (plist-get (romacs-list-row) :id) 'first))
          (should (overlayp romacs-list--selection-ov))
          (should (= (length romacs-list--bar-ovs) 2))
          ;; The bar overlays only the list-owned gutter space, never caller text.
          (dolist (ov romacs-list--bar-ovs)
            (should (equal (buffer-substring-no-properties (overlay-start ov) (overlay-end ov)) " ")))
          (romacs-list-next 1)
          (should (eq (plist-get (romacs-list-row) :id) 'second))
          (romacs-list-highlight)
          (should (string-search "sub-second"
                                 (buffer-substring-no-properties (overlay-start romacs-list--selection-ov)
                                                                 (overlay-end romacs-list--selection-ov))))
          (romacs-list-previous 1)
          (should (eq (plist-get (romacs-list-row) :id) 'first)))
      (romacs-working-stop (romacs-list--banner-id)))))

;;; romacs-list-tests.el ends here
