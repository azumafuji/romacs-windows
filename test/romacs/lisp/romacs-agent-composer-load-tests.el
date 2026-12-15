;;; romacs-agent-composer-load-tests.el --- Commands before package startup -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'cl-lib)
(require 'romacs-agent-composer)

(ert-deftest romacs-agent-composer-opens-a-draft-before-the-board ()
  (with-temp-buffer
    (let ((chat (current-buffer))
          (romacs-agent--sessions (make-hash-table :test #'equal))
          (romacs-agent--drivers nil)
          (romacs-agent--driver-table (make-hash-table :test #'eq)))
      (romacs-agent-define-harness 'test-chat :lifetime 'persistent :interrupt #'ignore)
      (setq romacs-agent-log--session
            (romacs-agent--make :id "early" :state 'ended :harness 'test-chat :caught-up t)
            romacs-agent-log--floating t
            romacs-agent-log--input (point-min-marker)
            romacs-agent-log--end (point-min-marker)
            romacs-agent-log--prompts '("old prompt"))
      (puthash "early" romacs-agent-log--session romacs-agent--sessions)
      (with-current-buffer (romacs-agent-composer-buffer chat)
        (insert "draft")
        ;; A closed session refuses the first draft after submission returns.
        (call-interactively (key-binding (kbd "RET")))
        (should (get-text-property (point-min) 'read-only))
        (with-timeout (2 (ert-fail "No answer to the first submission"))
          (while (buffer-local-value 'romacs-agent-log--sending chat)
            (accept-process-output nil 0.02)))
        (should (equal (buffer-string) "draft"))
        (should-not (get-text-property (point-min) 'read-only))
        (should-error (call-interactively (key-binding (kbd "C-c C-c"))) :type 'user-error)
        (cl-letf (((symbol-function 'romacs-agent-composer-visible-p) (lambda (_) t)))
          (call-interactively (key-binding (kbd "M-p")))
          (should (equal (buffer-string) "old prompt"))
          (call-interactively (key-binding (kbd "M-n")))
          (should (equal (buffer-string) "draft")))
        (let ((current-prefix-arg '(4))
              (file (locate-library "romacs-agent-composer")))
          (cl-letf (((symbol-function 'read-file-name) (lambda (&rest _) file))
                    ((symbol-function 'romacs-agent-composer-open) #'ignore))
            (call-interactively (key-binding (kbd "C-c C-a"))))
          (should (string-prefix-p "draft " (buffer-string)))
          (should (string-search (file-name-nondirectory file) (buffer-string))))))))

;;; romacs-agent-composer-load-tests.el ends here
