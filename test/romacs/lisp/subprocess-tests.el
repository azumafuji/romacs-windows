;;; subprocess-tests.el --- Process setup and synchronous I/O -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Code:

(require 'ert)

(defvar subprocess-tests--lookups nil)

(defun subprocess-tests--coding (arguments)
  (push arguments subprocess-tests--lookups)
  '(utf-8-unix . utf-8-unix))

(ert-deftest subprocess-nil-coding-pair-in-a-child-and-a-pipe ()
  (let* ((subprocess-tests--lookups nil)
         (process-coding-system-alist '(("cat" . subprocess-tests--coding)))
         (coding-system-for-read 'binary)
         (coding-system-for-write 'binary)
         (child (make-process :name "child" :command '("cat") :connection-type 'pipe
                              :coding '(nil . nil) :noquery t))
         (pipe (make-pipe-process :name "pipe" :buffer nil :coding '(nil . nil) :noquery t)))
    (unwind-protect
        (progn
          (should (equal subprocess-tests--lookups '((start-process "child" nil "cat"))))
          (should (equal (process-coding-system child) '(utf-8-unix . utf-8-unix)))
          (should (equal (process-coding-system pipe) '(nil . nil)))
          (should-not (process-buffer pipe)))
      (delete-process child)
      (delete-process pipe))))

(ert-deftest subprocess-call-shares-the-argument-lookup-with-the-output-buffer ()
  (with-temp-buffer
    (let ((subprocess-tests--lookups nil)
          (process-coding-system-alist '(("printf" . subprocess-tests--coding)))
          (coding-system-for-read nil)
          (coding-system-for-write nil))
      (should (zerop (call-process "printf" nil '(t nil) nil "%s" "λ")))
      (should (equal (buffer-string) "λ"))
      (should (equal subprocess-tests--lookups
                     `((call-process "printf" ,null-device (t nil) nil "%s" "λ")))))))

(ert-deftest subprocess-region-separates-two-file-destinations ()
  (let ((out (make-temp-file "stdout"))
        (err (make-temp-file "stderr")))
    (unwind-protect
        (with-temp-buffer
          (insert "input")
          (should (= (call-process-region (point-min) (point-max) "sh" t
                                          (list (list :file out) err) nil
                                          "-c" "cat; printf error >&2; exit 7")
                     7))
          (should (zerop (buffer-size)))
          (insert-file-contents out)
          (should (equal (buffer-string) "input"))
          (erase-buffer)
          (insert-file-contents err)
          (should (equal (buffer-string) "error")))
      (delete-file out)
      (delete-file err))))

(ert-deftest subprocess-local-address-takes-precedence-and-logs-before-open ()
  (let* ((socket (make-temp-name (expand-file-name "listener-" temporary-file-directory)))
         events client peer
         (server (make-network-process
                  :name "listener" :server t :local socket :host "ignored" :service 99
                  :filter #'ignore :coding 'binary :noquery t
                  :log (lambda (_server proc _text) (setq peer proc) (push 'log events))
                  :sentinel (lambda (proc _text) (push (list proc (process-status proc)) events)))))
    (unwind-protect
        (progn
          (setq client (make-network-process :name "client" :remote socket :noquery t))
          (with-timeout (5 (ert-fail "No client accepted"))
            (while (null peer) (accept-process-output nil 0.05)))
          (should (equal events (list (list peer 'open) 'log)))
          (should (equal (process-coding-system peer) (process-coding-system server)))
          (should-not (process-buffer peer))
          (should-not (process-contact peer :server))
          (should (equal (process-contact server :host) "ignored"))
          (should (equal (process-contact server :service) 99)))
      (when client (delete-process client))
      (when peer (delete-process peer))
      (delete-process server)
      (delete-file socket))))

(ert-deftest subprocess-complement-process-encoding-falls-back-to-priority-list ()
  (let* ((default-process-coding-system '(undecided-dos . undecided-unix))
         (top (coding-system-base (coding-system-priority-list t)))
         (eols (coding-system-eol-type top)))
    (should (eq (romacs--complement-process-encoding-system nil)
                (if (vectorp eols) (aref eols 0) top)))
    (should (eq (romacs--complement-process-encoding-system 'undecided-dos)
                (if (vectorp eols) (aref eols 1) top)))))

(provide 'subprocess-tests)
;;; subprocess-tests.el ends here
