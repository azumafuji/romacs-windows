;;; romacs-attach-tests.el --- Attachment preparation, editing and preview -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

(require 'ert)
(require 'cl-lib)
(require 'romacs-attach)

(ert-deftest romacs-attach-prepare-settles-a-failed-spawn ()
  (let* ((romacs-attach-jobs 2)
         (plan '(((:path "/tmp/first") :kind text) ((:path "/tmp/second") :kind text)))
         (spawn (symbol-function 'make-process))
         (outputs nil) (first nil) (results nil) (handle nil))
    (unwind-protect
        (cl-letf (((symbol-function 'romacs-attach--program) (lambda () "sh"))
                  ((symbol-function 'romacs-attach--arguments) (lambda (&rest _) '("-c" "exec sleep 60")))
                  ((symbol-function 'make-process)
                   (lambda (&rest args)
                     (push (plist-get args :buffer) outputs)
                     (if first (error "Cannot start second helper")
                       (setq first (apply spawn args))))))
          (setq handle (romacs-attach-prepare plan temporary-file-directory
                                              (lambda (result) (push result results))))
          (accept-process-output nil 0.01)
          (should (equal results '((:error "Cannot start second helper"))))
          (should (plist-get handle :done))
          (should (zerop (plist-get handle :running)))
          (should-not (process-live-p first))
          (should-not (seq-some #'buffer-live-p outputs)))
      (when (process-live-p first) (delete-process first))
      (mapc (lambda (buffer) (when (buffer-live-p buffer) (kill-buffer buffer))) outputs))))

(defmacro romacs-attach-tests--editing (&rest body)
  "BODY in a tray of two chips in edit mode, its transient map private."
  (declare (indent 0))
  `(let ((overriding-terminal-local-map nil) (romacs-attach--edit-exit nil)
         (pre-command-hook pre-command-hook))
     (with-temp-buffer
       (setq-local romacs-attach--tray (list :redisplay #'ignore)
                   romacs-attach-items (list (list :id "a") (list :id "b")))
       (romacs-attach-edit)
       (unwind-protect (progn ,@body)
         (when romacs-attach--edit-exit (funcall romacs-attach--edit-exit))))))

(ert-deftest romacs-attach-caption-reads-with-edit-keys-set-aside ()
  ;; The prompt's keys are the minibuffer's; edit mode's are back after.
  (romacs-attach-tests--editing
    (cl-letf (((symbol-function 'read-string)
               (lambda (&rest _)
                 (should-not (memq romacs-attach-edit-map overriding-terminal-local-map))
                 "the log")))
      (should (equal (romacs-attach--read-caption) "the log")))
    (should (memq romacs-attach-edit-map overriding-terminal-local-map))))

(ert-deftest romacs-attach-caption-leaves-an-ended-edit-mode-ended ()
  ;; A command outside the prompt ends edit mode while it reads: its map
  ;; stays gone, not back to take every key.
  (romacs-attach-tests--editing
    (cl-letf (((symbol-function 'read-string)
               (lambda (&rest _) (funcall romacs-attach--edit-exit) "late")))
      (romacs-attach--read-caption))
    (should-not romacs-attach--edit-exit)
    (should-not (memq romacs-attach-edit-map overriding-terminal-local-map))))

(ert-deftest romacs-attach-view-reads-each-file-once-and-keeps-its-siblings ()
  (with-temp-buffer
    (let ((romacs-attach--view-buffer (buffer-name))
          (romacs-attach--view (list :thing "a" :siblings '("a" "b" "c") :zoom 1.0))
          reads)
      (cl-letf (((symbol-function 'romacs-attach-item)
                 (lambda (path)
                   (push path reads)
                   (list :name path :path path :mime "application/pdf" :bytes 12)))
                ((symbol-function 'romacs-popup-show) #'ignore))
        (romacs-attach-view-next 1)
        (should (string-prefix-p "b  12 B" (buffer-string)))
        (romacs-attach-view-next 1)
        (should (string-prefix-p "c  12 B" (buffer-string)))
        (should (equal reads '("c" "b")))))))

;;; romacs-attach-tests.el ends here
