;;; romacs-agent-one-shot-tests.el --- One-shot sessions  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'cl-lib)
(require 'ert)
(require 'ert-x)
(require 'romacs-agent-session)

(defun romacs-agent-one-shot-tests--ask (launch &optional cwd)
  "Ask once in CWD, calling LAUNCH with the session in place of its harness."
  (ert-with-temp-directory root :suffix "-agent-state"
    (let ((romacs-agent--sessions (make-hash-table :test #'equal))
          (romacs-agent--asks (make-hash-table :test #'equal))
          (romacs-agent-providers '(("claude" . nil)))
          (temporary-file-directory root)
          session stops results)
      (cl-letf (((symbol-function 'romacs-agent--state-root) (lambda () root))
                ((symbol-function 'romacs-agent--check-companions) #'ignore)
                ((symbol-function 'romacs-agent--launch-attempt)
                 (lambda (new _start)
                   (setq session new)
                   (should (file-directory-p (romacs-agent-cwd new)))
                   (funcall launch new)))
                ((symbol-function 'romacs-agent--stop-harness)
                 (lambda (stopped) (push stopped stops))))
        (condition-case err
            (let ((cancel (romacs-agent-ask
                           "question" (lambda (text) (push (list 'reply text) results))
                           (lambda (why) (push (list 'rejected why) results))
                           :provider "claude" :cwd cwd)))
              (funcall cancel)
              (funcall cancel))
          (user-error (push err results)))
        (romacs-agent--raise session '(:type done :seq 2 :text "late"))
        (should (equal stops (list session)))
        (should (romacs-agent-stopped session))
        (should (zerop (hash-table-count romacs-agent--asks)))
        (if cwd (should (equal cwd (romacs-agent-cwd session)))
          (should-not (file-exists-p (romacs-agent-cwd session))))
        results))))

(ert-deftest romacs-agent-one-shot-settles-during-start ()
  (pcase-dolist (`(,event ,result)
                 '(((:type done :seq 1 :text "answer") (reply "answer"))
                   ((:type done :seq 1 :error t :text "bad") (rejected "bad"))
                   ((:type done :seq 1) (rejected "the harness answered nothing"))
                   ((:type exit :status 3)
                    (rejected "the harness exited (3) before answering"))))
    (let ((launch (lambda (session) (romacs-agent--raise session event))))
      (should (equal (romacs-agent-one-shot-tests--ask launch) (list result))))))

(ert-deftest romacs-agent-one-shot-cancel-preserves-caller-directory ()
  (ert-with-temp-directory cwd :suffix "-project"
    (should-not (romacs-agent-one-shot-tests--ask #'ignore cwd))
    (should (file-directory-p cwd))))

(ert-deftest romacs-agent-one-shot-cleans-up-and-reraises-start-errors ()
  (let ((launch (lambda (_) (user-error "Launch failed"))))
    (should (equal (romacs-agent-one-shot-tests--ask launch)
                   '((user-error "Launch failed"))))))

;;; romacs-agent-one-shot-tests.el ends here
