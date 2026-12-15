;;; romacs-agent-client-tests.el --- Following an agent session -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'cl-lib)
(require 'romacs-agent-client)

(defmacro romacs-agent-client-tests--with-follow (&rest body)
  "Follow one session on CLIENT, recording SENT requests and NOTICES newest first."
  (declare (indent 0) (debug t))
  `(let* ((client (romacs-agent-client--make))
          (sent nil) (notices nil)
          (romacs-agent-client-follow-functions
           (list (lambda (_client _id notice)
                   (push (pcase notice
                           (`(pending ,requests) (list 'pending (hash-table-count requests)))
                           (_ notice))
                         notices)))))
     (cl-letf (((symbol-function 'romacs-agent-client-live-p) #'always)
               ((symbol-function 'romacs-agent-rpc-send) (lambda (_ message) (push message sent))))
       (romacs-agent-client-follow client "chat" 3 10)
       ,@body)))

(defun romacs-agent-client-tests--reply (client &rest pairs)
  "Answer the last request of CLIENT with the result PAIRS."
  (romacs-agent-client--receive
   client (romacs-agent-rpc-result (romacs-agent-client-next client)
                                   (apply #'romacs-agent-rpc-object pairs))))

(ert-deftest romacs-agent-client-pending-page-expires-three-times ()
  (romacs-agent-client-tests--with-follow
    (dotimes (_ 3)
      (romacs-agent-client-tests--reply client "more" "next")
      (romacs-agent-client--receive
       client (romacs-agent-rpc-error (romacs-agent-client-next client) -32000 "stale" "Expired")))
    (should (equal (mapcar (lambda (request) (gethash "method" request)) (reverse sent))
                   '("agents/session.open" "agents/page" "agents/session.open" "agents/page"
                     "agents/session.open" "agents/page" "agents/session.close")))
    (should (equal (mapcar #'car notices) '(failed)))
    (should (equal (gethash "message" (cadar notices)) "Expired"))
    (should-not (gethash "chat" (romacs-agent-client-follows client)))))

(ert-deftest romacs-agent-client-ignores-pages-from-previous-opens ()
  (dolist (replace '(nil t))
    (romacs-agent-client-tests--with-follow
      (romacs-agent-client-tests--reply client "more" "next")
      (let ((page (romacs-agent-client-next client)))
        (if replace (romacs-agent-client-follow client "chat" 3 10)
          (romacs-agent-client-open client "chat"))
        (romacs-agent-client-tests--reply client "cursor" (romacs-agent-rpc-object "seq" 3))
        (let ((history (car sent)))
          (romacs-agent-client--receive client (romacs-agent-rpc-error page -32000 "stale" "Expired"))
          (should (eq history (car sent)))
          (romacs-agent-client-tests--reply client "cursor" (romacs-agent-rpc-object "seq" 3))
          (should (equal (reverse notices) '((pending 0) (drawn nil nil)))))))))

(ert-deftest romacs-agent-client-draws-history-before-held-live-notices ()
  (romacs-agent-client-tests--with-follow
    (let* ((cursor (romacs-agent-rpc-object "seq" 8))
           (handle (romacs-agent-rpc-object "id" "a"))
           (request (romacs-agent-rpc-object "handle" handle))
           (event (romacs-agent-rpc-object "session" "chat" "revision" 2 "seq" 9)))
      (romacs-agent-client-tests--reply client "revision" 0 "cursor" cursor "more" "next")
      (romacs-agent-client--receive
       client (romacs-agent-rpc-notification
               "agents/pending.resolved" (romacs-agent-rpc-object "session" "chat" "revision" 1 "handle" handle)))
      (romacs-agent-client-tests--reply client "pending" (vector request))
      (romacs-agent-client--receive client (romacs-agent-rpc-notification "agents/event" event))
      (romacs-agent-client-tests--reply client "cursor" (romacs-agent-rpc-object "seq" 6) "units" [5 6] "from" 4)
      (should (equal (gethash "after" (gethash "params" (car sent))) 6))
      (should-not notices)
      (romacs-agent-client-tests--reply client "cursor" cursor "units" [7 8])
      (should (equal (reverse notices) `((pending 1) (drawn (5 6 7 8) 4) (pending 0) (more (,event))))))))

(provide 'romacs-agent-client-tests)
;;; romacs-agent-client-tests.el ends here
