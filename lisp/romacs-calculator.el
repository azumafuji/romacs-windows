;;; romacs-calculator.el --- Evaluate arithmetic with Calculator  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Use Calculator's precedence and reduction rules without opening its UI
;; or changing an interactive calculation.

;;; Code:

(require 'calculator)

(defconst romacs-calculator--number
  (rx (or (seq (+ digit) (? "." (* digit))) (seq "." (+ digit)))
      (? (any "eE") (? (any "+-")) (+ digit))))

(defun romacs-calculator--operator (key arity)
  (or (seq-some (lambda (entry)
                  (let ((op (if (eq (car entry) 'nobind) (cdr entry) entry)))
                    (and (equal (car op) key) (equal (nth 3 op) arity) op)))
                (or calculator-initial-operators calculator-operators))
      (user-error "Unexpected operator %s" key)))

(defun romacs-calculator--operand ()
  (cond
   ((looking-at romacs-calculator--number)
    (let ((token (match-string 0)))
      (push (if (string-match-p (rx bos (+ digit) eos) token)
                (string-to-number token)
              (calculator-string-to-number token))
            calculator-stack))
    (goto-char (match-end 0)))
   ((looking-at "[-+(]")
    (push (romacs-calculator--operator (match-string 0) -1) calculator-stack)
    (forward-char))
   (t (user-error "Expected a number at column %d" (current-column)))))

(defun romacs-calculator--divide (x y)
  "Keep exact integer quotients and use decimal division for fractions."
  (when (zerop y) (user-error "Division by zero"))
  (if (and (integerp x) (integerp y) (zerop (% x y)))
      (/ x y)
    (/ (float x) y)))

(defun romacs-calculator--remainder (x y)
  "Return the remainder with the sign of X, keeping fractional operands."
  (when (zerop y) (user-error "Division by zero"))
  (mod x (if (< x 0) (- (abs y)) (abs y))))

(defun romacs-calculator--operation ()
  (cond
   ((eq (char-after) ?\))
    (calculator-reduce-stack 0)
    (unless (equal (car-safe (cadr calculator-stack)) "(")
      (user-error "Unmatched closing parenthesis"))
    (setcdr calculator-stack (cddr calculator-stack)))
   ((looking-at "[-+*/%^]")
    (let ((op (romacs-calculator--operator (match-string 0) 2)))
      (unless (eq (char-after) ?^) (calculator-reduce-stack (calculator-op-prec op)))
      (when (memq (char-after) '(?/ ?%))
        (setq op (copy-sequence op))
        (setf (nth 2 op) (if (eq (char-after) ?/)
                             'romacs-calculator--divide
                           'romacs-calculator--remainder)))
      (push op calculator-stack)))
   (t (user-error "Expected an operator at column %d" (current-column))))
  (forward-char))

(defun romacs-calculator-eval (expression)
  "Return the decimal result of arithmetic EXPRESSION as a string.
Accept numbers, parentheses and the operators +, -, *, /, %, and ^."
  (with-temp-buffer
    (insert expression)
    (goto-char (point-min))
    (let (calculator-stack calculator-last-opXY calculator-input-radix)
      (while (progn (skip-chars-forward " \t\n") (not (eobp)))
        (if (numberp (car calculator-stack))
            (romacs-calculator--operation)
          (romacs-calculator--operand)))
      (unless (numberp (car calculator-stack)) (user-error "Incomplete expression"))
      (calculator-reduce-stack 0)
      (when (cdr calculator-stack) (user-error "Unmatched opening parenthesis"))
      (let ((value (car calculator-stack)))
        (cond ((integerp value) (number-to-string value))
              ((and (< (abs value) 1.0e+INF) (= value (truncate value)))
               (format "%.0f" value))
              (t (format "%.15g" value)))))))

(provide 'romacs-calculator)
;;; romacs-calculator.el ends here
