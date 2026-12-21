;;; jsonrpc-framing-tests.el --- jsonrpc.el over framed process output -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; jsonrpc.el's filter takes the bodies the process layer framed
;; (ledger/divergences/LISP-JSONRPC-FRAMING.md): messages keep their order
;; when a read happens inside the reading, and none is lost when the
;; reading is cut short.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'jsonrpc)

(defmacro jsonrpc-framing-tests--with-proc (proc received &rest body)
  "Run BODY with PROC a framed jsonrpc process and RECEIVED the ids of the
messages its connection received, newest first.  Every dispatch has one
time, as two reads in the same clock tick would."
  (declare (indent 2))
  `(let* ((,proc (make-pipe-process :name "jsonrpc-framing" :noquery t))
          (,received nil)
          (now (current-time)))
     (set-process-buffer ,proc (generate-new-buffer " *jsonrpc-framing*" t))
     (unwind-protect
         (cl-letf (((symbol-function 'jsonrpc-connection-receive)
                    (lambda (_conn msg) (push (plist-get msg :id) ,received)))
                   ((symbol-function 'current-time) (lambda () now)))
           ,@body)
       (kill-buffer (process-buffer ,proc))
       (delete-process ,proc))))

(defun jsonrpc-framing-tests--run-timers (done)
  "Run timers until DONE says t, at most five seconds."
  (with-timeout (5 (error "Messages never received"))
    (while (not (funcall done)) (accept-process-output nil 0.01))))

(ert-deftest jsonrpc-framing-two-reads-are-received-in-order ()
  ;; Two reads' messages, their timers at one time, are received as sent.
  (jsonrpc-framing-tests--with-proc proc received
    (jsonrpc--process-filter proc (list "{\"id\":1}" "{\"id\":2}"))
    (jsonrpc--process-filter proc (list "{\"id\":3}"))
    (jsonrpc-framing-tests--run-timers (lambda () (= (length received) 3)))
    (should (equal (reverse received) '(1 2 3)))))

(ert-deftest jsonrpc-framing-a-read-inside-the-reading-keeps-the-order ()
  (jsonrpc-framing-tests--with-proc proc received
    (cl-letf (((symbol-function 'jsonrpc--warn)
               (lambda (&rest _) (jsonrpc--process-filter proc (list "{\"id\":4}")))))
      (jsonrpc--process-filter proc (list "{\"id\":1}" "not json" "{\"id\":2}" "{\"id\":3}")))
    (jsonrpc-framing-tests--run-timers (lambda () (= (length received) 4)))
    (should (equal (reverse received) '(1 2 3 4)))))

(ert-deftest jsonrpc-framing-a-read-cut-short-loses-nothing ()
  (jsonrpc-framing-tests--with-proc proc received
    (cl-letf (((symbol-function 'jsonrpc--warn) (lambda (&rest _) (throw 'cut nil))))
      (catch 'cut (jsonrpc--process-filter proc (list "{\"id\":1}" "not json" "{\"id\":2}"))))
    (jsonrpc-framing-tests--run-timers (lambda () (= (length received) 2)))
    (should (equal (reverse received) '(1 2)))))

;; A pty cannot carry JSON-RPC: the connection refuses one and names the
;; fix; one it made goes with its stderr buffer, one it was given makes it
;; no buffer.
(ert-deftest jsonrpc-framing-a-pty-is-refused-with-its-fix ()
  (if (eq system-type 'windows-nt)
      ;; Windows has no pty: a process asked for one is made on a pipe, so
      ;; the connection accepts and frames it as any pipe.
      (let ((made nil) (given nil) (made-conn nil) (given-conn nil))
        (unwind-protect
            (progn
              (setq made-conn
                    (make-instance 'jsonrpc-process-connection :name "jsonrpc-framing-pty"
                                   :process (lambda ()
                                              (setq made (make-process
                                                          :name "jsonrpc-framing-pty"
                                                          :command '("sleep" "5")
                                                          :connection-type 'pty :noquery t)))))
              (should (process-live-p made))
              (should-not (process-tty-name made))
              (should (eq (jsonrpc--process made-conn) made))
              (should (eq (car (process-framing made)) 'content-length))
              (should (equal (jsonrpc-stderr-buffer made-conn)
                             (get-buffer " *jsonrpc-framing-pty stderr*")))
              (should-not (get-buffer "*jsonrpc-framing-pty stderr*"))
              (setq given (make-process :name "jsonrpc-framing-given"
                                        :command '("sleep" "5")
                                        :connection-type 'pty :noquery t))
              (setq given-conn
                    (make-instance 'jsonrpc-process-connection :name "jsonrpc-framing-given"
                                   :process given))
              (should (eq (jsonrpc--process given-conn) given))
              (should (process-live-p given))
              (should (eq (car (process-framing given)) 'content-length))
              (should (equal (jsonrpc-stderr-buffer given-conn)
                             (get-buffer " *jsonrpc-framing-given stderr*")))
              (should-not (get-buffer "*jsonrpc-framing-given stderr*")))
          (when made-conn (jsonrpc-shutdown made-conn t))
          (when given-conn (jsonrpc-shutdown given-conn t))
          (when (process-live-p made) (delete-process made))
          (when (process-live-p given) (delete-process given))))
    (let* ((made nil)
           (err (should-error
                 (make-instance 'jsonrpc-process-connection :name "jsonrpc-framing-pty"
                                :process (lambda () (setq made (make-process :name "jsonrpc-framing-pty"
                                                                             :command '("sleep" "5")
                                                                             :connection-type 'pty :noquery t)))))))
      (should (string-match-p ":connection-type 'pipe" (error-message-string err)))
      (should-not (process-live-p made))
      (should-not (get-buffer "*jsonrpc-framing-pty stderr*"))
      (should-not (get-buffer " *jsonrpc-framing-pty stderr*")))
    (let ((given (make-process :name "jsonrpc-framing-given" :command '("sleep" "5")
                               :connection-type 'pty :noquery t)))
      (unwind-protect
          (progn
            (should-error (make-instance 'jsonrpc-process-connection :name "jsonrpc-framing-given" :process given))
            (should (process-live-p given))
            (should-not (get-buffer "*jsonrpc-framing-given stderr*")))
        (delete-process given)))))

;; Over `romacs-remote' a server gets the connection type it asks for: a
;; pipe carries JSON-RPC framed as a local one's, and a pty is refused with
;; the same fix (`/mock:' runs the remote side here).
(ert-deftest jsonrpc-framing-a-remote-pipe-carries-json-rpc ()
  (require 'romacs-remote)
  (let* ((directory (make-temp-file "jsonrpc-framing-remote-" t))
         (default-directory (concat "/mock:local:" directory "/"))
         (received nil)
         (make (lambda (type)
                 (lambda () (make-process :name "jsonrpc-framing-remote" :command '("cat")
                                          :connection-type type :file-handler t :noquery t))))
         (conn (make-instance 'jsonrpc-process-connection :name "jsonrpc-framing-remote"
                              :process (funcall make 'pipe)
                              :notification-dispatcher (lambda (_conn method params)
                                                         (push (list method params) received)))))
    (unwind-protect
        (progn
          (should-not (process-tty-name (jsonrpc--process conn)))
          (jsonrpc-notify conn 'ping '(:n 1))
          (with-timeout (5 (error "Never echoed")) (while (not received) (accept-process-output nil 0.01)))
          (should (equal received '((ping (:n 1)))))
          (should (string-match-p ":connection-type 'pipe"
                                  (error-message-string
                                   (should-error (make-instance 'jsonrpc-process-connection
                                                                :name "jsonrpc-framing-remote-pty"
                                                                :process (funcall make 'pty)))))))
      (process-send-eof (jsonrpc--process conn))
      (jsonrpc-shutdown conn t)
      (delete-directory directory t))))

;; A factory that fails leaves no stderr buffer behind.
(ert-deftest jsonrpc-framing-a-failed-factory-leaves-nothing ()
  (should-error (make-instance 'jsonrpc-process-connection :name "jsonrpc-framing-fails"
                               :process (lambda () (error "No route"))))
  (should-not (get-buffer "*jsonrpc-framing-fails stderr*")))

(provide 'jsonrpc-framing-tests)
;;; jsonrpc-framing-tests.el ends here
