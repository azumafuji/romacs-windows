;;; romacs-timer-list-tests.el --- timer.el's lists as GNU keeps them  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;; lisp/system/timer.el `timer--activate' inserts by the timer list's
;; index (`romacs--timer-insert'): the list and its variable change as
;; GNU's walk changes them, for every timer `timerp' accepts.

(require 'ert)

(defun romacs-timer-list-tests--at (seconds)
  "A timer of `ignore' at SECONDS from now."
  (let ((timer (timer-create)))
    (timer-set-function timer #'ignore)
    (timer-set-time timer (time-add nil seconds))
    timer))

(ert-deftest timer-list-is-set-only-when-its-head-changes ()
  "A timer going after the head leaves `timer-list' unset, as GNU's
`setf' of the cell before it does: a watcher hears only head changes."
  (let ((timer-list nil) (timer-idle-list nil) (heard nil))
    (let ((watch (lambda (_symbol _new operation _where) (push operation heard))))
      (add-variable-watcher 'timer-list watch)
      (unwind-protect
          (progn
            (timer-activate (romacs-timer-list-tests--at 100))
            (setq heard nil)
            (timer-activate (romacs-timer-list-tests--at 200))
            (should-not heard)
            (timer-activate (romacs-timer-list-tests--at 50))
            (should (equal heard '(set))))
        (remove-variable-watcher 'timer-list watch)))
    (should (equal (mapcar (lambda (timer) (timer--triggered timer)) timer-list) '(nil nil nil)))))

(ert-deftest timer-list-takes-every-timer-timerp-accepts ()
  "An old `.elc''s 9-slot timer goes in by its time; a time the index
cannot read, a bignum's, goes in by `timer--time-less-p'."
  (let ((timer-list nil) (timer-idle-list nil)
        (old (vconcat (seq-take (romacs-timer-list-tests--at 100) 9)))
        (far (romacs-timer-list-tests--at 0)))
    (timer-activate old)
    (timer-activate (romacs-timer-list-tests--at 150))
    (timer-activate (romacs-timer-list-tests--at 50))
    (should (equal (mapcar #'length timer-list) '(10 9 10)))
    (aset far 1 (expt 2 70))
    (timer-activate far)
    (let ((later (romacs-timer-list-tests--at 200)))
      (timer-activate later)
      (should (eq (nth 3 timer-list) later))
      (should (eq (nth 4 timer-list) far)))))

;;; romacs-timer-list-tests.el ends here
