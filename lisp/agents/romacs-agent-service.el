;;; romacs-agent-service.el --- The agent session protocol, served  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Serve local and relayed agent clients over JSON-RPC lines.
;; See doc/agent-protocol.org for the wire format and
;; `romacs-agent-service--methods' for the handlers.
;;
;; A list watch starts with board rows and follows their revisions.
;; Opening a session reads its row, cursor and pending requests without
;; loading it.  Once loaded, its events follow that cursor.

;;; Code:

(require 'cl-lib)
(require 'romacs-agent)
(require 'romacs-agent-rpc)
(require 'romacs-agent-index)
(require 'romacs-agent-service-peer)
(require 'romacs-agent-service-subscriptions)
(require 'romacs-agent-service-list)
(require 'romacs-agent-service-commands)
(require 'romacs-agent-service-catalog)
(require 'romacs-agent-service-history)
(require 'romacs-mcp)

(defvar romacs-agent-service--listeners nil
  "Each listener and its socket's node, (PROCESS SOCKET . NODE): the local
clients' and the relay's; a socket is deleted only while it is ours.")

(defconst romacs-agent-service--whole-every 60
  "Seconds between checks for session ids and stale summaries.")

(defvar romacs-agent-service--poll-timer nil "Looks at the store, prunes tokens, every few seconds.")

(defvar romacs-agent-service--polling nil "Current scan ticket, a list of the service generation, or nil.")

(defvar romacs-agent-service--idle-timer nil "Checks session ids after the editor is idle.")

(defvar romacs-agent-service--pruned-at 0
  "When the commands kept were last pruned: once an hour, at idle.")

;;; Places and the listener

(defun romacs-agent-service-socket ()
  "Where the service listens: `service.sock' in a directory of its own in
the agents' runtime directory, its user's alone."
  (expand-file-name "service/service.sock" (romacs-agent--runtime-root)))

;;;###autoload
(defun romacs-agent-service-start (&optional socket)
  "Serve the agent session protocol on SOCKET (`romacs-agent-service-socket'
by default), and to the relay (`romacs-relay') on `service-relay.sock'
beside it, in a directory of this user's alone, replacing only a socket
of this user's that nothing answers at."
  (interactive)
  (when romacs-agent-service--listeners (user-error "The agents service already runs"))
  (romacs-agent-store--require-owner)
  (let ((socket (or socket (romacs-agent-service-socket))))
    (condition-case err
        (progn
          (setq romacs-agent-service--generation (romacs-agent--uuid)
                romacs-agent-service--list (romacs-agent-service--list-make))
          (romacs-agent-service--listen socket #'romacs-agent-service--accept)
          (romacs-agent-service--listen (expand-file-name "service-relay.sock" (file-name-directory socket))
                                        #'romacs-agent-service--accept-relayed)
          (add-hook 'romacs-agent-event-functions #'romacs-agent-service--event)
          (add-hook 'romacs-agent-loaded-functions #'romacs-agent-service--loaded)
          (setq romacs-agent-service--poll-timer (run-at-time 3 3 #'romacs-agent-service--poll))
          (add-hook 'kill-emacs-hook #'romacs-agent-service-stop))
      (error (romacs-agent-service-stop) (signal (car err) (cdr err))))
    socket))

(defun romacs-agent-service--listen (socket accept)
  "Listen on SOCKET, its connections made by ACCEPT, in a directory of this
user's alone, replacing only a stale socket of this user's."
  (romacs-mcp--prepare-socket
   socket (format "%s is there and is no stale socket of yours" socket)
   (format "%s changed while the service started" socket))
  (let ((process (make-network-process :name "romacs-agent-service" :family 'local :service socket
                                       :server t :noquery t :coding 'no-conversion
                                       :filter #'romacs-agent-service--filter
                                       :sentinel #'romacs-agent-service--sentinel
                                       :log accept)))
    (push (cons process (cons socket (romacs-mcp--socket-id socket))) romacs-agent-service--listeners)))

(defun romacs-agent-service-stop ()
  "Stop serving: close every connection, and the sockets while they are ours."
  (interactive)
  (remove-hook 'romacs-agent-event-functions #'romacs-agent-service--event)
  (remove-hook 'romacs-agent-loaded-functions #'romacs-agent-service--loaded)
  (remove-hook 'kill-emacs-hook #'romacs-agent-service-stop)
  (dolist (timer (list romacs-agent-service--refresh-timer romacs-agent-service--poll-timer
                       romacs-agent-service--idle-timer))
    (when (timerp timer) (cancel-timer timer)))
  (mapc #'romacs-agent-rpc-close romacs-agent-service--peers)
  (pcase-dolist (`(,process ,socket . ,node) romacs-agent-service--listeners)
    (when (process-live-p process) (delete-process process))
    (when (and node (equal (romacs-mcp--socket-id socket) node))
      (let (delete-by-moving-to-trash) (delete-file socket))))
  (setq romacs-agent-service--listeners nil
        romacs-agent-service--peers nil romacs-agent-service--refresh-timer nil romacs-agent-service--poll-timer nil
        romacs-agent-service--list nil romacs-agent-service--dirty nil
        romacs-agent-service--whole-at 0 romacs-agent-service--idle-timer nil
        romacs-agent-service--commands-root nil)
  (clrhash romacs-agent-service--units))

;;; Service events and timers

(defun romacs-agent-service--event (session event)
  "SESSION raised EVENT: its row may have changed, and its subscribers are
sent its record unit once it is whole.  Never signals: it runs in the
session's fold."
  (condition-case err
      (let ((id (romacs-agent-id session)))
        (when (romacs-agent-service--listening-p)
          (push id romacs-agent-service--dirty)
          (romacs-agent-service--refresh-soon))
        (romacs-agent-service--unit-event id session event))
    (error (message "romacs-agent-service: %s" (error-message-string err)))))

(defun romacs-agent-service--whole-when-idle ()
  "Check stored ids and stale summaries with a reader after two idle seconds."
  (when (and (romacs-agent-service--listening-p)
             (not (timerp romacs-agent-service--idle-timer)))
    (setq romacs-agent-service--idle-timer
          (run-with-idle-timer 2 nil (lambda ()
                                       (setq romacs-agent-service--idle-timer nil)
                                       (when (romacs-agent-service--listening-p)
                                         (romacs-agent-service--reconcile-ids))
                                       (when (> (- (float-time) romacs-agent-service--pruned-at) 3600)
                                         (setq romacs-agent-service--pruned-at (float-time))
                                         (romacs-agent-service--commands-prune)))))))

(defun romacs-agent-service--poll-store (generation)
  "Pick up changes to the store for GENERATION, allowing one scan at a time."
  (let ((place romacs-agent-service--store-place) (ticket (list generation)))
    (setq romacs-agent-service--polling ticket)
    (pcase-let ((`(,ids . ,next)
                 (unwind-protect (funcall romacs-agent-rows-since place)
                   (when (eq ticket romacs-agent-service--polling)
                     (setq romacs-agent-service--polling nil)))))
      ;; The service may have restarted while the scan waited. A catch-up
      ;; in the same service keeps its newer place but still needs the ids.
      (when (and (eq generation romacs-agent-service--generation)
                 (romacs-agent-service--listening-p))
        (when (eq place romacs-agent-service--store-place)
          (setq romacs-agent-service--store-place next))
        (setq romacs-agent-service--dirty (append ids romacs-agent-service--dirty))))))

(defun romacs-agent-service--poll ()
  "Pick up changes by other processes and drop expired tokens."
  (when (and romacs-agent-rows-since
             (not (memq romacs-agent-service--generation romacs-agent-service--polling))
             (romacs-agent-service--listening-p))
    (romacs-agent-service--poll-store romacs-agent-service--generation))
  (dolist (rpc romacs-agent-service--peers)
    (let ((peer (romacs-agent-rpc-data rpc)))
      (setf (romacs-agent-service--peer-tokens peer)
            (cl-remove-if #'romacs-agent-service--expired-p
                          (romacs-agent-service--peer-tokens peer)))))
  (when (romacs-agent-service--listening-p)
    (when (> (- (float-time) romacs-agent-service--whole-at) romacs-agent-service--whole-every)
      (romacs-agent-service--whole-when-idle))
    (when romacs-agent-service--dirty (romacs-agent-service--refresh-soon))))

;;; Request dispatch

(defun romacs-agent-service--sentinel (process _event)
  (unless (process-live-p process)
    (let ((rpc (process-get process 'romacs-agent-rpc)))
      (setq romacs-agent-service--peers (delq rpc romacs-agent-service--peers))
      ;; A session no connection has open any more keeps nothing.
      (when rpc
        (maphash (lambda (id _) (unless (romacs-agent-service--subscriptions id) (remhash id romacs-agent-service--units)))
                 (romacs-agent-service--peer-open (romacs-agent-rpc-data rpc)))))))

(defun romacs-agent-service--filter (process chunk)
  (when-let* ((rpc (process-get process 'romacs-agent-rpc)))
    (let ((lines (romacs-agent-rpc-lines rpc chunk)))
      (if (eq lines 'over)
          (romacs-agent-rpc-close rpc)
        ;; No more of them once one closed it.
        (while (and lines (romacs-agent-rpc-live-p rpc))
          (romacs-agent-service--handle rpc (pop lines)))))))

(defconst romacs-agent-service--methods
  '(("agents/hello" . romacs-agent-service--hello)
    ("agents/sessions.watch" . romacs-agent-service--watch)
    ("agents/page" . romacs-agent-service--page)
    ("agents/session.open" . romacs-agent-service--open)
    ("agents/session.close" . romacs-agent-service--close)
    ("agents/session.history" . romacs-agent-service--history)
    ("agents/send" . romacs-agent-service--send)
    ("agents/answer" . romacs-agent-service--answer-request)
    ("agents/interrupt" . romacs-agent-service--interrupt)
    ("agents/select" . romacs-agent-service--select)
    ("agents/settle" . romacs-agent-service--settle)
    ("agents/rename" . romacs-agent-service--rename)
    ("agents/start" . romacs-agent-service--start)
    ("agents/projects.list" . romacs-agent-service--projects-list)
    ("agents/providers.list" . romacs-agent-service--providers-list))
  "Each method served and its function, called with the connection and
the params; it returns the result, or signals `romacs-agent-service-error',
or returns a function, called with a responder that sends the result (or,
given (error CODE KIND MESSAGE), that error) once it is had.")

(defun romacs-agent-service--answer (rpc id method params)
  "The reply to the request ID of METHOD with PARAMS on RPC, or nil when its
method answers later (it sends it then)."
  (condition-case err
      (let ((function (cdr (assoc method romacs-agent-service--methods))))
        (cond ((and (not (romacs-agent-service--peer-hello (romacs-agent-rpc-data rpc)))
                    (not (equal method "agents/hello")))
               (romacs-agent-service--fail -32002 "not-initialized" "Say agents/hello first"))
              ((null function) (romacs-agent-service--fail -32601 "unknown-method" "No such method"))
              ((not (hash-table-p params)) (romacs-agent-service--fail -32602 "bad-params" "Params must be an object")))
        (let ((result (funcall function rpc params)))
          (if (functionp result)
              (progn (funcall result (lambda (answer)
                                       (romacs-agent-rpc-send
                                        rpc (pcase answer
                                              (`(error ,code ,kind ,text) (romacs-agent-rpc-error id code kind text))
                                              (_ (romacs-agent-rpc-result id answer))))))
                     nil)
            (romacs-agent-rpc-result id result))))
    (romacs-agent-service-error
     (pcase-let ((`(,code ,kind ,text ,data) (cdr err))) (romacs-agent-rpc-error id code kind text data)))
    (error (romacs-agent-rpc-error id -32603 "internal" (error-message-string err)))))

(defun romacs-agent-service--handle (rpc line)
  "Answer the message LINE on RPC: a request is answered; a notification
from a client, of which none is defined, is ignored."
  (let* ((message (romacs-agent-rpc-parse line))
         (id (and message (gethash "id" message :none)))
         (method (and message (gethash "method" message))))
    (cond
     ;; A relay's connection says who called first.
     ((null (romacs-agent-service--peer-identity (romacs-agent-rpc-data rpc)))
      (if message (romacs-agent-service--transport rpc message) (romacs-agent-rpc-close rpc)))
     ((null message)
      (romacs-agent-rpc-send rpc (romacs-agent-rpc-error nil -32700 "parse-error" "Not a JSON object")))
     ((eq id :none))
     ;; Its id echoed only when it may be (Framing): a string or a number,
     ;; 128 bytes at most.
     ((or (not (or (stringp id) (numberp id))) (> (string-bytes (json-serialize id)) 128))
      (romacs-agent-rpc-send rpc (romacs-agent-rpc-error nil -32600 "bad-request" "A request id is a string or number of 128 bytes at most")))
     ((or (not (equal (gethash "jsonrpc" message) "2.0")) (not (stringp method)))
      (romacs-agent-rpc-send rpc (romacs-agent-rpc-error id -32600 "bad-request" "Not a JSON-RPC 2.0 request")))
     (t (when-let* ((reply (romacs-agent-service--answer rpc id method
                                                         (gethash "params" message (make-hash-table :test #'equal)))))
          (romacs-agent-rpc-send rpc reply))))))

;;; Session queries

(defun romacs-agent-service--page (rpc params)
  "`agents/page': the rest of a paged reply, by its token."
  (let* ((peer (romacs-agent-rpc-data rpc))
         (token (gethash "more" params))
         (entry (assoc token (romacs-agent-service--peer-tokens peer))))
    (setf (romacs-agent-service--peer-tokens peer) (delq entry (romacs-agent-service--peer-tokens peer)))
    (if (or (null entry) (romacs-agent-service--expired-p entry))
        (romacs-agent-service--fail -32017 "stale" "The token expired: start the call again")
      (let ((state (cddr entry)))
        (funcall (or (plist-get state :page) #'romacs-agent-service--paged) rpc state)))))

(defun romacs-agent-service--projects-list (_rpc _params)
  "`agents/projects.list': each project sessions worked in, newest first."
  (romacs-agent-service--catch-up)
  (romacs-agent-service-catalog-projects (romacs-agent-service--list-rows romacs-agent-service--list)))

(defun romacs-agent-service--providers-list (_rpc _params)
  "`agents/providers.list': enabled instances and the models they offer."
  (romacs-agent-service-catalog-providers))

(defun romacs-agent-service--read-session (id)
  "Read session ID without loading it into the editor."
  (or (and (stringp id)
           (or (romacs-agent-loaded id) (romacs-agent-index-session id)))
      (romacs-agent-service--fail -32010 "unknown-session" "No such session")))

(defun romacs-agent-service--open (rpc params)
  "Reply to `agents/session.open' with a row, cursor and pending requests."
  (romacs-agent-service--catch-up)
  (let* ((id (gethash "id" params))
         (session (romacs-agent-service--read-session id))
         (seq (romacs-agent-service--last-seq session))
         (cursor (romacs-agent-service--cursor session seq))
         (row (gethash id (romacs-agent-service--list-rows romacs-agent-service--list)))
         (requests (romacs-agent-service--requests session))
         (pending (cl-loop for request being the hash-values of requests
                           collect (romacs-agent-service--request-wire request)))
         (page (romacs-agent-service--pending-page rpc (list :rest pending)))
         (reply (romacs-agent-rpc-object
                 "revision" 0 "cursor" cursor "row" (or row :null)
                 "pending" (gethash "pending" page) "answering" [] "queue" []
                 "undelivered" [] "more" (gethash "more" page))))
    ;; A failed reply must leave no subscription.
    (puthash id (romacs-agent-service--subscription-make :cutoff seq :pending requests)
             (romacs-agent-service--peer-open (romacs-agent-rpc-data rpc)))
    reply))

(defun romacs-agent-service--history (rpc params)
  "`agents/session.history': session ID's record units with AFTER < seq
<= UPTO, or, with no AFTER, its last turns up to UPTO."
  (let* ((id (gethash "id" params))
         (upto (gethash "upto" params))
         (after (gethash "after" params))
         (turns (let ((n (gethash "turns" params))) (if (and (integerp n) (> n 0)) (min n 50) 3)))
         (records (let ((n (gethash "records" params)))
                    (if (and (integerp n) (> n 0))
                        (min n romacs-agent-service--records)
                      romacs-agent-service--records)))
         (session (romacs-agent-service--read-session id)))
    (unless (and (integerp upto) (or (null after) (and (integerp after) (<= after upto))))
      (romacs-agent-service--fail -32602 "bad-params" "upto, and after when given, are seqs, after <= upto"))
    (romacs-agent-service-history-read
     rpc
     (list :unit-budget romacs-agent-service--unit-budget
           :live-peer-p (lambda (peer) (and (romacs-agent-rpc-live-p peer) (memq peer romacs-agent-service--peers)))
           :epoch #'romacs-agent-service--epoch
           :adapter #'romacs-agent-service--adapter
           :bounded #'romacs-agent-service--bounded
           :token #'romacs-agent-service--token)
     session upto after turns records)))

(provide 'romacs-agent-service)
;;; romacs-agent-service.el ends here
