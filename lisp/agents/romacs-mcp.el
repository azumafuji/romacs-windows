;;; romacs-mcp.el --- Native owner MCP endpoint  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Explicitly start a dedicated private Unix endpoint, separate from server.el.
;; NDJSON is a custom local transport; the romacs-mcp stdio relay copies bytes.
;; Owner eval is unrestricted, synchronous and never promises rollback or CPU
;; preemption.  Filters frame and enqueue; one guarded timer admits tool calls.

;;; Code:

(require 'cl-lib)
(require 'server)
(require 'romacs-agent-rpc)
(require 'romacs-mcp-peer)
(require 'romacs-mcp-protocol)

(defconst romacs-mcp--frame-limit 131072)
(defconst romacs-mcp--id-limit 1024
  "Maximum bytes of a JSON-encoded request ID.
Replies echo the ID, so bounding it keeps every error reply bounded.")
(defconst romacs-mcp--queue-limit 64)
(defconst romacs-mcp--peer-queue-limit 16)
(defconst romacs-mcp--peer-limit 32
  "Connections at once: clients, and one relay per agent session.")
(defconst romacs-mcp--scan-limit 8)

(defvar romacs-mcp--listener nil)
(defvar romacs-mcp--socket nil)
(defvar romacs-mcp--socket-identity nil)
(defvar romacs-mcp--token nil
  "The line a loopback peer must send first, or nil for a local socket.")
(defvar romacs-mcp--timer nil)

(defvar romacs-mcp-admission-paused nil
  "Non-nil holds every new request in its queue: none starts.  A restart
sets it once nothing is in flight, so none is cut off; clear it with
`romacs-mcp-resume-admission'.")

(defun romacs-mcp-resume-admission ()
  "Let queued requests start again."
  (setq romacs-mcp-admission-paused nil)
  (romacs-mcp--schedule))

(defun romacs-mcp-in-flight-p ()
  "Non-nil while a request is running, queued or awaiting a deferred answer."
  (or romacs-mcp--active romacs-mcp--queue (> (hash-table-count romacs-mcp--deferred-index) 0)))

;;; Admission: a refilling bucket of VM time

(defcustom romacs-mcp-drain-budget 0.002
  "Seconds of tool calls admitted back to back, at most, per drain window.
The drain admits queued requests while it has credit; each one's wall
time is charged against it, and it refills at this much per
`romacs-mcp-drain-window'.  Smaller leaves more of the editor's time to
typing and redisplay while clients call; larger answers them sooner."
  :type 'number :group 'romacs-mcp)

(defcustom romacs-mcp-drain-window 0.010
  "Seconds over which the drain's credit refills by `romacs-mcp-drain-budget'."
  :type 'number :group 'romacs-mcp)

(defcustom romacs-mcp-drain-min-delay 0.001
  "Seconds the drain waits at least before its next pass: never 0, so a
key the user presses meanwhile runs first."
  :type 'number :group 'romacs-mcp)

(defcustom romacs-mcp-drain-max-debt 0.050
  "Seconds of overshoot the drain carries at most as debt.
A call slower than the budget (a long `romacs_eval') leaves its excess
owed, and the drain waits for it to refill before admitting more, but
never longer than this much debt takes to refill."
  :type 'number :group 'romacs-mcp)

(defvar romacs-mcp--credit nil
  "Seconds of admission the drain has left, negative while in debt; nil
for a full bucket.")
(defvar romacs-mcp--refilled nil
  "The `float-time' the drain's credit was last refilled at, or nil.")

(defun romacs-mcp--budget ()
  "The drain's most credit: positive, whatever the option says."
  (max (float romacs-mcp-drain-budget) 1e-6))

(defun romacs-mcp--rate ()
  "Credit the drain refills per second: positive, whatever the options."
  (/ (romacs-mcp--budget) (max (float romacs-mcp-drain-window) 1e-6)))

(defun romacs-mcp--refill (now)
  "Refill the drain's credit for the time since its last refill, to NOW.
A clock gone backwards refills nothing."
  (let ((elapsed (if romacs-mcp--refilled (max 0 (- now romacs-mcp--refilled)) 0)))
    (setq romacs-mcp--refilled now
          romacs-mcp--credit (min (romacs-mcp--budget)
                                  (+ (or romacs-mcp--credit (romacs-mcp--budget))
                                     (* elapsed (romacs-mcp--rate)))))))

(defun romacs-mcp--charge (start end)
  "Charge the admission run from START to END to the drain's credit, its
debt capped.  The credit is refilled to END first: the time the
admission took is spent, not refilled afterwards."
  (romacs-mcp--refill end)
  (setq romacs-mcp--credit (max (- (max romacs-mcp-drain-max-debt 0))
                                (- romacs-mcp--credit (max 0 (- end start))))))

(defun romacs-mcp--delay ()
  "Seconds until the drain has credit again, at least the minimum delay."
  (romacs-mcp--refill (float-time))
  (max romacs-mcp-drain-min-delay 1e-4 (/ (- romacs-mcp--credit) (romacs-mcp--rate))))

(defun romacs-mcp--schedule ()
  "Schedule a drain once it has credit, unless another drain owns admission."
  (when (and romacs-mcp--queue (not romacs-mcp--active) (not romacs-mcp--timer)
             (not romacs-mcp-admission-paused))
    (setq romacs-mcp--timer (run-at-time (romacs-mcp--delay) nil #'romacs-mcp--drain))))

(defun romacs-mcp--drain ()
  "Admit queued requests back to back while the drain has credit, no human
input is pending and admission is not paused; each one's wall time is
charged (`romacs-mcp-drain-budget').  A pass stops after a request that
answers later (deferred or held) or quit.  Retire at most
`romacs-mcp--scan-limit' cancelled or stale queue entries per pass.  This
is cooperative admission, not a handler, serialization or send deadline."
  (setq romacs-mcp--timer nil)
  (unless (or romacs-mcp--active romacs-mcp-admission-paused)
    ;; Guard admission across native input polling too.  The no-timers query
    ;; services native special input, but does not request timer execution.
    (setq romacs-mcp--active (list :admission t))
    (unwind-protect
        (let ((scanned 0) (going t) (generation romacs-mcp--generation))
          (romacs-mcp--refill (float-time))
          ;; An endpoint stopped meanwhile (a new generation) is not this
          ;; pass's: it neither admits more nor charges its fresh bucket.
          (while (and going (eql generation romacs-mcp--generation) romacs-mcp--queue
                      (not romacs-mcp-admission-paused)
                      (> romacs-mcp--credit 0) (not (input-pending-p nil)))
            (let ((start (float-time)))
              (unwind-protect
                  (progn
                    (cl-incf scanned (romacs-mcp--retire (- romacs-mcp--scan-limit scanned)))
                    (setq going (and romacs-mcp--queue (< scanned romacs-mcp--scan-limit)
                                     (romacs-mcp--run (romacs-mcp--unqueue (pop romacs-mcp--queue))))))
                (when (eql generation romacs-mcp--generation)
                  (romacs-mcp--charge start (float-time)))
                (setq romacs-mcp--active (list :admission t))))))
      (setq romacs-mcp--active nil)
      (romacs-mcp--schedule))))

(defun romacs-mcp--retire (limit)
  "Retire the cancelled or stale requests heading the queue, at most
LIMIT of them; return how many."
  (let ((retired 0))
    (while (and romacs-mcp--queue (< retired limit)
                (let ((request (car romacs-mcp--queue)))
                  (or (plist-get request :cancelled)
                      (not (romacs-mcp--live-p (plist-get request :peer)
                                               (plist-get request :generation))))))
      (romacs-mcp--unqueue (pop romacs-mcp--queue))
      (cl-incf retired))
    retired))

(defun romacs-mcp--run (request)
  "Run REQUEST, the active one, and answer it unless it answers later.
Return non-nil when it was answered now, not deferred, held or quit."
  (let* ((peer (plist-get request :peer))
         (message (plist-get request :message))
         (id (and message (gethash "id" message :notification)))
         (response nil) (deferred nil))
    (setq romacs-mcp--active request)
    (condition-case failure
        (if (plist-get request :error)
            (signal 'romacs-mcp-protocol-error (plist-get request :error))
          (let ((result (romacs-mcp--dispatch peer message)))
            (setq deferred (eq (car-safe result) 'romacs-mcp--deferred))
            (if deferred
                (romacs-mcp--defer-request request id (nth 1 result) (nth 3 result)
                                          (nth 2 result) (nth 4 result))
              (setq response (romacs-agent-rpc-result id result)))))
      (romacs-mcp-protocol-error
       (setq response
             (romacs-mcp--object
              "jsonrpc" "2.0" "id" (if (eq id :notification) :null (or id :null))
              "error" (romacs-mcp--object "code" (nth 1 failure) "message" (nth 2 failure))))
       (when (nth 3 failure) (puthash "data" (nth 3 failure) (gethash "error" response))))
      ((error quit)
       (romacs-mcp--quitted failure)
       (setq response (romacs-mcp--object
                       "jsonrpc" "2.0" "id" (or id :null) "error"
                       (romacs-mcp--object "code" -32603 "message" "Internal error")))))
    (unless (or deferred (eq id :notification) (plist-get request :held))
      (romacs-mcp--send request response))
    (not (or deferred (plist-get request :quit) (plist-get request :held)))))

;;; Incoming requests

(defun romacs-mcp--enqueue (peer message &optional failure)
  "Enqueue validated MESSAGE or framing FAILURE for PEER with bounded quotas."
  (if (or (>= (length romacs-mcp--queue) romacs-mcp--queue-limit)
          (>= (cl-count peer romacs-mcp--queue :key (lambda (r) (plist-get r :peer)))
              romacs-mcp--peer-queue-limit))
      (romacs-mcp--close peer)
    (let ((request (list :peer peer :generation romacs-mcp--generation
                         :message message :error failure :cancelled nil :held nil :quit nil
                         :arrived (float-time))))
      (setq romacs-mcp--queue (nconc romacs-mcp--queue (list request)))
      (when-let* (((hash-table-p message)) (id (gethash "id" message nil)))
        (puthash (cons peer id) request romacs-mcp--queued)))
    (romacs-mcp--schedule)))

(defun romacs-mcp--cancel (peer id)
  "Mark queued, active or deferred requests matching PEER and ID abandoned."
  (dolist (request (append (list romacs-mcp--active) romacs-mcp--queue
                           (mapcar #'car romacs-mcp--deferred) romacs-mcp--subscriptions))
    (when (and request (eq peer (plist-get request :peer))
               (hash-table-p (plist-get request :message))
               (equal id (gethash "id" (plist-get request :message) :absent)))
      (setf (plist-get request :cancelled) t)))
  (when-let* ((entry (gethash (cons peer id) romacs-mcp--deferred-index)))
    (romacs-mcp--retire-deferred entry t)))

(defun romacs-mcp--withdraw (peer id target)
  "Answer PEER's request ID: withdraw its queued request TARGET if it has
not started, and say whether it was.  A deferred TARGET (started, its
answer awaited) is retired too: the relay answered for it, so its poll
must not act as if its answer were delivered."
  (let ((request (gethash (cons peer target) romacs-mcp--queued)))
    (if request
        (progn (setf (plist-get request :cancelled) t)
               (romacs-mcp--unqueue request))
      (when-let* ((entry (gethash (cons peer target) romacs-mcp--deferred-index)))
        (setf (plist-get (car entry) :cancelled) t)
        ;; The clock sweeps a burst of withdrawals together.  Unindex and clean up now.
        (romacs-mcp--retire-deferred entry (or (nth 4 entry) (not romacs-mcp--deferred-timer))))
      ;; A subscription it gave up on: the client listens anew.  The held
      ;; subscriptions alone: a scan of the queue per withdrawal is quadratic.
      (dolist (listen romacs-mcp--subscriptions)
        (when (and (eq peer (plist-get listen :peer))
                   (equal target (gethash "id" (plist-get listen :message) :absent)))
          (setf (plist-get listen :cancelled) t))))
    (romacs-mcp--send (list :peer peer :generation romacs-mcp--generation :cancelled nil)
                      (romacs-mcp--object "jsonrpc" "2.0" "id" id
                                          "result" (romacs-mcp--object "cancelled" (if request t :false))))))

(defun romacs-mcp--frame (peer line)
  "Validate LINE from PEER, then enqueue or mark cancellation without eval."
  (condition-case nil
      (let* ((decoded (decode-coding-string line 'utf-8))
             (_valid-utf8
              (unless (equal line (encode-coding-string decoded 'utf-8))
                (error "Invalid UTF-8")))
             (message (json-parse-string decoded :object-type 'hash-table :array-type 'array
                                        :null-object :null :false-object :false))
             (id (and (hash-table-p message) (gethash "id" message :absent)))
             (method (and (hash-table-p message) (gethash "method" message)))
             (params (and (hash-table-p message) (gethash "params" message (romacs-mcp--object)))))
        (cond
         ((not (and (hash-table-p message) (equal (gethash "jsonrpc" message) "2.0")
                    (stringp method) (hash-table-p params)
                    (or (eq id :absent) (stringp id) (integerp id))))
          (romacs-mcp--enqueue peer nil '(-32600 "Invalid request")))
         ((and (not (eq id :absent))
               (> (string-bytes (json-serialize id)) romacs-mcp--id-limit))
          ;; Over-long IDs are not echoed: reply once with a null ID.
          (romacs-mcp--enqueue peer nil '(-32600 "Request ID is too long")))
         ((and (eq id :absent) (equal method "notifications/cancelled"))
          (romacs-mcp--cancel peer (gethash "requestId" params :absent)))
         ;; A relay withdrawing a call it waited on too long, answered here,
         ;; not queued: whether it was still queued (and now never runs).
         ((and (not (eq id :absent)) (equal method "romacs/cancel"))
          (romacs-mcp--withdraw peer id (gethash "id" params :absent)))
         ((and (eq id :absent) (not (equal method "notifications/initialized")))
          nil)
         ((and (not (eq id :absent)) (string-prefix-p "notifications/" method))
          (romacs-mcp--enqueue peer message '(-32600 "Notification must not have an ID")))
         ((and (not (eq id :absent))
               (cl-some (lambda (r)
                          (and r (eq peer (plist-get r :peer))
                               (hash-table-p (plist-get r :message))
                               (equal id (gethash "id" (plist-get r :message) :absent))))
                        (cons romacs-mcp--active romacs-mcp--queue)))
          (romacs-mcp--close peer))
         (t (romacs-mcp--enqueue peer message))))
    (error (romacs-mcp--enqueue peer nil '(-32700 "Parse error")))))

(defun romacs-mcp--filter (peer frames)
  "Handle FRAMES, the lines PEER sent, framed as they were read
\(`romacs-mcp--accept'); never invoke a tool in this callback.  A loopback
peer's first line is its token, not a frame.  A line over the frame
limit, or more than `romacs-mcp--peer-queue-limit' of them in one read,
closes PEER, the first ones handled."
  (when (romacs-mcp--live-p peer (process-get peer 'generation))
    (cond
     ((and (process-get peer 'token) (not (equal (car frames) (process-get peer 'token))))
      (romacs-mcp--close peer))
     ((memq 'over frames) (romacs-mcp--close peer))
     (t
      (when (process-get peer 'token)
        (process-put peer 'token nil)
        (setq frames (cdr frames)))
      (let ((handled 0))
        (while (and frames (process-live-p peer) (< handled romacs-mcp--peer-queue-limit))
          (romacs-mcp--frame peer (pop frames))
          (setq handled (1+ handled)))
        (when (and frames (process-live-p peer)) (romacs-mcp--close peer)))))))

;;; Listeners

(defun romacs-mcp-own-peer (peer)
  "Vouch for PEER: a layer's own connection (an agent session's relay),
bounded by what owns it, it leaves the anonymous peers' quota."
  (process-put peer 'romacs-mcp-owned t))

(defun romacs-mcp--accept (listener peer _message)
  "Admit PEER from LISTENER, subject to the finite connection quota: of
the peers no layer vouches for (`romacs-mcp-own-peer'), as many sessions'
relays as run never crowd out one."
  (if (or (not (eq listener romacs-mcp--listener))
          (>= (cl-count-if-not (lambda (p) (process-get p 'romacs-mcp-owned)) romacs-mcp--peers)
              romacs-mcp--peer-limit))
      (romacs-mcp--close peer)
    (push peer romacs-mcp--peers)
    (process-put peer 'generation romacs-mcp--generation)
    (process-put peer 'token romacs-mcp--token)
    (set-process-query-on-exit-flag peer nil)
    (set-process-coding-system peer 'no-conversion 'no-conversion)
    (set-process-framing peer 'lines romacs-mcp--frame-limit)
    (set-process-filter peer #'romacs-mcp--filter)
    (set-process-sentinel peer #'romacs-mcp--sentinel)))

(defun romacs-mcp-write-private (file insert)
  "Write FILE, readable only by the user, atomically: what INSERT, called
in an empty buffer, puts there, through a temporary file of this write's
own beside FILE, so two processes writing FILE at once never take each
other's.  An error leaves FILE as it was, and no temporary behind."
  (let ((temporary (make-temp-file (concat file ".") nil ".tmp")))
    (condition-case err
        (progn
          (with-temp-file temporary (funcall insert))
          (set-file-modes temporary #o600)
          (rename-file temporary file t))
      (error (ignore-errors (delete-file temporary)) (signal (car err) (cdr err))))))

(defun romacs-mcp--socket-id (socket)
  "Return the filesystem identity of SOCKET, excluding mutable timestamps."
  (when-let* ((attributes (file-attributes socket 'integer)))
    (list (file-attribute-inode-number attributes)
          (file-attribute-device-number attributes))))

(defun romacs-mcp--node-snapshot (attributes)
  "Return the node identity and status-change time in ATTRIBUTES.
Unlike `romacs-mcp--socket-id', this also distinguishes a new node that
reuses a deleted node's inode number."
  (and attributes
       (list (file-attribute-inode-number attributes)
             (file-attribute-device-number attributes)
             (file-attribute-status-change-time attributes))))

(defun romacs-mcp--owned-socket-snapshot (socket)
  "Return a snapshot of SOCKET if it is a socket the editor's owner owns.
Type, owner and identity come from one `file-attributes' call, which
does not follow symlinks, so they all describe the same node."
  (let ((attributes (file-attributes socket 'integer)))
    (and attributes
         (eq ?s (aref (file-attribute-modes attributes) 0))
         (equal (file-attribute-user-id attributes)
                (if (fboundp 'romacs-user-id) (romacs-user-id) (user-uid)))
         (romacs-mcp--node-snapshot attributes))))

(defun romacs-mcp--stale-socket-id (socket)
  "Return a snapshot of SOCKET if it is an owned socket with no listener.
A symlink or any other node is never stale.  Like GNU `server-running-p',
probe by connecting, but stricter: only a refused connection means the
listener is gone; any other failure (such as permission denied on a live
socket) leaves the node alone.  The node snapshot is taken before the
probe, so the caller can check that the node it deletes is the one probed."
  (let ((identity (romacs-mcp--owned-socket-snapshot socket)))
    (and identity
         (condition-case err
             (progn
               (delete-process
                (make-network-process :name "romacs-mcp-probe" :family 'local
                                      :service socket :noquery t))
               nil)
           (file-error
            ;; ERR is (file-error CONTEXT REASON . CONTACT); the contact
            ;; names the socket, so read only the reason.  A localized
            ;; reason fails closed.
            (let ((reason (nth 2 err)))
              (and (eq (car err) 'file-error)
                   (stringp reason)
                   (string-match-p "refused" reason)
                   identity)))))))

(defun romacs-mcp--prepare-socket (socket occupied changed)
  "Prepare SOCKET for a listener, removing only a stale socket we own.
Report OCCUPIED for an existing node or CHANGED if it moved during probing."
  (server-ensure-safe-dir (file-name-directory socket))
  (when (or (file-exists-p socket) (file-symlink-p socket))
    (let ((stale (romacs-mcp--stale-socket-id socket)))
      (unless stale
        (user-error "%s" occupied))
      ;; Another editor may have replaced the stale node with its own live
      ;; socket while this one probed; never delete a node other than the
      ;; one probed.  A replacement between this check and the deletion
      ;; is not excluded: no system call unlinks only a given node.
      (unless (equal stale (romacs-mcp--owned-socket-snapshot socket))
        (user-error "%s" changed))
      (let (delete-by-moving-to-trash)
        (delete-file socket)))))

(defun romacs-mcp--inspect-start (socket)
  "Serve inspect requests beside SOCKET, off the evaluator's thread.
This endpoint is what answers while the evaluator is too busy for MCP
\(`romacs-mcp --inspect'); failing to start it costs nothing else."
  (when (fboundp 'romacs--inspect-listen)
    (condition-case failure
        (romacs--inspect-listen
         (file-name-directory socket)
         (expand-file-name "romacs/debug" (or (getenv "XDG_STATE_HOME") "~/.local/state")))
      (error (message "Inspect endpoint not started: %s" (error-message-string failure))))))

;;;###autoload
(defun romacs-mcp-start (socket)
  "Start an owner-controlled MCP listener at explicit absolute SOCKET.
Require a private owner directory and do not change GNU server parsing.
Refuse any existing node except an owned socket that no listener accepts on,
which a dead editor left behind; like GNU `server-start', delete that one.
Loading the library alone never starts a listener."
  (interactive "FPrivate MCP socket: ")
  (unless (and (stringp socket) (file-name-absolute-p socket)
               (not (file-remote-p socket)))
    (user-error "MCP requires an absolute local socket"))
  (when romacs-mcp--listener (user-error "MCP is already started"))
  (romacs-mcp--prepare-socket socket "MCP socket already exists" "MCP socket changed while starting")
  (cl-incf romacs-mcp--generation)
  (let ((listener (make-network-process
                   :name "romacs-mcp" :family 'local :service socket
                   :server t :noquery t :coding 'no-conversion
                   ;; Like GNU `server-start': a listener with a filter
                   ;; gives accepted connections, which inherit it, no buffer.
                   :filter #'romacs-mcp--filter :sentinel #'romacs-mcp--sentinel
                   :log #'romacs-mcp--accept)))
    (setq romacs-mcp--listener listener romacs-mcp--socket socket
          romacs-mcp--socket-identity (romacs-mcp--socket-id socket))
    (add-hook 'kill-emacs-hook #'romacs-mcp-stop)
    (romacs-mcp--inspect-start socket)
    (romacs-mcp-identity)))

(defun romacs-mcp-start-loopback (token file)
  "Start the endpoint on a loopback TCP port, for hosts without local sockets.
Write the port to FILE, in a private owner directory.  A peer's first
line must be TOKEN, a secret the caller shares with its clients through
that directory; a peer sending anything else is closed.  Frames follow as
on the local socket."
  (unless (and (stringp file) (file-name-absolute-p file) (not (file-remote-p file)))
    (user-error "MCP requires an absolute local port file"))
  (unless (and (stringp token) (>= (length token) 32) (not (string-search "\n" token))
               (<= (string-bytes token) romacs-mcp--frame-limit))
    (user-error "MCP loopback token must be one line of at least 32 characters, at most a frame"))
  (when romacs-mcp--listener (user-error "MCP is already started"))
  (server-ensure-safe-dir (file-name-directory file))
  (cl-incf romacs-mcp--generation)
  (let ((listener (make-network-process
                   :name "romacs-mcp" :family 'ipv4 :host "127.0.0.1" :service 0
                   :server t :noquery t :coding 'no-conversion
                   :filter #'romacs-mcp--filter :sentinel #'romacs-mcp--sentinel
                   :log #'romacs-mcp--accept)))
    (setq romacs-mcp--listener listener romacs-mcp--token token)
    (romacs-mcp-write-private file (lambda () (insert (format "%d\n" (process-contact listener :service)))))
    (add-hook 'kill-emacs-hook #'romacs-mcp-stop)
    (romacs-mcp-identity)))

;;;###autoload
(defun romacs-mcp-stop ()
  "Retire admission and close only this endpoint's connections and socket.
Keep boot identity and companion receipts until the editor process exits."
  (interactive)
  (cl-incf romacs-mcp--generation)
  (when romacs-mcp--timer (cancel-timer romacs-mcp--timer))
  (when romacs-mcp--deferred-timer (cancel-timer romacs-mcp--deferred-timer))
  (when romacs-mcp--deferred-alarm (cancel-timer romacs-mcp--deferred-alarm))
  (let ((entries romacs-mcp--deferred))
    (setq romacs-mcp--timer nil romacs-mcp--queue nil romacs-mcp--credit nil romacs-mcp--refilled nil
          romacs-mcp--deferred nil romacs-mcp--deferred-timer nil romacs-mcp--deferred-alarm nil)
    (clrhash romacs-mcp--deferred-index)
    (mapc #'romacs-mcp--retire-deferred entries))
  (clrhash romacs-mcp--queued)
  (mapc #'romacs-mcp--close (copy-sequence romacs-mcp--peers))
  (when (process-live-p romacs-mcp--listener) (delete-process romacs-mcp--listener))
  (when (fboundp 'romacs--inspect-stop) (romacs--inspect-stop))
  (when (and romacs-mcp--socket
             (equal (romacs-mcp--socket-id romacs-mcp--socket) romacs-mcp--socket-identity)
             (file-exists-p romacs-mcp--socket))
    (delete-file romacs-mcp--socket))
  (setq romacs-mcp--listener nil romacs-mcp--socket nil romacs-mcp--socket-identity nil
        romacs-mcp--token nil)
  (remove-hook 'kill-emacs-hook #'romacs-mcp-stop))

;;; Built-in tools

(defun romacs-mcp--eval (arguments)
  "Evaluate all Lisp forms in ARGUMENTS after the instance fence.
Return a bounded printed value; effects are not rolled back on failure."
  (romacs-mcp-check-instance arguments)
  (romacs-mcp-eval-string (gethash "code" arguments)))

(defun romacs-mcp-eval-string (code)
  "Evaluate every form in the string CODE and return the last value printed.
The printed value is bounded; effects are not rolled back on failure."
  (let* ((wrapped (concat "(progn\n" code "\n)"))
         (parsed (read-from-string wrapped))
         (form (car parsed))
         (_complete
          (unless (= (cdr parsed) (length wrapped))
            (error "Malformed Lisp input; trailing forms outside wrapper")))
         (value (eval form t))
         (print-length 64) (print-level 16) (print-circle t)
         (print-escape-newlines t))
    (let ((text (prin1-to-string value)))
      (if (> (string-bytes text) 65536)
          (error "Eval result exceeds output limit; effects may have occurred")
        text))))

(romacs-mcp-register-tool
 "romacs_identity" "Read the stable editor incarnation before fenced calls."
 (romacs-mcp--schema nil nil) (lambda (_) (romacs-mcp-identity))
 (romacs-mcp--object "readOnlyHint" t))
(romacs-mcp-register-tool
 "romacs_help" "Every tool, by group, with one line each."
 (romacs-mcp--schema nil nil) #'romacs-mcp--help
 (romacs-mcp--object "readOnlyHint" t))
;; The editor's own, until a layer registers a richer one (romacs-agent-tools's,
;; with a budget): loading this file again keeps that one.
(unless (assoc "romacs_eval" romacs-mcp-tools)
  (romacs-mcp-register-tool
   "romacs_eval" "Evaluate unrestricted owner Lisp. No rollback or CPU preemption."
   (romacs-mcp--schema '(("instance" . "string") ("code" . "string")) '("code"))
   #'romacs-mcp--eval))

(provide 'romacs-mcp)
;;; romacs-mcp.el ends here
