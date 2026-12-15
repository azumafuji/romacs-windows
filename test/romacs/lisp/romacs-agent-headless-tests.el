;;; romacs-agent-headless-tests.el --- The headless agents service's start -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
(require 'cl-lib)
(require 'ert)
(require 'romacs-agent-headless)

(defvar romacs-agent-headless-tests--ran nil "What the test init's hook did.")

(defun romacs-agent-headless-tests--start (text)
  "Start with TEXT as init.el and return the failures at service startup."
  (let* ((config (make-temp-file "rah" t))
         (process-environment (cons (concat "XDG_CONFIG_HOME=" config) process-environment))
         (romacs-agent-service-init-failure nil)
         (romacs-agent-service--listeners nil)
         (user-emacs-directory user-emacs-directory) (user-init-file user-init-file)
         (inhibit-message t))
    (unwind-protect
        (cl-letf (((symbol-function 'romacs-agent-service-start)
                   (lambda () (throw 'serving romacs-agent-service-init-failure))))
          (make-directory (expand-file-name "romacs" config))
          (with-temp-file (expand-file-name "romacs/init.el" config) (insert text))
          (catch 'serving (romacs-agent-headless-run)))
      (delete-directory config t))))

(ert-deftest romacs-agent-headless-takes-the-init-s-after-init-hook ()
  (let ((after-init-hook (list (lambda () (error "Batch hook ran twice"))))
        (romacs-agent-headless-tests--ran nil))
    (should-not
     (romacs-agent-headless-tests--start
      "(add-hook 'after-init-hook (lambda () (push 'after-init romacs-agent-headless-tests--ran)))\n"))
    (should (equal romacs-agent-headless-tests--ran '(after-init)))))

(ert-deftest romacs-agent-headless-reports-failures-in-order-and-continues ()
  (let ((inhibit-message t)
        (romacs-agent-service-init-failure
         (romacs-agent-headless-tests--start
          "(add-hook 'after-init-hook (lambda () (error \"broken hook\")))\n(error \"broken init\")\n")))
    (should (string-prefix-p "init: " romacs-agent-service-init-failure))
    (should (string-search "broken init" romacs-agent-service-init-failure))
    (should (string-suffix-p "\nafter-init-hook: broken hook" romacs-agent-service-init-failure))
    ;; However much fails, hello tells a bounded part of it.
    (romacs-agent-headless--failed "init" (make-string 100000 ?x))
    (should (= (length romacs-agent-service-init-failure) romacs-agent-headless--failure-most))))

(provide 'romacs-agent-headless-tests)
;;; romacs-agent-headless-tests.el ends here
