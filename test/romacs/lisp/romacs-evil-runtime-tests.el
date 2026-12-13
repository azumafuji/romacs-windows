;;; romacs-evil-runtime-tests.el --- Evil's bundled dependencies  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'romacs-editing-style)
(require 'evil)

(ert-deftest romacs-evil-file-in-other-window-is-ready-before-ffap ()
  (save-window-excursion
    (with-temp-buffer
      (switch-to-buffer (current-buffer))
      (text-mode)
      (evil-local-mode 1)
      (dolist (key '("C-w f" "C-w C-f"))
        (let ((command (key-binding (kbd key))))
          (should (eq command 'ffap-other-window))
          (should (commandp command)))))))

(ert-deftest romacs-evil-insert-extends-the-whole-line ()
  (save-window-excursion
    (dolist (key '("C-x C-n" "C-x C-p"))
      (with-temp-buffer
        (switch-to-buffer (current-buffer))
        (text-mode)
        (evil-local-mode 1)
        (insert "alpha butter and jam\nbeta brown sugar\nalpha b")
        (evil-insert-state)
        (execute-kbd-macro (kbd key))
        (should (equal (buffer-substring (line-beginning-position) (point-max))
                       "alpha butter and jam"))))))

(ert-deftest romacs-evil-expression-register-evaluates-arithmetic-and-lisp ()
  (with-temp-buffer
    (emacs-lisp-mode)
    (should (equal (evil--eval-expr "(1- 2) ; c\n") "1")))
  (dolist (example '(("1+2" . "3") ("2 + 3*4" . "14") ("2*(3+4)" . "14")
                     ("(1+2)*3" . "9") ("(-2+1)*2" . "-2")
                     ("(1- 2)" . "1") ("(- 5 3)" . "2")
                     ("1000000000000+1" . "1000000000001")
                     ("1/4" . "0.25") ("-2+1" . "-1") ("2^8" . "256")
                     ("2^3^2" . "512") ("-2^2" . "-4") ("0.1+.2" . "0.3")
                     ("(+ 1 2)" . "3") ("\"text\"" . "text")))
    (should (equal (evil--eval-expr (car example)) (cdr example)))))

(ert-deftest romacs-evil-expression-register-reads-the-entire-input ()
  (save-window-excursion
    (dolist (case '(("(- 2) * 3" . "-6") ("(- 1) + 2" . "1")
                    ("(- 5 3)" . "2") ("(1- 2) * 3" . "-3") ("(1- 2)" . "1")
                    ("(1+2)*3" . "9") ("(1- (+ 1 4))" . "4")
                    ("(1- 2) ; Lisp comment" . "1")
                    ("9007199254740993+0" . "9007199254740993")
                    ("2^60+1" . "1152921504606846977")
                    ("9007199254740993/1" . "9007199254740993")
                    ("18014398509481986/2" . "9007199254740993")
                    ("7.5%2" . "1.5") ("-7%3" . "-1")
                    ("3/2" . "1.5") ("2^-3" . "0.125")
                    ("( 1- 2)" . "1") ("2^60" . "1152921504606846976")
                    ("1000000000000000+1" . "1000000000000001")))
      (with-temp-buffer
        (switch-to-buffer (current-buffer))
        (text-mode)
        (evil-local-mode 1)
        (evil-insert-state)
        (let (evil-last-=-register-input)
          (execute-kbd-macro (vconcat (kbd "C-r =") (car case) [return])))
        (should (equal (buffer-string) (cdr case)))))))

(ert-deftest romacs-evil-line-completion-stays-on-its-line ()
  (save-window-excursion
    (with-temp-buffer
      (switch-to-buffer (current-buffer))
      (text-mode)
      (evil-local-mode 1)
      (insert "one\ntwo\none\n")
      (evil-insert-state)
      (should-error (execute-kbd-macro (kbd "C-x C-n")) :type 'user-error)
      (should (equal (buffer-string) "one\ntwo\none\n")))))

(ert-deftest romacs-evil-arithmetic-leaves-calculator-alone ()
  (require 'calculator)
  (let ((calculator-stack '(42)) (calculator-last-opXY '(+ 1 2)))
    (dolist (input '("1 2" "7%0" "0/0" "1/0" "(1+2" "1+2)" "1+(2" "1+" "1*foo"))
      (should-error (evil--eval-expr input) :type 'user-error))
    (should (equal "10" (evil--eval-expr "2*(2+3)")))
    (should (equal calculator-stack '(42)))
    (should (equal calculator-last-opXY '(+ 1 2)))))

(provide 'romacs-evil-runtime-tests)
;;; romacs-evil-runtime-tests.el ends here
