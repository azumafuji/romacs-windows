;;; romacs-agent-log-split-tests.el --- Reply boundaries  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

(require 'ert)
(require 'romacs-agent-log-blocks)

(ert-deftest romacs-agent-log-split-preserves-body ()
  (dolist (n '(0 1 2 63 64 65 127 128 129 16384))
    (let* ((body (propertize " \tλ\n\n北\r" 'face 'bold))
           (breaks (make-string n ?\n))
           (text (concat breaks body breaks)))
      (pcase-let ((`(,before ,middle ,after) (romacs-agent-log--stream-split text)))
        (should (= n before after))
        (should (equal-including-properties body middle))
        (put-text-property 0 1 'face 'italic middle)
        (should (eq (get-text-property n 'face text) 'bold)))
      (should (equal (romacs-agent-log--stream-split breaks) (list n "" 0))))))

(ert-deftest romacs-agent-log-split-holds-breaks-across-prose-chunks ()
  (let ((state (make-list 7 nil)))
    (should (equal (romacs-agent-log--prose state "\nfirst\n") "first\n"))
    (should-not (romacs-agent-log--prose state (make-string 128 ?\n)))
    (should (equal (romacs-agent-log--prose state "\nλ\t")
                   (concat (make-string 131 ?\n) "λ\t\n")))))

(provide 'romacs-agent-log-split-tests)
;;; romacs-agent-log-split-tests.el ends here
