;;; overwrite-insert-tests.el --- Self-insertion under overwrite-mode keeps GNU's answers  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;; cmds.c internal_self_insert replaces the text after point under
;; `overwrite-mode'.  The expected values are the pinned GNU oracle's.

(require 'ert)
(require 'evil)

(defun overwrite-insert-tests--run (text pos mode c n)
  "Insert N copies of C at POS of TEXT under `overwrite-mode' MODE.
The value is the buffer's text and point after."
  (with-temp-buffer
    (insert text)
    (goto-char pos)
    (setq overwrite-mode mode)
    (self-insert-command n c)
    (list (buffer-string) (point))))

(defconst overwrite-insert-tests--gnu
  `(("abc" 1 overwrite-mode-textual ?X 1 "Xbc" 2)
    ("abc" 1 overwrite-mode-textual ?X 2 "XXc" 3)
    ("abc" 2 overwrite-mode-textual ?X 5 "aXXXXX" 7)
    ("ab\ncd" 3 overwrite-mode-textual ?X 1 "abX\ncd" 4)
    ("ab\ncd" 2 overwrite-mode-textual ?X 3 "aXXX\ncd" 5)
    ("abc" 2 overwrite-mode-textual ?\n 1 "a\nbc" 3)
    ("abcd" 1 overwrite-mode-textual ?中 1 "中cd" 2)
    ("abcd" 2 overwrite-mode-textual ?中 1 "a中d" 3)
    ("中cd" 1 overwrite-mode-textual ?x 1 "x cd" 2)
    ("a中cd" 1 overwrite-mode-textual ?x 2 "xx cd" 3)
    ("中中d" 1 overwrite-mode-textual ?中 1 "中中d" 2)
    ("\tabc" 1 overwrite-mode-textual ?x 1 "x\tabc" 2)
    ("a\tb" 1 overwrite-mode-textual ?X 3 "XXX\tb" 4)
    ("abcdefgh\tz" 1 overwrite-mode-textual ?X 9 "XXXXXXXXX\tz" 10)
    ("abc" 1 overwrite-mode-textual #x301 1 "́abc" 2)
    ("abc" 4 overwrite-mode-textual ?X 1 "abcX" 5)
    ("abc" 1 overwrite-mode-textual ?X 0 "abc" 1)
    ("a\nb" 1 overwrite-mode-binary ?X 3 "XXX" 4)
    ("ab" 1 overwrite-mode-binary ?X 5 "XXXXX" 6)
    ("abc" 1 overwrite-mode-binary ?\n 1 "\nbc" 2)
    ("a中b" 1 overwrite-mode-binary ?x 1 "x中b" 2)
    ("abc" 1 overwrite-mode-binary ?X 0 "abc" 1))
  "(TEXT POS MODE C N GNU-TEXT GNU-POINT) for each overwriting insertion.")

(ert-deftest overwrite-insert-replaces-to-gnu-columns ()
  (dolist (case overwrite-insert-tests--gnu)
    (should (equal (list case (apply #'overwrite-insert-tests--run (butlast case 2)))
                   (list case (last case 2))))))

(ert-deftest overwrite-insert-is-one-change-undone-as-gnu ()
  (with-temp-buffer
    (buffer-enable-undo)
    (insert "hello world")
    (goto-char 3)
    (setq buffer-undo-list nil)
    (setq overwrite-mode 'overwrite-mode-textual)
    (let (log)
      (add-hook 'before-change-functions (lambda (b e) (push (list 'before b e) log)) nil t)
      (add-hook 'after-change-functions (lambda (b e l) (push (list 'after b e l (point)) log)) nil t)
      (add-hook 'post-self-insert-hook (lambda () (push (list 'post (point)) log)) nil t)
      (self-insert-command 2 ?Z)
      (should (equal (nreverse log) '((before 3 5) (after 3 5 2 3) (post 5))))
      (should (equal buffer-undo-list '(("ll" . 3) (5 . 7))))
      (should (equal (buffer-string) "heZZo world"))
      (primitive-undo 1 buffer-undo-list)
      (should (equal (buffer-string) "hello world")))))

(ert-deftest overwrite-insert-fills-after-any-replacement ()
  (with-temp-buffer
    (insert "abcdef")
    (goto-char 1)
    (setq overwrite-mode 'overwrite-mode-textual)
    (let ((calls 0))
      (setq auto-fill-function (lambda () (setq calls (1+ calls)) nil))
      (self-insert-command 2 ?\s)
      (self-insert-command 1 ?\s)
      (setq overwrite-mode nil)
      (self-insert-command 2 ?\s)
      (should (= calls 2))
      (should (equal (buffer-string) "     def")))))

(defun overwrite-insert-tests--evil (keys)
  "Run each of KEYS in Evil's normal state over two lines of text.
The value is the text and point after the last."
  (save-window-excursion
    (with-temp-buffer
      (switch-to-buffer (current-buffer))
      (buffer-enable-undo)
      (insert "one two three\nfour five\n")
      (goto-char (point-min))
      (setq buffer-undo-list nil)
      (evil-local-mode 1)
      (evil-normal-state)
      (dolist (key keys) (execute-kbd-macro (kbd key)))
      (prog1 (list (buffer-string) (point) evil-state overwrite-mode)
        (evil-local-mode -1)))))

(ert-deftest overwrite-insert-evil-replace-state-as-gnu ()
  (let ((inhibit-message t))
    (dolist (case '((("R" "X" "<escape>") "Xne two three\nfour five\n" 1)
                    (("w" "R" "X" "Y" "<escape>" "u") "one two three\nfour five\n" 5)
                    (("w" "R" "X" "Y" "Z" "DEL" "DEL" "<escape>") "one Xwo three\nfour five\n" 5)
                    (("w" "R" "abcdefghijk" "<escape>") "one abcdefghijk\nfour five\n" 15)
                    (("2" "R" "XY" "<escape>") "XYe two three\nfour five\n" 2)
                    (("$" "R" "QQ" "<escape>") "one two threQQ\nfour five\n" 14)
                    (("w" "R" "X" "RET" "Y" "<escape>") "one X\nYo three\nfour five\n" 7)))
      (should (equal (list (car case) (overwrite-insert-tests--evil (car case)))
                     (list (car case) (append (cdr case) '(normal nil))))))))

;;; overwrite-insert-tests.el ends here
