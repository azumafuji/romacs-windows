;;; romacs-mcp-peer.el --- Peers, replies and deferred calls  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; A reply belongs to the connection that requested it.  Keep the peer
;; and request ID together while a tool waits for its result.

;;; Code:

(require 'cl-lib)
(require 'json)
(require 'server)
(require 'romacs-agent-rpc)

(defgroup romacs-mcp nil
  "Native owner-controlled MCP endpoint."
  :group 'external)

(defcustom romacs-mcp-send-timeout 0.25
  "Seconds before closing an owned peer whose response send has not returned."
  :type 'number :group 'romacs-mcp)

(defconst romacs-mcp--output-limit 131072
  "Maximum bytes of one response line, including its newline.")

(defvar romacs-mcp--boot nil)
(defvar romacs-mcp--generation 0)
(defvar romacs-mcp--peers nil)
(defvar romacs-mcp--queue nil)
(defvar romacs-mcp--queued (make-hash-table :test #'equal)
  "Each queued request with an id, by (PEER . ID): a relay withdraws one
without a scan.")
(defvar romacs-mcp--active nil)

(defvar romacs-mcp--deferred nil
  "Admitted (REQUEST ID POLL MODERN DEADLINE CLEANUP) entries.
DEADLINE is nil for clocked polls.  A turn takes POLL while running it,
leaving :running, :again on another wake, or :retired.")
(defvar romacs-mcp--deferred-timer nil
  "The clock polling deferred requests, while one needs it.")
(defvar romacs-mcp--deferred-alarm nil
  "A one-shot timer at the earliest deadline of the woken deferred requests.")
(defvar romacs-mcp--deferred-woken nil
  "Non-nil while a wake's pass of the deferred requests is due.")
(defvar romacs-mcp--polling nil
  "The deferred request whose poll runs now (`romacs-mcp-deferred-retime').")
(defvar romacs-mcp--deferred-index (make-hash-table :test #'equal)
  "(PEER . ID) of each deferred request to its entry, for withdrawal.")

(defun romacs-mcp--unqueue (request)
  "Remove REQUEST from the queue index and return it."
  (when-let* ((message (plist-get request :message))
              ((hash-table-p message))
              (id (gethash "id" message nil)))
    (remhash (cons (plist-get request :peer) id) romacs-mcp--queued))
  request)

(defvar romacs-mcp-peer-close-functions nil
  "Functions called with a peer whose connection is retired.")
(defvar romacs-mcp-failure-functions nil
  "Functions called when a tool call fails: with the peer, the tool's name,
its arguments (a table), the error's message, and whether it was refused
\(an unknown tool, arguments its schema does not take, a `user-error')
rather than broken.  Errors in them are dropped: the call's answer stands.")

(defun romacs-mcp--failed (peer name arguments message refused)
  "Tell `romacs-mcp-failure-functions' that PEER's call of tool NAME failed."
  (dolist (function romacs-mcp-failure-functions)
    (with-demoted-errors "romacs-mcp-failure-functions: %S"
      (funcall function peer name arguments message refused))))

(defalias 'romacs-mcp--object #'romacs-agent-rpc-object)

(defun romacs-mcp-identity ()
  "Return the stable process identity, independent of endpoint restarts."
  (unless romacs-mcp--boot
    (setq romacs-mcp--boot
          (format "%s:%s:%s" (emacs-pid) (float-time) (random))))
  (romacs-mcp--object "instance" romacs-mcp--boot "pid" (emacs-pid)
                       "runtime" emacs-version "serverName" server-name
                       "endpointGeneration" romacs-mcp--generation))

(defun romacs-mcp-check-instance (arguments)
  "Refuse when ARGUMENTS name another process incarnation.  A call that
names none runs on the Romacs it reaches; naming one (romacs_identity)
refuses a call meant for a Romacs that has since restarted."
  (let ((given (gethash "instance" arguments :absent)))
    (unless (or (eq given :absent) (equal given (gethash "instance" (romacs-mcp-identity))))
      (user-error "Romacs instance mismatch. Call romacs_identity to check the current instance."))))

(defun romacs-mcp--live-p (peer generation)
  "Return non-nil if PEER still belongs to endpoint GENERATION."
  (and (= generation romacs-mcp--generation)
       (memq peer romacs-mcp--peers) (process-live-p peer)))

(defvar romacs-mcp--closing nil
  "Peers whose close functions are running: a function that closes its
peer again does not run them twice.")

(defun romacs-mcp--close (peer)
  "Retire only PEER, its queue entries and owned send timer."
  (dolist (request romacs-mcp--queue)
    (when (eq peer (plist-get request :peer)) (romacs-mcp--unqueue request)))
  (setq romacs-mcp--peers (delq peer romacs-mcp--peers)
        romacs-mcp--queue
        (cl-remove peer romacs-mcp--queue :key (lambda (request) (plist-get request :peer))))
  (when-let* ((timer (process-get peer 'send-timer)))
    (cancel-timer timer) (process-put peer 'send-timer nil))
  (when (and romacs-mcp--active (eq peer (plist-get romacs-mcp--active :peer)))
    (setf (plist-get romacs-mcp--active :cancelled) t))
  (dolist (entry (copy-sequence romacs-mcp--deferred))
    (when (eq peer (plist-get (car entry) :peer)) (romacs-mcp--retire-deferred entry t)))
  (unless (memq peer romacs-mcp--closing)
    (let ((romacs-mcp--closing (cons peer romacs-mcp--closing)))
      (run-hook-with-args 'romacs-mcp-peer-close-functions peer)))
  ;; Like `delete-process', never kill PEER's buffer: the listener's
  ;; filter gives connections none, so any buffer is not ours.
  (when (process-live-p peer) (delete-process peer)))

(defun romacs-mcp--sentinel (peer _event)
  "Retire PEER when its native transport closes; ignore EVENT."
  (unless (process-live-p peer) (romacs-mcp--close peer)))

;;; Reply encoding and delivery

(defun romacs-mcp--valid-char-p (char)
  "Whether CHAR is a Unicode scalar value (JSON can carry it)."
  (and (<= char #x10FFFF) (not (<= #xD800 char #xDFFF))))

(defun romacs-mcp--unicode (text)
  "TEXT as JSON can carry it: TEXT itself when it serializes (a native
check), else with each raw byte, surrogate or character past Unicode
replaced by U+FFFD, one for one, so a buffer's coordinates in a tool's
result stay true.  A unibyte TEXT is bytes, one character each, as its
buffer counts them: a byte past ASCII is a raw byte."
  (let ((text (if (multibyte-string-p text) text (string-to-multibyte text))))
    (if (ignore-errors (json-serialize text) t)
        text
      (concat (mapcar (lambda (char) (if (romacs-mcp--valid-char-p char) char #xFFFD)) text)))))

(defun romacs-mcp--unicode-tree (value &optional depth)
  "VALUE with every string in it, a key too, as `romacs-mcp--unicode'
makes it: hash tables, vectors, alists and plists.  A circular list, or
nesting deeper than JSON's limit, is left as it is: serializing it is
refused as before."
  (let ((depth (or depth 0)))
    (cond ((> depth 10000) value)
          ((stringp value) (romacs-mcp--unicode value))
          ((vectorp value) (vconcat (mapcar (lambda (item) (romacs-mcp--unicode-tree item (1+ depth))) value)))
          ((hash-table-p value)
           (let ((copy (make-hash-table :test (hash-table-test value) :size (hash-table-count value))))
             (maphash (lambda (key item)
                        (puthash (romacs-mcp--unicode-tree key (1+ depth))
                                 (romacs-mcp--unicode-tree item (1+ depth)) copy))
                      value)
             copy))
          ((and (consp value) (condition-case nil (progn (length value) nil) (circular-list t) (error nil)))
           value)
          ((consp value)
           (let ((items nil) (tail value))
             (while (consp tail)
               (push (romacs-mcp--unicode-tree (car tail) (1+ depth)) items)
               (setq tail (cdr tail)))
             (nconc (nreverse items) (romacs-mcp--unicode-tree tail (1+ depth)))))
          (t value))))

(defun romacs-mcp--unicode-value (value)
  "VALUE, a JSON value, as JSON can carry it: VALUE itself when it
serializes, else with its strings made Unicode (`romacs-mcp--unicode-tree')."
  (if (ignore-errors (json-serialize value :false-object :false :null-object :null) t)
      value
    (romacs-mcp--unicode-tree value)))

(defun romacs-mcp--result (value failed modern)
  "Return the MODERN or legacy tool envelope for VALUE, an error if FAILED.
Its text is Unicode: a raw byte in VALUE becomes U+FFFD, not a refusal."
  (let* ((text (romacs-mcp--unicode
                (if (stringp value) value
                  (decode-coding-string
                   (json-serialize (romacs-mcp--unicode-value value) :false-object :false :null-object :null)
                   'utf-8))))
         (result (romacs-mcp--object
                  "content" (vector (romacs-mcp--object "type" "text" "text" text))
                  "isError" (if failed t :false))))
    (when modern (puthash "resultType" "complete" result))
    result))

(defun romacs-mcp--encode (response)
  "Return RESPONSE encoded as JSON, or nil if it cannot be encoded."
  (condition-case nil
      (json-serialize response :false-object :false :null-object :null)
    (error nil)))

(defun romacs-mcp--wire (response &optional report)
  "Encode RESPONSE as a line, substituting an error if too big or invalid.
With REPORT return (LINE . ORIGINAL-P) instead."
  (let* ((json (romacs-mcp--encode response))
         (message (cond ((null json) "Response cannot be encoded as JSON")
                        ((>= (string-bytes json) romacs-mcp--output-limit)
                         "Response exceeds the output limit"))))
    (when message
      (setq json (romacs-mcp--encode
                  (romacs-mcp--object
                   "jsonrpc" "2.0" "id" (gethash "id" response :null)
                   "error" (romacs-mcp--object "code" -32603 "message" message))))
      (unless (and json (< (string-bytes json) romacs-mcp--output-limit))
        (setq json (json-serialize
                    (romacs-mcp--object
                     "jsonrpc" "2.0" "id" :null
                     "error" (romacs-mcp--object "code" -32603 "message" message))))))
    (let ((line (concat json "\n"))) (if report (cons line (not message)) line))))

(defun romacs-mcp--send (request response)
  "Send RESPONSE while REQUEST lives.  Return true for the original only.
A successful send does not acknowledge receipt.  Close an unread peer."
  (let* ((peer (plist-get request :peer))
         (generation (plist-get request :generation))
         (wire (romacs-mcp--wire response t)))
    (when (and (not (plist-get request :cancelled)) (romacs-mcp--live-p peer generation))
      (let ((timer (run-at-time
                    romacs-mcp-send-timeout nil
                    (lambda ()
                      (when (romacs-mcp--live-p peer generation)
                        (romacs-mcp--close peer))))))
        (process-put peer 'send-timer timer)
        (unwind-protect
            (condition-case nil
                (progn (process-send-string peer (car wire))
                       (and (cdr wire) (not (plist-get request :cancelled)) (romacs-mcp--live-p peer generation)))
              (error (romacs-mcp--close peer) nil))
          (cancel-timer timer)
          (when (eq timer (process-get peer 'send-timer))
            (process-put peer 'send-timer nil)))))))

(defun romacs-mcp-hold ()
  "From a method handler: answer this request later, and return its handle.
The handler's value is then ignored; `romacs-mcp-reply' answers it.  A
handle whose peer has gone answers nothing."
  (unless romacs-mcp--active (error "No request is being admitted"))
  (setf (plist-get romacs-mcp--active :held) t)
  romacs-mcp--active)

(defun romacs-mcp-reply (handle result &optional error-message)
  "Answer the held request HANDLE with RESULT, or with ERROR-MESSAGE."
  (let ((id (gethash "id" (plist-get handle :message) :null)))
    (romacs-mcp--send
     handle
     (if error-message
         (romacs-mcp--object "jsonrpc" "2.0" "id" id
                             "error" (romacs-mcp--object "code" -32000 "message" error-message))
       (romacs-agent-rpc-result id result)))))

;;; Deferred calls

(defvar romacs-mcp-deferred-finish-function nil
  "Set by a poll to receive whether its original result went to a live peer.
Called once as that poll unwinds, even on cancellation or error.")

(defun romacs-mcp-defer (poll &optional deadline cleanup)
  "Answer later with the car of POLL's first non-nil result or its error.
Call POLL with no arguments every 0.05 seconds, or with a DEADLINE
(a `float-time'), at that time and on `romacs-mcp-deferred-wake'.
Closing or cancelling stops polling.  Call CLEANUP with no arguments
when the request retires."
  (unless (functionp poll) (error "Invalid deferred MCP poll"))
  (list 'romacs-mcp--deferred poll deadline cleanup))

(defun romacs-mcp-deferred-wake ()
  "Something a woken deferred request waits on changed: ask them again at
the next turn of the command loop.  Cheap to call often: one pass a turn."
  (when (and (not romacs-mcp--deferred-woken) (cl-some (lambda (entry) (nth 4 entry)) romacs-mcp--deferred))
    (setq romacs-mcp--deferred-woken t)
    (run-at-time 0 nil #'romacs-mcp--poll-woken)))

(defun romacs-mcp-deferred-retime (deadline)
  "From inside a deferred poll: its request waits from now on as
`romacs-mcp-defer' with DEADLINE says (a chained deferral takes the
inner one's).  Outside a poll, nothing."
  (when romacs-mcp--polling (setcar (nthcdr 4 romacs-mcp--polling) deadline)))

(defun romacs-mcp--retire-deferred (entry &optional drop)
  "Unindex ENTRY, run its cleanup once, and when DROP remove and reschedule."
  (setf (nth 2 entry) :retired)
  (let ((key (cons (plist-get (car entry) :peer) (nth 1 entry))))
    (when (eq (gethash key romacs-mcp--deferred-index) entry) (remhash key romacs-mcp--deferred-index)))
  (when-let* ((cleanup (nth 5 entry)))
    (setf (nth 5 entry) nil)
    (condition-case err (funcall cleanup)
      ((error quit) (message "MCP deferred cleanup: %s" (error-message-string err)))))
  (when (and drop (not romacs-mcp--polling)) (romacs-mcp--schedule-deferred)))

(defun romacs-mcp--poll-clocked ()
  "The clock's pass: the deferred requests with no deadline."
  (romacs-mcp--poll-deferred 'clock))

(defun romacs-mcp--poll-woken ()
  "A wake's or a deadline's pass: the deferred requests with one."
  (romacs-mcp--poll-deferred 'woken))

(defun romacs-mcp--poll-one (entry)
  "Own ENTRY across waits.  Coalesce wakes until its poll returns."
  (pcase-let ((`(,request ,id ,poll ,modern . ,_) entry)
              (romacs-mcp--polling entry) (romacs-mcp-deferred-finish-function nil)
              (failed nil) (done nil) (sent nil))
    (unwind-protect
        (progn
          (while (and (not done) (or (eq (nth 2 entry) poll) (eq (nth 2 entry) :again)))
            (setf (nth 2 entry) :running)
            (setq done
                  (condition-case failure (with-local-quit (funcall poll))
                    ((error quit)
                     (setq failed t)
                     (let ((params (gethash "params" (plist-get request :message))))
                       (when (hash-table-p params)
                         (romacs-mcp--failed (plist-get request :peer) (gethash "name" params)
                                             (gethash "arguments" params) (error-message-string failure)
                                             (eq (car failure) 'user-error))))
                     (list (error-message-string failure))))))
          (when (and done (not (eq (nth 2 entry) :retired)))
            (romacs-mcp--retire-deferred entry)
            (let ((result (romacs-mcp--result (car done) failed modern)))
              (setq sent (romacs-mcp--send request (romacs-agent-rpc-result id result))))))
      (unless (eq (nth 2 entry) :retired) (setf (nth 2 entry) poll))
      (when romacs-mcp-deferred-finish-function
        (condition-case err (funcall romacs-mcp-deferred-finish-function (and sent (not failed)))
          ((error quit) (message "MCP deferred finish: %s" (error-message-string err))))))))

(defun romacs-mcp--poll-deferred (&optional which)
  "Poll clocked requests for WHICH `clock', deadlines for `woken', all for nil."
  (unless (eq which 'clock) (setq romacs-mcp--deferred-woken nil))
  (dolist (entry romacs-mcp--deferred)
    (pcase-let ((`(,request ,_ ,poll ,_ ,deadline . ,_) entry))
      (when (or (null which) (eq which (if deadline 'woken 'clock)))
        (cond ((memq poll '(:running :again :retired))
               (when (and deadline (eq poll :running)) (setf (nth 2 entry) :again)))
              ((or (plist-get request :cancelled)
                   (not (romacs-mcp--live-p (plist-get request :peer) (plist-get request :generation))))
               (romacs-mcp--retire-deferred entry))
              (t (romacs-mcp--poll-one entry))))))
  (romacs-mcp--schedule-deferred))

(defun romacs-mcp--schedule-deferred ()
  "Sweep retired entries once per pass.  Time only polls without an owner."
  (setq romacs-mcp--deferred (cl-remove :retired romacs-mcp--deferred :key #'caddr))
  (let (clocked deadline)
    (dolist (entry romacs-mcp--deferred)
      (when (functionp (nth 2 entry))
        (if-let* ((at (nth 4 entry))) (setq deadline (min at (or deadline at)))
          (setq clocked t))))
    (if clocked
        (unless romacs-mcp--deferred-timer
          (setq romacs-mcp--deferred-timer (run-at-time 0.05 0.05 #'romacs-mcp--poll-clocked)))
      (when romacs-mcp--deferred-timer
        (cancel-timer romacs-mcp--deferred-timer)
        (setq romacs-mcp--deferred-timer nil)))
    (when romacs-mcp--deferred-alarm (cancel-timer romacs-mcp--deferred-alarm))
    (setq romacs-mcp--deferred-alarm
          (and deadline (run-at-time (max 0 (- deadline (float-time))) nil #'romacs-mcp--poll-woken)))))

(defun romacs-mcp--defer-request (request id poll modern deadline &optional cleanup)
  "Keep REQUEST with ID until POLL yields its MODERN or legacy result.
Use DEADLINE and CLEANUP as in `romacs-mcp-defer'."
  (let* ((peer (plist-get request :peer))
         (entry (list request id poll modern deadline cleanup)))
    (if (and cleanup (or (plist-get request :cancelled)
                         (not (romacs-mcp--live-p peer (plist-get request :generation)))))
        (romacs-mcp--retire-deferred entry)
      (push entry romacs-mcp--deferred)
      (puthash (cons peer id) entry romacs-mcp--deferred-index)
      (when (or deadline (not romacs-mcp--deferred-timer)) (romacs-mcp--schedule-deferred)))))

(provide 'romacs-mcp-peer)
;;; romacs-mcp-peer.el ends here
