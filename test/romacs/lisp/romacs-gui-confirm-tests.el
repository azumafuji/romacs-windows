;;; romacs-gui-confirm-tests.el --- A confirmation's answer keys -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;; lisp/session/romacs-startup.el's `romacs-gui-confirm', in batch, which
;; does not load that file on its own.

(require 'ert)
(require 'cl-lib)
(require 'romacs-popup)
(load (expand-file-name "../../../lisp/session/romacs-startup.el"
                        (file-name-directory (or load-file-name buffer-file-name)))
      nil t)

(ert-deftest romacs-gui-confirm-dismisses-a-menu-taking-keys ()
  ;; A menu's map over every key would take `y' and `n': it goes first,
  ;; and they answer.
  (let ((menu (generate-new-buffer " *menu*"))
        (romacs-floater--keys-buffer nil) (romacs-floater--keys-exit nil)
        (overriding-terminal-local-map nil) (pre-command-hook nil)
        (romacs-gui-pending nil) (hidden nil))
    (unwind-protect
        (with-temp-buffer
          (cl-letf (((symbol-function 'romacs-popup-hide) (lambda (buffer) (push buffer hidden))))
            (romacs-popup-take-keys menu)
            (romacs-gui-confirm 'quit)
            (should (equal hidden (list menu)))
            (should-not romacs-floater--keys-buffer)
            (should-not (memq romacs-floater--keys-map overriding-terminal-local-map))
            (should (eq (lookup-key (current-local-map) "y") 'romacs-gui-answer-yes))
            (romacs-gui-answer-no)))
      (kill-buffer menu))))

(ert-deftest romacs-gui-confirm-holds-its-question ()
  ;; The question stays shown until answered: held, and whole.
  (let ((shown nil) (romacs-gui-pending nil))
    (with-temp-buffer
      (cl-letf (((symbol-function 'romacs-gui-echo) (lambda (text) (setq shown text)))
                ((symbol-function 'romacs-gui-modified-files-p) (lambda () t)))
        (romacs-gui-confirm 'quit)
        (should (get-text-property 0 'romacs-layer-hold shown))
        (should (string-prefix-p "Modified file buffers exist" shown))
        (romacs-gui-answer-no)))))

(defun romacs-gui-confirm-tests--question (action agents terminals modified)
  "`romacs-gui-question' for ACTION with AGENTS, TERMINALS and MODIFIED as
what the agents, the terminals and the file buffers answer."
  (cl-letf (((symbol-function 'romacs-agent-children-working) (lambda () agents))
            ((symbol-function 'romacs-term-any-running-p) (lambda () terminals))
            ((symbol-function 'romacs-gui-modified-files-p) (lambda () modified)))
    (romacs-gui-question action)))

(ert-deftest romacs-gui-question-names-every-loss-at-quit ()
  ;; Agents alone; agents with modified files or terminals, both named;
  ;; with no agent the questions are as before, and a kill never names them.
  (should (equal (romacs-gui-confirm-tests--question 'quit '("a") nil nil)
                 "Agent sessions at work end with Romacs here; quit anyway?"))
  (should (equal (romacs-gui-confirm-tests--question 'quit '("a") nil t)
                 (concat "Agent sessions at work end with Romacs here. "
                         "Modified file buffers exist; discard unsaved changes?")))
  (should (string-match-p "\\`Agent sessions.*Running terminals exist"
                          (romacs-gui-confirm-tests--question 'quit '("a") t nil)))
  (should (equal (romacs-gui-confirm-tests--question 'quit nil nil t)
                 "Modified file buffers exist; discard unsaved changes?"))
  (should (equal (romacs-gui-confirm-tests--question 'quit nil t nil)
                 "Running terminals exist; close processes and discard changes?"))
  (should (equal (romacs-gui-confirm-tests--question 'kill '("a") nil t)
                 "Modified file buffers exist; discard unsaved changes?"))
  (should (equal (romacs-gui-confirm-tests--question 'save '("a") t t)
                 "File changed on disk; overwrite it?")))

(ert-deftest romacs-gui-quit-asks-while-an-agent-works ()
  ;; The window's close asks with only an agent session at work, and quits
  ;; at once with none.
  (let ((asked nil) (quit nil))
    (cl-letf (((symbol-function 'romacs-gui-confirm) (lambda (action) (push action asked)))
              ((symbol-function 'romacs-gui-quit-confirmed) (lambda () (setq quit t)))
              ((symbol-function 'romacs-gui-modified-files-p) #'ignore)
              ((symbol-function 'romacs-term-any-running-p) #'ignore)
              ((symbol-function 'romacs-agent-children-working) (lambda () '("a"))))
      (romacs-gui-quit)
      (should (equal asked '(quit)))
      (should-not quit)
      (cl-letf (((symbol-function 'romacs-agent-children-working) #'ignore))
        (romacs-gui-quit))
      (should (equal asked '(quit)))
      (should quit))))

(provide 'romacs-gui-confirm-tests)
;;; romacs-gui-confirm-tests.el ends here
