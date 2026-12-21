;;; romacs-service-tests.el --- ERT tests for romacs-service  -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Unit tests for the pure `romacs-service-core' state machine and protocol
;; helpers, plus real AF_UNIX socket integration tests for `romacs-service'
;; and `romacs-services-ui'.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'romacs-service-core)
(require 'romacs-service)
(require 'romacs-service-keeper)
(require 'romacs-services-ui)

;;; Pure core tests

(ert-deftest romacs-service-core-socket-discovery ()
  "Socket path resolution obeys user option > env > default private dir."
  (let ((spec (romacs-service-core-make-spec 'jabber '(:socket-env "ROMACS_JABBER_SOCKET"))))
    (should (equal (romacs-service-core-socket-dir "/run/user/1000" 1000)
                   (expand-file-name "/run/user/1000/romacs/services")))
    (should (equal (romacs-service-core-socket-dir "" 1000)
                   (expand-file-name "/tmp/romacs-1000/services")))
    (should (equal (romacs-service-core-private-ancestors "" 1000)
                   (list (expand-file-name "/tmp/romacs-1000")
                         (expand-file-name "/tmp/romacs-1000/services"))))
    (should (equal (romacs-service-core-socket-path spec "/run/user/1000" 1000 nil nil)
                   (expand-file-name "/run/user/1000/romacs/services/jabber.sock")))
    (should (equal (romacs-service-core-socket-path spec "/run/user/1000" 1000 nil "/tmp/env.sock")
                   (expand-file-name "/tmp/env.sock")))
    (should (equal (romacs-service-core-socket-path spec "/run/user/1000" 1000 "/tmp/opt.sock" "/tmp/env.sock")
                   (expand-file-name "/tmp/opt.sock")))))

(ert-deftest romacs-service-core-program-candidates-order ()
  "Program candidates follow option > PATH > XDG data dirs with deduplication."
  (let* ((spec (romacs-service-core-make-spec 'jabber '(:program "romacs-jabber-server")))
         (got (romacs-service-core-program-candidates
               spec "/opt/custom/jabber" "/usr/bin/romacs-jabber-server"
               '("/home/u/.local/share" "/usr/share"))))
    (should (equal got (list (expand-file-name "/opt/custom/jabber")
                             "/usr/bin/romacs-jabber-server"
                             (expand-file-name "/home/u/.local/share/romacs/services/romacs-jabber-server")
                             (expand-file-name "/usr/share/romacs/services/romacs-jabber-server"))))))

(ert-deftest romacs-service-core-wire-encode-parse-and-classify ()
  "Wire encoding enforces limits; classification rejects malformed replies."
  (let ((req (romacs-service-core-encode-request 7 "ping" (romacs-service-core-object "x" 1) 1024)))
    (should (eq (car req) 'ok))
    (should (string-suffix-p "\n" (cdr req)))
    (let ((parsed (romacs-service-core-parse-line (string-trim-right (cdr req)))))
      (should (hash-table-p parsed))
      (should (equal (gethash "method" parsed) "ping"))
      (should (eql (gethash "id" parsed) 7))))
  ;; Oversize outbound message fails cleanly without raising.
  (let ((big (romacs-service-core-encode-notification
              "big" (romacs-service-core-object "s" (make-string 200 ?a)) 64)))
    (should (eq (car big) 'error)))
  ;; Classification of boolean/string hello, valid reply, error reply, and event.
  (should (eq (car (romacs-service-core-classify
                    (romacs-service-core-object "hello" t "protocol" 1)))
              'hello))
  (should (eq (car (romacs-service-core-classify
                    (romacs-service-core-object "hello" "romacs-jabber" "version" '(1 0))))
              'hello))
  (should (equal (romacs-service-core-classify
                  (romacs-service-core-object "jsonrpc" "2.0" "id" 3 "result" "ok"))
                 '(reply 3 t "ok")))
  (let ((err-obj (romacs-service-core-object "code" -1 "message" "boom")))
    (should (equal (romacs-service-core-classify
                    (romacs-service-core-object "jsonrpc" "2.0" "id" 4 "error" err-obj))
                   (list 'reply 4 nil err-obj))))
  ;; Malformed envelopes with `id' must NOT classify as `reply'.
  (should (eq (car (romacs-service-core-classify
                    (romacs-service-core-object "jsonrpc" "2.0" "id" 5)))
              'unknown))
  (should (eq (car (romacs-service-core-classify
                    (romacs-service-core-object "id" 5 "result" "missing-version")))
              'unknown))
  (should (eq (car (romacs-service-core-classify
                    (romacs-service-core-object "jsonrpc" "2.0" "id" 5 "result" "a"
                                                "error" (romacs-service-core-object "code" -1))))
              'unknown))
  (should (eq (car (romacs-service-core-classify
                    (romacs-service-core-object "jsonrpc" "2.0" "id" 5 "result" "a" "error" :null)))
              'unknown))
  (should (eq (car (romacs-service-core-classify
                    (romacs-service-core-object "jsonrpc" "2.0" "id" 5 "error" :null)))
              'unknown))
  (let ((params (romacs-service-core-object "room" "a")))
    (should (equal (romacs-service-core-classify
                    (romacs-service-core-object "jsonrpc" "2.0" "method" "msg.new" "params" params))
                   (list 'event "msg.new" params)))))

(ert-deftest romacs-service-core-hello-negotiation ()
  "Hello validation supports Jabber greeting, ranges, and rejects invalid max_line."
  ;; Exact shape emitted by RomacsJabber.Protocol.encode_hello/2.
  (let* ((jabber-line "{\"hello\":\"romacs-jabber\",\"version\":[1,0],\"capabilities\":[\"accounts.configure\",\"muc.join\"],\"max_line\":1048576,\"db\":\"/tmp/j.db\",\"epoch\":\"ep-j\"}")
         (msg (romacs-service-core-parse-line jabber-line))
         (classified (romacs-service-core-classify msg))
         (res (romacs-service-core-validate-hello (cdr classified) 1 1)))
    (should (eq (car classified) 'hello))
    (should (eq (car res) 'ok))
    (should (eql (plist-get (cdr res) :protocol) 1))
    (should (equal (plist-get (cdr res) :protocol-name) "romacs-jabber"))
    (should (equal (plist-get (cdr res) :version) "1.0"))
    (should (equal (plist-get (cdr res) :epoch) "ep-j"))
    (should (eql (plist-get (cdr res) :max-line) 1048576)))
  ;; Protocol range form.
  (let* ((h2 (romacs-service-core-object "method" "hello"
                                         "params" (romacs-service-core-object
                                                   "protocol_min" 1 "protocol_max" 3 "epoch" "e2")))
         (res2 (romacs-service-core-validate-hello h2 1 2)))
    (should (eq (car res2) 'ok))
    (should (eql (plist-get (cdr res2) :protocol) 2)))
  ;; Protocol mismatch and invalid max_line are rejected.
  (should (eq (car (romacs-service-core-validate-hello
                    (romacs-service-core-object "hello" t "protocol" 5) 1 2))
              'error))
  (should (eq (car (romacs-service-core-validate-hello
                    (romacs-service-core-object "hello" "romacs-jabber" "version" '(1 0) "max_line" 0) 1 1))
              'error))
  (should (eq (car (romacs-service-core-validate-hello
                    (romacs-service-core-object "hello" "romacs-jabber" "version" '(1 0) "max_line" "big") 1 1))
              'error)))

(ert-deftest romacs-service-core-backoff-and-missing-message ()
  "Backoff grows exponentially up to max; missing message names hint and socket."
  (should (= (romacs-service-core-backoff 0 0.5 10.0) 0.5))
  (should (= (romacs-service-core-backoff 1 0.5 10.0) 1.0))
  (should (= (romacs-service-core-backoff 4 0.5 10.0) 8.0))
  (should (= (romacs-service-core-backoff 10 0.5 10.0) 10.0))
  (let* ((spec (romacs-service-core-make-spec
                'jabber '(:program "romacs-jabber" :install-hint "Run mix release")))
         (msg (romacs-service-core-missing-message spec "/tmp/jabber.sock")))
    (should (string-match-p "jabber" msg))
    (should (string-match-p "/tmp/jabber.sock" msg))
    (should (string-match-p "Run mix release" msg))))

(ert-deftest romacs-service-core-state-machine-transitions ()
  "Pure transitions order pre-effects, notify-state, then post callbacks."
  (let* ((spec (romacs-service-core-make-spec
                'demo (list :on-hello (lambda (_s _h _d) nil) :reconnect t :backoff-min 1.0 :backoff-max 8.0)))
         (s0 (romacs-service-state-make))
         (r1 (romacs-service-core-transition s0 '(connect . "/tmp/a.sock") spec 10.0))
         (r2 (romacs-service-core-transition (car r1) '(connected) spec 10.1))
         (r3 (romacs-service-core-transition
              (car r2) (cons 'hello (list :protocol 1 :version "1.0" :epoch "e1"
                                          :capabilities '("a") :hello (romacs-service-core-object)))
              spec 10.2))
         (r4 (romacs-service-core-transition (car r3) '(configured) spec 10.3))
         (r5 (romacs-service-core-transition (car r4) '(disconnect . "eof") spec 11.0))
         (r6 (romacs-service-core-transition (car r5) '(close) spec 12.0)))
    (should (eq (romacs-service-state-phase (car r1)) 'connecting))
    (should (eq (romacs-service-state-phase (car r2)) 'handshaking))
    (should (member '(start-handshake-timer) (cdr r2)))
    (should (eq (romacs-service-state-phase (car r3)) 'configuring))
    ;; notify-state must precede run-on-hello so synchronous done publishes in order.
    (should (< (cl-position '(notify-state handshaking configuring) (cdr r3) :test #'equal)
               (cl-position-if (lambda (e) (eq (car e) 'run-on-hello)) (cdr r3))))
    (should (eq (romacs-service-state-phase (car r4)) 'ready))
    (should (member '(flush-queue) (cdr r4)))
    (should (eq (romacs-service-state-phase (car r5)) 'reconnecting))
    (should (eql (romacs-service-state-attempt (car r5)) 1))
    (should (member '(close-socket) (cdr r5)))
    (should (member '(schedule-reconnect 1.0) (cdr r5)))
    (should (eq (romacs-service-state-phase (car r6)) 'stopped))
    (should (member '(fail-all closed "Service closed") (cdr r6)))))

;;; Real AF_UNIX socket integration helpers

(defun romacs-service-test--wait (pred &optional timeout)
  "Pump process I/O and timers until PRED returns non-nil or TIMEOUT elapses."
  (let ((deadline (+ (float-time) (or timeout 3.0))))
    (while (and (not (funcall pred)) (< (float-time) deadline))
      (accept-process-output nil 0.02))
    (funcall pred)))

(defun romacs-service-test--make-temp-socket ()
  "Create a unique temporary directory and return `(DIR . SOCKET-PATH)'."
  (let* ((dir (make-temp-file "romacs-svc-test-" t))
         (sock (expand-file-name "svc.sock" dir)))
    (cons dir sock)))

(defun romacs-service-test--start-server (sock epoch on-request &optional on-accept hello-line)
  "Start an in-process AF_UNIX JSON-RPC test server at SOCK with EPOCH.
When HELLO-LINE is `:none', sends no greeting on accept."
  (make-network-process
   :name (format "romacs-svc-test-server-%s" epoch)
   :server t
   :family 'local
   :service sock
   :coding 'binary
   :noquery t
   :log (lambda (_server client _msg)
          (set-process-framing client 'lines (* 1024 1024))
          (unless (eq hello-line :none)
            (process-send-string
             client
             (or hello-line
                 (concat (json-serialize
                          (romacs-service-object "hello" "romacs-jabber" "version" [1 0]
                                                 "epoch" epoch "max_line" 1048576
                                                 "capabilities" ["echo"]))
                         "\n"))))
          (when on-accept (funcall on-accept client)))
   :filter (lambda (client frames)
             (dolist (line frames)
               (when-let* ((msg (romacs-service-core-parse-line line)))
                 (funcall on-request client msg))))))

;;; Real AF_UNIX integration tests

(ert-deftest romacs-service-af-unix-jabber-greeting-gate-rpc-and-events ()
  "Real Jabber greeting reaches ready; queued RPC waits for `:on-hello' gate."
  (let* ((tmp (romacs-service-test--make-temp-socket))
         (dir (car tmp))
         (sock (cdr tmp))
         (order nil)
         (echo-result nil)
         (err-result nil)
         (events nil)
         (server-client nil)
         (server nil))
    (unwind-protect
        (progn
          (setq server
                (romacs-service-test--start-server
                 sock "ep-1"
                 (lambda (client msg)
                   (let ((id (gethash "id" msg))
                         (method (gethash "method" msg)))
                     (push method order)
                     (cond
                      ((equal method "configure")
                       (process-send-string
                        client
                        (concat (json-serialize (romacs-service-object "jsonrpc" "2.0" "id" id "result" t)) "\n")))
                      ((equal method "echo")
                       (process-send-string
                        client
                        (concat (json-serialize (romacs-service-object "jsonrpc" "2.0" "id" id
                                                                       "result" (gethash "params" msg)))
                                "\n")))
                      ((equal method "fail")
                       (process-send-string
                        client
                        (concat (json-serialize
                                 (romacs-service-object
                                  "jsonrpc" "2.0" "id" id
                                  "error" (romacs-service-object "code" -32000 "message" "denied")))
                                "\n"))))))
                 (lambda (c) (setq server-client c))))
          (romacs-service-register
           'test-gated
           :socket-option (lambda () sock)
           :supervise 'external
           :reconnect nil
           :on-hello (lambda (svc _hello done)
                       (romacs-service-handshake-request
                        svc "configure" (romacs-service-object "init" t)
                        (lambda (_res) (funcall done t))
                        (lambda (e) (funcall done nil (format "%S" e)))))
           :on-event (lambda (_svc method params)
                       (push (cons method (gethash "n" params)) events)))
          (romacs-service-request
           'test-gated "echo" (romacs-service-object "v" 42)
           (lambda (res) (setq echo-result (gethash "v" res))))
          (should (romacs-service-test--wait (lambda () (eql echo-result 42))))
          (should (equal (nreverse order) '("configure" "echo")))
          (should (romacs-service-connected-p 'test-gated))
          (should (equal (romacs-service-epoch 'test-gated) "ep-1"))
          (should (equal (plist-get (romacs-service-status 'test-gated) :protocol-name) "romacs-jabber"))
          (should (equal (romacs-service-capabilities 'test-gated) '("echo")))
          (romacs-service-request
           'test-gated "fail" nil #'ignore
           (lambda (e) (setq err-result (gethash "message" e))))
          (should (romacs-service-test--wait (lambda () (equal err-result "denied"))))
          (process-send-string
           server-client
           (concat (json-serialize (romacs-service-object "jsonrpc" "2.0" "method" "tick"
                                                          "params" (romacs-service-object "n" 9)))
                   "\n"))
          (should (romacs-service-test--wait (lambda () (equal events '(("tick" . 9)))))))
      (ignore-errors (romacs-service-unregister 'test-gated))
      (when (and server-client (process-live-p server-client)) (delete-process server-client))
      (when (and server (process-live-p server)) (delete-process server))
      (ignore-errors (delete-directory dir t)))))

(ert-deftest romacs-service-af-unix-sync-gate-ordering-and-unregister-reentrancy ()
  "Sync `:on-hello' publishes `configuring' before `ready'; unregister keeps replacement."
  (let* ((tmp (romacs-service-test--make-temp-socket))
         (dir (car tmp))
         (sock (cdr tmp))
         (phases nil)
         (server nil)
         (server-client nil)
         (replacement nil))
    (unwind-protect
        (progn
          (setq server
                (romacs-service-test--start-server
                 sock "ep-sync" (lambda (_c _m) nil)
                 (lambda (c) (setq server-client c))))
          (romacs-service-register
           'test-reent
           :socket-option (lambda () sock)
           :reconnect nil
           :on-state (lambda (_s _old new) (push new phases))
           :on-hello (lambda (_svc _hello done) (funcall done t)))
          (romacs-service-connect 'test-reent)
          (should (romacs-service-test--wait (lambda () (romacs-service-connected-p 'test-reent))))
          (let ((seq (nreverse phases)))
            (should (< (cl-position 'configuring seq) (cl-position 'ready seq))))
          ;; Pending callback re-registers same name during unregister; replacement survives.
          (romacs-service-request
           'test-reent "hang" nil #'ignore
           (lambda (_err)
             (setq replacement (romacs-service-register 'test-reent :description "Replacement"))))
          (romacs-service-unregister 'test-reent)
          (should (eq (romacs-service-get 'test-reent) replacement)))
      (ignore-errors (romacs-service-unregister 'test-reent))
      (when (and server-client (process-live-p server-client)) (delete-process server-client))
      (when (and server (process-live-p server)) (delete-process server))
      (ignore-errors (delete-directory dir t)))))

(ert-deftest romacs-service-af-unix-deadlines-signalling-gate-and-queue-bound ()
  "Silent peer hits handshake deadline; signalling gate fails; queue bounds and expires."
  (let* ((tmp (romacs-service-test--make-temp-socket))
         (dir (car tmp))
         (sock (cdr tmp))
         (server nil)
         (client1 nil)
         (q-err nil)
         (overflow-err nil))
    (unwind-protect
        (progn
          ;; 1. Silent server never sends hello: handshake timer fires and queued call expires.
          (setq server
                (romacs-service-test--start-server
                 sock "ep-silent" (lambda (_c _m) nil)
                 (lambda (c) (setq client1 c)) :none))
          (romacs-service-register
           'test-silent
           :socket-option (lambda () sock)
           :handshake-timeout 0.08
           :max-queue 1
           :reconnect nil)
          (romacs-service-request 'test-silent "q1" nil #'ignore
                                  (lambda (e) (setq q-err (plist-get e :kind))) 0.04)
          (romacs-service-request 'test-silent "q2" nil #'ignore
                                  (lambda (e) (setq overflow-err (plist-get e :kind))) 1.0)
          (should (eq overflow-err 'queue-full))
          (should (romacs-service-test--wait (lambda () (eq q-err 'timeout))))
          (should (romacs-service-test--wait
                   (lambda () (eq (plist-get (romacs-service-status 'test-silent) :phase) 'failed))))
          (romacs-service-unregister 'test-silent)
          (when (and client1 (process-live-p client1)) (delete-process client1))
          (delete-process server)
          (delete-file sock)
          ;; 2. Signalling :on-hello fails immediately instead of hanging in configuring.
          (setq server (romacs-service-test--start-server sock "ep-boom" (lambda (_c _m) nil)))
          (romacs-service-register
           'test-sig-gate
           :socket-option (lambda () sock)
           :reconnect nil
           :on-hello (lambda (_s _h _d) (error "gate exploded")))
          (romacs-service-connect 'test-sig-gate)
          (should (romacs-service-test--wait
                   (lambda () (eq (plist-get (romacs-service-status 'test-sig-gate) :phase) 'failed))))
          (should (eq (plist-get (plist-get (romacs-service-status 'test-sig-gate) :last-error) :kind)
                      'configure-failed)))
      (ignore-errors (romacs-service-unregister 'test-silent))
      (ignore-errors (romacs-service-unregister 'test-sig-gate))
      (when (and client1 (process-live-p client1)) (delete-process client1))
      (when (and server (process-live-p server)) (delete-process server))
      (ignore-errors (delete-directory dir t)))))

(ert-deftest romacs-service-af-unix-disconnect-reconnect-and-new-epoch ()
  "Server drop fails in-flight calls and reconnect updates server epoch."
  (let* ((tmp (romacs-service-test--make-temp-socket))
         (dir (car tmp))
         (sock (cdr tmp))
         (inflight-err nil)
         (client1 nil)
         (server1 nil)
         (server2 nil))
    (unwind-protect
        (progn
          (setq server1
                (romacs-service-test--start-server
                 sock "ep-old"
                 (lambda (_c _msg) nil)
                 (lambda (c) (setq client1 c))))
          (romacs-service-register
           'test-reconn
           :socket-option (lambda () sock)
           :supervise 'external
           :reconnect t
           :backoff-min 0.05
           :backoff-max 0.2)
          (romacs-service-connect 'test-reconn)
          (should (romacs-service-test--wait (lambda () (romacs-service-connected-p 'test-reconn))))
          (should (equal (romacs-service-epoch 'test-reconn) "ep-old"))
          (romacs-service-request 'test-reconn "slow" nil #'ignore
                                  (lambda (e) (setq inflight-err (plist-get e :kind))))
          (delete-process client1)
          (delete-process server1)
          (delete-file sock)
          (should (romacs-service-test--wait (lambda () (eq inflight-err 'disconnected))))
          (setq server2 (romacs-service-test--start-server sock "ep-new" (lambda (_c _m) nil)))
          (should (romacs-service-test--wait
                   (lambda () (and (romacs-service-connected-p 'test-reconn)
                                   (equal (romacs-service-epoch 'test-reconn) "ep-new"))))))
      (ignore-errors (romacs-service-unregister 'test-reconn))
      (when (and client1 (process-live-p client1)) (delete-process client1))
      (when (and server1 (process-live-p server1)) (delete-process server1))
      (when (and server2 (process-live-p server2)) (delete-process server2))
      (ignore-errors (delete-directory dir t)))))

(ert-deftest romacs-service-af-unix-reply-before-oversize-frame-survives ()
  "A valid reply ahead of an oversized frame settles before `frame-too-large'."
  (let* ((tmp (romacs-service-test--make-temp-socket))
         (dir (car tmp))
         (sock (cdr tmp))
         (reply-val nil)
         (client1 nil)
         (server nil))
    (unwind-protect
        (progn
          (setq server
                (romacs-service-test--start-server
                 sock "ep-lim"
                 (lambda (client msg)
                   (let ((id (gethash "id" msg)))
                     ;; Send valid reply AND oversized event in one write.
                     (process-send-string
                      client
                      (concat
                       (json-serialize (romacs-service-object "jsonrpc" "2.0" "id" id "result" "done"))
                       "\n"
                       (json-serialize (romacs-service-object "jsonrpc" "2.0" "method" "big"
                                                              "params" (romacs-service-object "s" (make-string 256 ?x))))
                       "\n"))))
                 (lambda (c) (setq client1 c))))
          (romacs-service-register
           'test-oversize
           :socket-option (lambda () sock)
           :supervise 'external
           :message-limit 128
           :reconnect nil)
          (romacs-service-connect 'test-oversize)
          (should (romacs-service-test--wait (lambda () (romacs-service-connected-p 'test-oversize))))
          (romacs-service-request 'test-oversize "work" nil (lambda (v) (setq reply-val v)))
          (should (romacs-service-test--wait
                   (lambda () (eq (plist-get (romacs-service-status 'test-oversize) :phase) 'failed))))
          (should (equal reply-val "done"))
          (should (eq (plist-get (plist-get (romacs-service-status 'test-oversize) :last-error) :kind)
                      'frame-too-large)))
      (ignore-errors (romacs-service-unregister 'test-oversize))
      (when (and client1 (process-live-p client1)) (delete-process client1))
      (when (and server (process-live-p server)) (delete-process server))
      (ignore-errors (delete-directory dir t)))))

(ert-deftest romacs-service-af-unix-protocol-mismatch-and-timeout ()
  "Incompatible hello fails without reconnecting; unanswered call times out."
  (let* ((tmp (romacs-service-test--make-temp-socket))
         (dir (car tmp))
         (sock (cdr tmp))
         (server nil)
         (client1 nil)
         (timed-out nil))
    (unwind-protect
        (progn
          (setq server
                (romacs-service-test--start-server
                 sock "ep-v1" (lambda (_c _m) nil)
                 (lambda (c) (setq client1 c))))
          (romacs-service-register
           'test-mismatch
           :socket-option (lambda () sock)
           :protocol-min 2 :protocol-max 3
           :reconnect t)
          (romacs-service-connect 'test-mismatch)
          (should (romacs-service-test--wait
                   (lambda () (eq (plist-get (romacs-service-status 'test-mismatch) :phase) 'failed))))
          (should (eq (plist-get (plist-get (romacs-service-status 'test-mismatch) :last-error) :kind)
                      'incompatible-protocol))
          (romacs-service-register
           'test-timeout
           :socket-option (lambda () sock)
           :reconnect nil)
          (romacs-service-connect 'test-timeout)
          (should (romacs-service-test--wait (lambda () (romacs-service-connected-p 'test-timeout))))
          (romacs-service-request 'test-timeout "hang" nil #'ignore
                                  (lambda (e) (setq timed-out (plist-get e :kind))) 0.05)
          (should (romacs-service-test--wait (lambda () (eq timed-out 'timeout)))))
      (ignore-errors (romacs-service-unregister 'test-mismatch))
      (ignore-errors (romacs-service-unregister 'test-timeout))
      (when (and client1 (process-live-p client1)) (delete-process client1))
      (when (and server (process-live-p server)) (delete-process server))
      (ignore-errors (delete-directory dir t)))))

(ert-deftest romacs-service-child-stale-socket-spawns-once ()
  "Child supervision respawns over a stale socket when previous child died."
  (let* ((tmp (romacs-service-test--make-temp-socket))
         (dir (car tmp))
         (sock (cdr tmp))
         (marker (expand-file-name "spawned" dir))
         (script (expand-file-name "fake-daemon.sh" dir)))
    (unwind-protect
        (progn
          (with-temp-file sock (insert ""))
          (with-temp-file script
            (insert (format "#!/bin/sh\necho spawned >> %s\nsleep 5\n" (shell-quote-argument marker))))
          (set-file-modes script #o755)
          (romacs-service-register
           'test-child
           :socket-option (lambda () sock)
           :program-option (lambda () script)
           :supervise 'child
           :reconnect nil)
          (let ((svc (romacs-service-get 'test-child))
                (romacs-service-spawn-retry-delay 5.0))
            ;; Simulate dead previous child process alongside stale socket file.
            (let ((dead (make-process :name "dead-child" :command '("true") :noquery t)))
              (romacs-service-test--wait (lambda () (not (process-live-p dead))))
              (setf (romacs-service-child-process svc) dead))
            (romacs-service-connect svc)
            (should (eq (plist-get (romacs-service-status svc) :phase) 'starting))
            (should (romacs-service-test--wait (lambda () (file-exists-p marker))))
            ;; Direct spawn: tracked child stays live and stop-process terminates it.
            (let ((first-child (romacs-service-child-process svc)))
              (should (process-live-p first-child))
              (romacs-service-connect svc)
              (should (eq (romacs-service-child-process svc) first-child)))))
      (ignore-errors (romacs-service-close 'test-child t))
      (ignore-errors (romacs-service-unregister 'test-child))
      (ignore-errors (delete-directory dir t)))))

;;; Keeper supervision against a fake keeper

(defvar romacs-service-test--keeper-rows nil
  "The fake keeper's handle rows, newest first.")

(defvar romacs-service-test--keeper-spawns nil
  "Each `romacs-keeper-spawn' call the fake keeper took, newest first.")

(defvar romacs-service-test--keeper-closes nil
  "Each `(HANDLE SIGNAL)' the fake keeper was asked to close, newest first.")

(defun romacs-service-test--note (sock &optional name)
  "The keeper note of service NAME (default `test-keeper') on SOCK."
  (encode-coding-string (format "%s\n%s" (or name 'test-keeper) sock) 'utf-8))

(defun romacs-service-test--keeper-row (handle note &optional status)
  "A kept service row for HANDLE noted NOTE, with STATUS (default running)."
  (list :handle handle :kind "service" :metadata note :kept t :status (or status '(running))))

(defun romacs-service-test--keeper-spawn (kind version argv &rest options)
  "Record a spawn of ARGV as KIND at VERSION with OPTIONS; its new row."
  (let ((row (romacs-service-test--keeper-row (+ 100 (length romacs-service-test--keeper-spawns))
                                              (plist-get options :metadata))))
    (push (list :kind kind :version version :argv argv :options options) romacs-service-test--keeper-spawns)
    (push row romacs-service-test--keeper-rows)
    row))

(defmacro romacs-service-test--with-keeper (rows &rest body)
  "Run BODY on a registered `keeper' service `svc' and a fake keeper of ROWS.
The fake keeper is attached, enabled and of incarnation \"i2\".  The
service's socket path is `sock', in the temporary directory `dir'; ROWS
is evaluated once both exist."
  (declare (indent 1))
  `(let* ((tmp (romacs-service-test--make-temp-socket))
          (dir (car tmp))
          (sock (cdr tmp))
          (romacs-service-test--keeper-rows nil)
          (romacs-service-test--keeper-spawns nil)
          (romacs-service-test--keeper-closes nil)
          (romacs-keeper-enabled t)
          (romacs-keeper-attachment '(:pid 4242 :incarnation "i2"))
          (romacs-service-spawn-retry-delay 5.0))
     (setq romacs-service-test--keeper-rows ,rows)
     (cl-letf (((symbol-function 'romacs-keeper-attached-p) (lambda () 4242))
               ((symbol-function 'romacs-keeper-attach) (lambda (&rest _) (list :pid 4242)))
               ((symbol-function 'romacs-keeper-handles) (lambda (&rest _) romacs-service-test--keeper-rows))
               ((symbol-function 'romacs-keeper-spawn) #'romacs-service-test--keeper-spawn)
               ((symbol-function 'romacs-keeper-close)
                (lambda (handle &optional signal) (push (list handle signal) romacs-service-test--keeper-closes))))
       (unwind-protect
           (progn
             (romacs-service-register 'test-keeper :socket-option (lambda () sock)
                                      :program-option (lambda () (executable-find "true"))
                                      :supervise 'keeper :reconnect nil)
             (let ((svc (romacs-service-get 'test-keeper)))
               ,@body))
         (ignore-errors (romacs-service-close 'test-keeper nil))
         (ignore-errors (romacs-service-unregister 'test-keeper))
         (ignore-errors (delete-directory dir t))))))

(defun romacs-service-test--phase (svc)
  "SVC's connection phase."
  (plist-get (romacs-service-status svc) :phase))

(defun romacs-service-test--last-error-kind (svc)
  "The kind of SVC's last error."
  (plist-get (plist-get (romacs-service-status svc) :last-error) :kind))

(defun romacs-service-test--quits (fn)
  "Return `quit' when calling FN quits, else `none'."
  (condition-case nil (progn (funcall fn) 'none) (quit 'quit)))

(ert-deftest romacs-service-keeper-spawns-a-kept-handle-and-close-keeps-it ()
  "A keeper service spawns a kept handle; close leaves it, close t ends it."
  (romacs-service-test--with-keeper nil
    (should (eq (romacs-service-spec-supervise (romacs-service-spec svc)) 'keeper))
    (romacs-service-connect svc)
    (should (eq (romacs-service-test--phase svc) 'starting))
    (should (= (length romacs-service-test--keeper-spawns) 1))
    (let* ((spawn (car romacs-service-test--keeper-spawns))
           (options (plist-get spawn :options)))
      (should (equal (plist-get spawn :kind) "service"))
      (should (equal (plist-get spawn :argv) (list (executable-find "true") "--socket" sock)))
      (should (eq (plist-get options :kept) t))
      (should (eq (plist-get options :session) t))
      (should (equal (plist-get options :metadata) (romacs-service-test--note sock)))
      (should (equal (plist-get options :descriptors) '((0 . null) (1 . null) (2 . null))))
      (should (equal (plist-get options :environment) process-environment)))
    (should (equal (romacs-service-keeper-handle svc) '("i2" . 100)))
    (romacs-service-close svc nil)
    (should (null romacs-service-test--keeper-closes))
    (should (equal (romacs-service-keeper-handle svc) '("i2" . 100)))
    (romacs-service-close svc t)
    (should (equal romacs-service-test--keeper-closes '((100 15))))
    (should (null (romacs-service-keeper-handle svc)))
    ;; Its row stays `running' until the child is reaped; it is not adopted.
    (romacs-service-connect svc)
    (should (= (length romacs-service-test--keeper-spawns) 2))
    (should (equal (romacs-service-keeper-handle svc) '("i2" . 101)))))

(ert-deftest romacs-service-keeper-adopts-only-its-own-surviving-handle ()
  "A restarted session adopts the running handle of its name and socket."
  (romacs-service-test--with-keeper
      (list (romacs-service-test--keeper-row 5 (romacs-service-test--note sock 'other-service))
            (romacs-service-test--keeper-row 6 (romacs-service-test--note "/elsewhere.sock"))
            (romacs-service-test--keeper-row 7 (romacs-service-test--note sock)))
    (romacs-service-connect svc)
    (should (eq (romacs-service-test--phase svc) 'starting))
    (should (null romacs-service-test--keeper-spawns))
    (should (equal (romacs-service-keeper-handle svc) '("i2" . 7)))
    (romacs-service-close svc nil)
    (romacs-service-connect svc)
    (should (null romacs-service-test--keeper-spawns))
    (should (equal (romacs-service-keeper-handle svc) '("i2" . 7)))))

(ert-deftest romacs-service-keeper-handles-of-another-incarnation-name-nothing ()
  "A handle number from an earlier keeper neither signals nor hides one now."
  (romacs-service-test--with-keeper (list (romacs-service-test--keeper-row 7 (romacs-service-test--note sock)))
    (setf (romacs-service-keeper-handle svc) '("i1" . 3)
          (romacs-service-keeper-retired svc) '(("i1" . 7)))
    (romacs-service-connect svc)
    (should (null romacs-service-test--keeper-spawns))
    (should (equal (romacs-service-keeper-handle svc) '("i2" . 7)))
    (romacs-service-close svc t)
    (should (equal romacs-service-test--keeper-closes '((7 15))))))

(ert-deftest romacs-service-keeper-ended-handle-and-stale-socket-respawn-once ()
  "An ended handle is closed, and a stale socket spawns exactly one daemon."
  (romacs-service-test--with-keeper
      (list (romacs-service-test--keeper-row 7 (romacs-service-test--note sock) '(exited 0)))
    (with-temp-file sock (insert ""))
    (setf (romacs-service-keeper-handle svc) '("i2" . 7))
    (romacs-service-connect svc)
    (should (eq (romacs-service-test--phase svc) 'starting))
    (should (member '(7 0) romacs-service-test--keeper-closes))
    (should (= (length romacs-service-test--keeper-spawns) 1))
    (should (equal (romacs-service-keeper-handle svc) '("i2" . 100)))
    (romacs-service-connect svc)
    (should (= (length romacs-service-test--keeper-spawns) 1))))

(ert-deftest romacs-service-keeper-close-t-ends-an-untracked-daemon ()
  "Closing with STOP-PROCESS ends the running daemon nothing tracked yet."
  (romacs-service-test--with-keeper (list (romacs-service-test--keeper-row 7 (romacs-service-test--note sock)))
    (romacs-service-close svc t)
    (should (equal romacs-service-test--keeper-closes '((7 15))))
    (should (equal (romacs-service-keeper-retired svc) '(("i2" . 7))))))

(ert-deftest romacs-service-keeper-refused-close-signals-and-keeps-the-handle ()
  "A close the keeper refuses signals; a handle already gone retires quietly."
  (romacs-service-test--with-keeper (list (romacs-service-test--keeper-row 7 (romacs-service-test--note sock)))
    (setf (romacs-service-keeper-handle svc) '("i2" . 7))
    (cl-letf (((symbol-function 'romacs-keeper-close) (lambda (&rest _) (error "Refused"))))
      (should-error (romacs-service-close svc t))
      (should (equal (romacs-service-keeper-handle svc) '("i2" . 7)))
      (should (null (romacs-service-keeper-retired svc)))
      (cl-letf (((symbol-function 'romacs-keeper-handles) (lambda (&rest _) nil)))
        (setq romacs-service-test--keeper-rows nil)
        (romacs-service-close svc t)
        (should (null (romacs-service-keeper-handle svc)))))))

(ert-deftest romacs-service-keeper-restart-connects-after-the-confirmed-exit ()
  "Restart reaches its successor only once the stopped daemon's row is gone."
  (romacs-service-test--with-keeper (list (romacs-service-test--keeper-row 7 (romacs-service-test--note sock)))
    (romacs-service-connect svc)
    (should (equal (romacs-service-keeper-handle svc) '("i2" . 7)))
    (romacs-service-restart svc)
    (should (equal romacs-service-test--keeper-closes '((7 15))))
    (should (eq (romacs-service-test--phase svc) 'stopped))
    (should (romacs-service-reconnect-timer svc))
    (accept-process-output nil 0.15)
    (should (null romacs-service-test--keeper-spawns))
    (setq romacs-service-test--keeper-rows nil)
    (should (romacs-service-test--wait (lambda () (= (length romacs-service-test--keeper-spawns) 1))))
    (should (eq (romacs-service-test--phase svc) 'starting))))

(defun romacs-service-test--stopping (svc)
  "Connect SVC to its adopted daemon 7, then restart it: 7 is stopping."
  (romacs-service-connect svc)
  (romacs-service-restart svc)
  (should (equal (romacs-service-keeper-stopping svc) '("i2" . 7))))

(ert-deftest romacs-service-keeper-restart-waits-on-the-keeper-it-stopped-in ()
  "A new keeper incarnation ends the wait; its handle 7 is not the old 7."
  (romacs-service-test--with-keeper (list (romacs-service-test--keeper-row 7 (romacs-service-test--note sock)))
    (romacs-service-test--stopping svc)
    (should (equal (romacs-service-keeper-retired svc) '(("i2" . 7))))
    (setq romacs-keeper-attachment '(:pid 4343 :incarnation "i3"))
    (should (romacs-service-test--wait (lambda () (null (romacs-service-keeper-stopping svc)))))
    (should (eq (romacs-service-test--phase svc) 'starting))
    (should (equal (romacs-service-keeper-handle svc) '("i3" . 7)))
    (should (null (romacs-service-keeper-retired svc)))))

(ert-deftest romacs-service-keeper-refused-close-unconfirmed-by-list-stands ()
  "A refused close whose handle the keeper then fails to list keeps it tracked."
  (romacs-service-test--with-keeper (list (romacs-service-test--keeper-row 7 (romacs-service-test--note sock)))
    (setf (romacs-service-keeper-handle svc) '("i2" . 7))
    (let ((lists 0))
      (cl-letf (((symbol-function 'romacs-keeper-close) (lambda (&rest _) (error "Refused")))
                ((symbol-function 'romacs-keeper-handles)
                 (lambda (&rest _) (if (> (cl-incf lists) 1) (error "No answer") romacs-service-test--keeper-rows))))
        (should (equal (cadr (should-error (romacs-service-close svc t))) "Refused"))))
    (should (equal (romacs-service-keeper-handle svc) '("i2" . 7)))
    (should (null (romacs-service-keeper-retired svc)))))

(ert-deftest romacs-service-keeper-second-restart-keeps-waiting-on-the-stopping-daemon ()
  "A restart while the stopped daemon still runs neither stops it again nor connects."
  (romacs-service-test--with-keeper (list (romacs-service-test--keeper-row 7 (romacs-service-test--note sock)))
    (romacs-service-test--stopping svc)
    (romacs-service-restart svc)
    (accept-process-output nil 0.15)
    (should (equal romacs-service-test--keeper-closes '((7 15))))
    (should (null romacs-service-test--keeper-spawns))
    (should (equal (romacs-service-keeper-stopping svc) '("i2" . 7)))
    (setq romacs-service-test--keeper-rows nil)
    (should (romacs-service-test--wait (lambda () (= (length romacs-service-test--keeper-spawns) 1))))
    (should (null (romacs-service-keeper-stopping svc)))))

(ert-deftest romacs-service-keeper-restart-fails-when-the-exit-is-not-seen ()
  "A daemon still running at the deadline, or a keeper that cannot list, fails the restart."
  (dolist (case '((stop-timeout . nil) (stop-failed . t)))
    (romacs-service-test--with-keeper (list (romacs-service-test--keeper-row 7 (romacs-service-test--note sock)))
      (let ((romacs-service-keeper-exit-wait 0.3)
            (timeouts nil))
        (romacs-service-test--stopping svc)
        (cl-letf (((symbol-function 'romacs-keeper-handles)
                   (lambda (&optional timeout)
                     (push timeout timeouts)
                     (if (cdr case) (error "No answer") romacs-service-test--keeper-rows))))
          (should (romacs-service-test--wait (lambda () (eq (romacs-service-test--phase svc) 'failed)))))
        (should (eq (romacs-service-test--last-error-kind svc) (car case)))
        (should (null romacs-service-test--keeper-spawns))
        (should (equal (romacs-service-keeper-stopping svc) '("i2" . 7)))
        (should (null (romacs-service-reconnect-timer svc)))
        (should timeouts)
        (should (cl-every (lambda (timeout) (and (numberp timeout) (<= 0 timeout 0.3))) timeouts))))))

(ert-deftest romacs-service-keeper-restart-fails-when-the-keeper-detaches ()
  "A session detached while it waits sees no exit, and fails rather than connect."
  (romacs-service-test--with-keeper (list (romacs-service-test--keeper-row 7 (romacs-service-test--note sock)))
    (romacs-service-test--stopping svc)
    (cl-letf (((symbol-function 'romacs-keeper-attached-p) #'ignore))
      (should (romacs-service-test--wait (lambda () (eq (romacs-service-test--phase svc) 'failed)))))
    (should (eq (romacs-service-test--last-error-kind svc) 'stop-failed))
    (should (null romacs-service-test--keeper-spawns))
    (should (equal (romacs-service-keeper-stopping svc) '("i2" . 7)))))

(defun romacs-service-test--echo-server (sock accepts)
  "A server on SOCK answering `echo', counting its connections in ACCEPTS, a cons."
  (romacs-service-test--start-server
   sock "ep-echo"
   (lambda (client msg)
     (when (equal (gethash "method" msg) "echo")
       (process-send-string
        client (concat (json-serialize (romacs-service-object "jsonrpc" "2.0" "id" (gethash "id" msg)
                                                              "result" (gethash "params" msg)))
                       "\n"))))
   (lambda (_client) (cl-incf (car accepts)))))

(ert-deftest romacs-service-keeper-request-during-the-exit-wait-waits-for-it ()
  "A request while a restart waits stays queued: no poll cancelled, no old socket opened."
  (romacs-service-test--with-keeper (list (romacs-service-test--keeper-row 7 (romacs-service-test--note sock)))
    (let* ((accepts (list 0))
           (server (romacs-service-test--echo-server sock accepts))
           (answer nil))
      (unwind-protect
          (progn
            (romacs-service-connect svc)
            (should (romacs-service-test--wait (lambda () (romacs-service-connected-p svc))))
            (romacs-service-restart svc)
            (should (equal (romacs-service-keeper-stopping svc) '("i2" . 7)))
            (let ((timer (romacs-service-reconnect-timer svc)))
              (setcar accepts 0)
              (romacs-service-request svc "echo" (romacs-service-object "text" "hi") (lambda (result) (setq answer result)))
              (accept-process-output nil 0.15)
              (should (eq (romacs-service-reconnect-timer svc) timer))
              (should (memq timer timer-list))
              (should (= (car accepts) 0))
              (should (= (length (romacs-service-queue svc)) 1)))
            (setq romacs-service-test--keeper-rows nil)
            (should (romacs-service-test--wait (lambda () answer)))
            (should (equal (gethash "text" answer) "hi"))
            (should (= (car accepts) 1))
            (should (null (romacs-service-keeper-stopping svc))))
        (delete-process server)))))

(ert-deftest romacs-service-keeper-connect-during-normal-backoff-ignores-retained-stopping ()
  "Manual `romacs-service-connect' during normal `reconnecting' backoff connects
immediately even when an earlier `stop-timeout' left `keeper-stopping' set."
  (romacs-service-test--with-keeper (list (romacs-service-test--keeper-row 7 (romacs-service-test--note sock)))
    (let* ((accepts (list 0))
           (server (romacs-service-test--echo-server sock accepts))
           (romacs-service-keeper-exit-wait 0.05)
           (romacs-service-keeper-exit-poll 0.02))
      (unwind-protect
          (progn
            (romacs-service-connect svc)
            (should (romacs-service-test--wait (lambda () (romacs-service-connected-p svc))))
            ;; Trigger stop-timeout leaving keeper-stopping set.
            (romacs-service-restart svc)
            (should (romacs-service-test--wait (lambda () (eq (romacs-service-test--phase svc) 'failed))))
            (should (equal (romacs-service-keeper-stopping svc) '("i2" . 7)))
            ;; Simulate entering normal reconnect backoff with a long delay.
            (setf (romacs-service-state svc)
                  (romacs-service-state-make :phase 'reconnecting :socket sock :attempt 1))
            (setf (romacs-service-reconnect-timer svc) (run-at-time 60 nil #'ignore))
            ;; Manual Connect (as from M-x romacs-services) must connect immediately.
            (setcar accepts 0)
            (romacs-service-connect svc)
            (should (romacs-service-test--wait (lambda () (romacs-service-connected-p svc))))
            (should (= (car accepts) 1)))
        (delete-process server)))))

(ert-deftest romacs-service-keeper-quits-outside-the-keeper-are-not-its ()
  "A quit resolving the socket is the caller's; one attaching or polling is the keeper's."
  (romacs-service-test--with-keeper (list (romacs-service-test--keeper-row 7 (romacs-service-test--note sock)))
    (cl-letf (((symbol-function 'romacs-service-socket-path) (lambda (&rest _) (signal 'quit nil))))
      (should (eq (romacs-service-test--quits (lambda () (romacs-service-close svc t))) 'quit)))
    (should-not (eq (romacs-service-test--last-error-kind svc) 'interrupted))
    (cl-letf (((symbol-function 'romacs-keeper-attached-p) #'ignore)
              ((symbol-function 'romacs-keeper-attach) (lambda (&rest _) (signal 'quit nil))))
      (should (eq (romacs-service-test--quits (lambda () (romacs-service-close svc t))) 'quit)))
    (should (eq (romacs-service-test--last-error-kind svc) 'interrupted))
    (romacs-service-test--stopping svc)
    (cl-letf (((symbol-function 'romacs-keeper-handles) (lambda (&rest _) (signal 'quit nil))))
      (should (eq (romacs-service-test--quits
                   (lambda () (romacs-service-test--wait (lambda () (eq (romacs-service-test--phase svc) 'failed)))))
                  'quit)))
    (should (eq (romacs-service-test--last-error-kind svc) 'interrupted))
    (should (null (romacs-service-reconnect-timer svc)))
    (should (equal (romacs-service-keeper-stopping svc) '("i2" . 7)))))

(ert-deftest romacs-service-register-needs-the-modes-library ()
  "A supervision mode no library added is refused at registration."
  (let ((romacs-service-supervisors (assq-delete-all 'keeper (copy-alist romacs-service-supervisors))))
    (should-error (romacs-service-register 'test-unsupervised :supervise 'keeper :program "true"))
    (should-not (romacs-service-get 'test-unsupervised))))

(ert-deftest romacs-service-keeper-disabled-fails-spawn-cleanly ()
  "Without a keeper the service fails with `spawn-failed', spawning nothing."
  (romacs-service-test--with-keeper nil
    (let ((romacs-keeper-enabled nil))
      (cl-letf (((symbol-function 'romacs-keeper-attached-p) #'ignore))
        (romacs-service-connect svc)
        (should (eq (romacs-service-test--phase svc) 'failed))
        (should (eq (romacs-service-test--last-error-kind svc) 'spawn-failed))
        (should (null romacs-service-test--keeper-spawns))))))

(ert-deftest romacs-service-keeper-failing-keeper-fails-the-service ()
  "A keeper that errors while asked about a tracked handle fails the start."
  (romacs-service-test--with-keeper nil
    (setf (romacs-service-keeper-handle svc) '("i2" . 7))
    (cl-letf (((symbol-function 'romacs-keeper-handles) (lambda (&rest _) (error "The keeper is gone"))))
      (romacs-service-connect svc))
    (should (eq (romacs-service-test--phase svc) 'failed))
    (should (eq (romacs-service-test--last-error-kind svc) 'spawn-failed))
    (should (null (romacs-service-keeper-handle svc)))))

(ert-deftest romacs-service-keeper-quit-in-a-keeper-wait-fails-and-quits ()
  "A quit while the keeper is asked fails the service as `interrupted', then quits."
  (romacs-service-test--with-keeper nil
    (dolist (stale '(nil t))
      (setf (romacs-service-keeper-handle svc) '("i2" . 7))
      (when stale (with-temp-file sock (insert "")))
      (cl-letf (((symbol-function 'romacs-keeper-handles) (lambda (&rest _) (signal 'quit nil))))
        (should (eq (romacs-service-test--quits (lambda () (romacs-service-connect svc))) 'quit)))
      (should (eq (romacs-service-test--phase svc) 'failed))
      (should (eq (romacs-service-test--last-error-kind svc) 'interrupted)))
    (delete-file sock)
    (cl-letf (((symbol-function 'romacs-keeper-spawn) (lambda (&rest _) (signal 'quit nil))))
      (should (eq (romacs-service-test--quits (lambda () (romacs-service-connect svc))) 'quit)))
    (should (eq (romacs-service-test--phase svc) 'failed))
    (should (eq (romacs-service-test--last-error-kind svc) 'interrupted))))

(ert-deftest romacs-service-keeper-quit-in-an-observer-is-not-the-keepers ()
  "A quit in a state observer while the socket opens leaves the service alone."
  (romacs-service-test--with-keeper nil
    (let ((server (romacs-service-test--start-server sock "ep-obs" (lambda (_c _m) nil) nil :none)))
      (unwind-protect
          (let ((romacs-service-change-hook
                 (list (lambda (_svc _old new) (when (eq new 'handshaking) (signal 'quit nil))))))
            (romacs-service-test--quits (lambda () (romacs-service-connect svc)))
            (should (memq (romacs-service-test--phase svc) '(connecting handshaking)))
            (should (null romacs-service-test--keeper-spawns)))
        (delete-process server)))))

(ert-deftest romacs-service-missing-external-fails-cleanly ()
  "Connecting a missing external service fails with an actionable message."
  (let* ((tmp (romacs-service-test--make-temp-socket))
         (dir (car tmp))
         (sock (cdr tmp))
         (err nil))
    (unwind-protect
        (progn
          (romacs-service-register
           'test-missing
           :socket-option (lambda () sock)
           :supervise 'external
           :install-hint "Start the daemon first")
          (romacs-service-request 'test-missing "ping" nil #'ignore (lambda (e) (setq err e)))
          (let ((st (romacs-service-status 'test-missing)))
            (should (eq (plist-get st :phase) 'failed))
            (should (eq (plist-get err :kind) 'not-running))
            (should (string-match-p "Start the daemon first" (plist-get err :message)))))
      (ignore-errors (romacs-service-unregister 'test-missing))
      (ignore-errors (delete-directory dir t)))))

(ert-deftest romacs-service-ensure-socket-dir-mode-0700-and-rejects-symlink ()
  "Private socket directory is created 0700 and refuses symlinked paths."
  (let* ((tmp (make-temp-file "romacs-svc-dir-" t))
         (target (expand-file-name "real" tmp))
         (link (expand-file-name "link" tmp)))
    (unwind-protect
        (progn
          (let ((romacs-service-socket-directory (expand-file-name "nested/services" tmp)))
            (let ((dir (romacs-service-ensure-socket-dir)))
              (should (file-directory-p dir))
              (should (= (logand (file-modes dir) #o777) #o700))))
          (make-directory target)
          (make-symbolic-link target link)
          (let ((romacs-service-socket-directory link))
            (should-error (romacs-service-ensure-socket-dir)))
          ;; Symlinked ancestor directory (`alias/services') must also be refused.
          (let ((romacs-service-socket-directory (expand-file-name "services" link)))
            (should-error (romacs-service-ensure-socket-dir))))
      (ignore-errors (delete-directory tmp t)))))

(ert-deftest romacs-service-reentrant-on-state-and-activity-hook-safety ()
  "Reconnect inside `:on-state' settles old pending once; activity hook cannot redirect writes."
  (let* ((tmp (romacs-service-test--make-temp-socket))
         (dir (car tmp))
         (sock (cdr tmp))
         (server nil)
         (clients nil)
         (server-methods nil)
         (old-errs nil)
         (reconnected nil)
         (hook-fired nil))
    (unwind-protect
        (progn
          (setq server
                (romacs-service-test--start-server
                 sock "ep-re"
                 (lambda (c msg) (push (cons c (gethash "method" msg)) server-methods))
                 (lambda (c) (push c clients))))
          (romacs-service-register
           'test-re-state
           :socket-option (lambda () sock)
           :reconnect nil
           :on-state (lambda (svc _old new)
                       (when (and (eq new 'failed) (not reconnected))
                         (setq reconnected t)
                         (romacs-service-connect svc))))
          (romacs-service-connect 'test-re-state)
          (should (romacs-service-test--wait (lambda () (romacs-service-connected-p 'test-re-state))))
          ;; Pending request on first connection must settle even though :on-state reconnects.
          (romacs-service-request 'test-re-state "first" nil #'ignore
                                  (lambda (e) (push (plist-get e :kind) old-errs)))
          (delete-process (car clients))
          (should (romacs-service-test--wait
                   (lambda () (and reconnected (romacs-service-connected-p 'test-re-state)))))
          (should (equal old-errs '(disconnected)))
          (should (eql (plist-get (romacs-service-status 'test-re-state) :pending-count) 0))
          ;; Activity hook closing+reconnecting during send must not leak RPC to new socket.
          (let ((client-before (car clients))
                (romacs-service-activity-hook
                 (list (lambda (svc)
                         (when (and (eq svc (romacs-service-get 'test-re-state)) (not hook-fired))
                           (setq hook-fired t)
                           (romacs-service-close svc)
                           (romacs-service-connect svc))))))
            (romacs-service-request 'test-re-state "second" nil #'ignore #'ignore)
            (should (romacs-service-test--wait
                     (lambda () (and (romacs-service-connected-p 'test-re-state)
                                     (not (eq (car clients) client-before))))))
            (let ((replacement-client (car clients)))
              ;; "second" was written to client-before, NEVER to replacement-client.
              (should (romacs-service-test--wait
                       (lambda () (member (cons client-before "second") server-methods))))
              (should-not (member (cons replacement-client "second") server-methods))))
          (should (eql (plist-get (romacs-service-status 'test-re-state) :pending-count) 0)))
      (ignore-errors (romacs-service-unregister 'test-re-state))
      (dolist (c clients) (when (process-live-p c) (delete-process c)))
      (when (and server (process-live-p server)) (delete-process server))
      (ignore-errors (delete-directory dir t)))))

(ert-deftest romacs-service-close-settles-on-quit-and-encode-error-notifies ()
  "Pending requests settle even when `:on-state' quits; encode error notifies activity."
  (let* ((tmp (romacs-service-test--make-temp-socket))
         (dir (car tmp))
         (sock (cdr tmp))
         (server nil)
         (client1 nil)
         (settled-err nil)
         (encode-err nil)
         (activity-seen nil))
    (unwind-protect
        (progn
          (setq server
                (romacs-service-test--start-server
                 sock "ep-quit" (lambda (_c _m) nil)
                 (lambda (c) (setq client1 c))
                 (concat (json-serialize
                          (romacs-service-object "hello" "romacs-jabber" "version" [1 0]
                                                 "epoch" "ep-quit" "max_line" 128))
                         "\n")))
          ;; 1. :on-state signalling `quit' on close still settles pending request.
          (romacs-service-register
           'test-quit-close
           :socket-option (lambda () sock)
           :reconnect nil
           :on-state (lambda (_s _old new)
                       (when (eq new 'stopped) (signal 'quit nil))))
          (romacs-service-connect 'test-quit-close)
          (should (romacs-service-test--wait (lambda () (romacs-service-connected-p 'test-quit-close))))
          (romacs-service-request 'test-quit-close "slow" nil #'ignore
                                  (lambda (e) (setq settled-err (plist-get e :kind))))
          (condition-case nil (romacs-service-close 'test-quit-close) (quit nil))
          (should (eq settled-err 'closed))
          ;; 2. Queued request exceeding peer max_line settles encode-error BEFORE
          ;;    activity hook (even if hook quits), and immediate encode-error does not notify.
          (let ((imm-activity 0)
                (romacs-service-activity-hook
                 (list (lambda (svc)
                         (when (eq svc (romacs-service-get 'test-enc))
                           (push (plist-get (romacs-service-status svc) :queued-count) activity-seen)
                           (when (and (= (plist-get (romacs-service-status svc) :queued-count) 0)
                                      encode-err)
                             (signal 'quit nil)))))))
            (romacs-service-register 'test-enc :socket-option (lambda () sock) :reconnect nil)
            (romacs-service-request 'test-enc "big"
                                    (romacs-service-object "s" (make-string 200 ?a))
                                    #'ignore (lambda (e) (setq encode-err (plist-get e :kind))))
            (condition-case nil
                (romacs-service-test--wait (lambda () (and (eq encode-err 'encode-error)
                                                           (equal (car activity-seen) 0))))
              (quit nil))
            (should (eq encode-err 'encode-error))
            (should (equal (car activity-seen) 0))
            ;; Immediate encode error on ready service must NOT fire activity hook.
            (let ((romacs-service-activity-hook
                   (list (lambda (_svc) (setq imm-activity (1+ imm-activity)))))
                  (imm-err nil))
              (romacs-service-request 'test-enc "big2"
                                      (romacs-service-object "s" (make-string 200 ?b))
                                      #'ignore (lambda (e) (setq imm-err (plist-get e :kind))))
              (should (eq imm-err 'encode-error))
              (should (= imm-activity 0)))))
      (ignore-errors (romacs-service-unregister 'test-quit-close))
      (ignore-errors (romacs-service-unregister 'test-enc))
      (when (and client1 (process-live-p client1)) (delete-process client1))
      (when (and server (process-live-p server)) (delete-process server))
      (ignore-errors (delete-directory dir t)))))

(ert-deftest romacs-services-ui-live-registry-and-counts ()
  "The `romacs-services' buffer updates on registry changes and active requests."
  (let* ((tmp (romacs-service-test--make-temp-socket))
         (dir (car tmp))
         (sock (cdr tmp))
         (server nil)
         (buf nil))
    (unwind-protect
        (progn
          (setq server (romacs-service-test--start-server sock "ep-ui" (lambda (_c _m) nil)))
          (save-window-excursion
            (setq buf (romacs-services))
            ;; Registering while buffer is open updates it immediately.
            (romacs-service-register 'test-ui-svc :socket-option (lambda () sock)
                                     :description "Example service" :reconnect nil)
            (with-current-buffer buf
              (should (derived-mode-p 'romacs-services-mode))
              (should (string-match-p "test-ui-svc" (buffer-string)))
              (should (string-match-p "Example service" (buffer-string)))
              (should (string-match-p "connect" (buffer-string)))
              (should (string-match-p "restart" (buffer-string))))
            ;; Sending a request updates displayed pending count from 0/0 to 1/0.
            (romacs-service-connect 'test-ui-svc)
            (should (romacs-service-test--wait (lambda () (romacs-service-connected-p 'test-ui-svc))))
            (romacs-service-request 'test-ui-svc "hang" nil #'ignore #'ignore 5.0)
            (with-current-buffer buf
              (should (string-match-p "1/0" (buffer-string))))))
      (ignore-errors (romacs-service-unregister 'test-ui-svc))
      (when (and server (process-live-p server)) (delete-process server))
      (when (buffer-live-p buf) (kill-buffer buf))
      (ignore-errors (delete-directory dir t)))))

(ert-deftest romacs-service-failed-connect-leaves-no-process ()
  "A connect refused by a missing socket deletes its process: none stays in
`process-list' to slow every later process start."
  (let ((before (process-list))
        (svc (romacs-service-register 'test-no-leak :reconnect nil
                                      :socket-option (lambda () "/nonexistent/romacs-service-test.sock"))))
    (unwind-protect
        (progn
          (dotimes (_ 3)
            (romacs-service-connect svc)
            (should (eq (plist-get (romacs-service-status svc) :phase) 'failed)))
          (should-not (cl-set-difference (process-list) before)))
      (ignore-errors (romacs-service-unregister 'test-no-leak)))))

;;; Changing the supervision mode

(ert-deftest romacs-service-set-supervise-applies-when-idle-and-waits-while-live ()
  "A new mode is refused while the service runs and applied once it stops;
an unknown mode, or one whose library is not loaded, signals."
  (let* ((tmp (romacs-service-test--make-temp-socket))
         (dir (car tmp))
         (sock (cdr tmp))
         (server nil)
         (actions nil)
         (romacs-service-registry-hook
          (list (lambda (action svc)
                  (when (eq (romacs-service-spec-name (romacs-service-spec svc)) 'test-sup)
                    (push action actions))))))
    (unwind-protect
        (let ((svc (romacs-service-register 'test-sup :socket-option (lambda () sock) :reconnect nil)))
          (should-error (romacs-service-set-supervise svc 'bogus))
          (let ((romacs-service-supervisors (assq-delete-all 'keeper (copy-alist romacs-service-supervisors))))
            (should-error (romacs-service-set-supervise svc 'keeper)))
          (setq server (romacs-service-test--start-server sock "ep-sup" (lambda (_c _m) nil)))
          (romacs-service-connect svc)
          (should (romacs-service-test--wait (lambda () (romacs-service-connected-p svc))))
          (should-not (romacs-service-set-supervise svc 'child))
          (should (eq (plist-get (romacs-service-status svc) :supervise) 'external))
          (should (romacs-service-connected-p svc))
          (romacs-service-close svc)
          (should (romacs-service-set-supervise 'test-sup 'child))
          (should (eq (plist-get (romacs-service-status svc) :supervise) 'child))
          (should (romacs-service-set-supervise svc 'child))
          (should (equal (delq 'register actions) '(supervise))))
      (ignore-errors (romacs-service-unregister 'test-sup))
      (when (and server (process-live-p server)) (delete-process server))
      (ignore-errors (delete-directory dir t)))))

(ert-deftest romacs-service-set-supervise-leaving-child-stops-its-daemon ()
  "Leaving `child' stops the child this session started, so the next
connect cannot reach it under the new mode."
  (let ((svc (romacs-service-register 'test-sup-child :program "true" :supervise 'child :reconnect nil))
        (child nil))
    (unwind-protect
        (progn
          (setq child (make-process :name "test-sup-child" :command '("sleep" "30") :noquery t))
          (setf (romacs-service-child-process svc) child)
          (should (romacs-service-set-supervise svc 'external))
          (should (romacs-service-test--wait (lambda () (not (process-live-p child)))))
          (should-not (romacs-service-child-process svc))
          (should (eq (plist-get (romacs-service-status svc) :phase) 'stopped)))
      (when (process-live-p child) (delete-process child))
      (ignore-errors (romacs-service-unregister 'test-sup-child)))))

(ert-deftest romacs-service-set-supervise-leaving-keeper-retires-its-handle ()
  "Leaving `keeper' closes the handle this session tracks and retires it;
a closed connection alone keeps it."
  (romacs-service-test--with-keeper nil
    (romacs-service-connect svc)
    (romacs-service-close svc nil)
    (should (equal (romacs-service-keeper-handle svc) '("i2" . 100)))
    (should (romacs-service-set-supervise svc 'child))
    (should (equal romacs-service-test--keeper-closes '((100 15))))
    (should-not (romacs-service-keeper-handle svc))
    (should (member '("i2" . 100) (romacs-service-keeper-retired svc)))
    (should (eq (plist-get (romacs-service-status svc) :supervise) 'child))))

(ert-deftest romacs-service-set-supervise-leaving-keeper-waits-for-a-found-daemon ()
  "A daemon a predecessor left, reached by its socket and never tracked, is
found and stopped on leaving `keeper'; a connect under the new mode waits
for its exit instead of reaching its socket."
  (romacs-service-test--with-keeper (list (romacs-service-test--keeper-row 7 (romacs-service-test--note sock)))
    (let* ((accepts (list 0))
           (server (romacs-service-test--echo-server sock accepts)))
      (unwind-protect
          (progn
            (romacs-service-connect svc)
            (should (romacs-service-test--wait (lambda () (romacs-service-connected-p svc))))
            (should-not (romacs-service-keeper-handle svc))
            (romacs-service-close svc)
            (should (romacs-service-set-supervise svc 'child))
            (should (equal romacs-service-test--keeper-closes '((7 15))))
            (should (equal (romacs-service-keeper-stopping svc) '("i2" . 7)))
            (romacs-service-connect svc)
            (accept-process-output nil 0.2)
            (should (eq (romacs-service-test--phase svc) 'stopped))
            (should (= (car accepts) 1))
            (setq romacs-service-test--keeper-rows
                  (list (romacs-service-test--keeper-row 7 (romacs-service-test--note sock) '(exited 0))))
            (should (romacs-service-test--wait (lambda () (romacs-service-connected-p svc))))
            (should (= (car accepts) 2))
            (should-not (romacs-service-keeper-stopping svc))
            (should (eq (plist-get (romacs-service-status svc) :supervise) 'child)))
        (delete-process server)))))

;;; Built-in daemons in the services list

(ert-deftest romacs-services-ui-built-in-daemons-are-read-only-rows ()
  "Built-in daemons show as `built-in' rows after the registered services,
refreshed from their provider; the service commands refuse them."
  (let ((romacs-services-builtin-functions
         (list #'romacs-services--builtin-keeper
               (lambda () nil)
               (lambda () (list :name 'test-daemon :phase 'stopped :description "Test daemon"))))
        (buf nil))
    (cl-letf (((symbol-function 'romacs-keeper-attached-p) (lambda () 4242)))
      (unwind-protect
          (save-window-excursion
            (romacs-service-register 'test-ui-mode :program "true" :reconnect nil)
            (setq buf (romacs-services))
            (with-current-buffer buf
              (should (string-match-p "romacs-keeper .*ready .*built-in .*Session" (buffer-string)))
              (should (string-match-p "test-daemon .*stopped .*built-in .*Test daemon" (buffer-string)))
              (should (< (string-match "test-ui-mode" (buffer-string))
                         (string-match "romacs-keeper" (buffer-string))))
              (goto-char (point-min))
              (search-forward "romacs-keeper")
              (should (equal (plist-get (romacs-list-row) :id) '(built-in . romacs-keeper)))
              (dolist (command '(romacs-services-connect romacs-services-close romacs-services-restart))
                (should (string-match-p "built in" (cadr (should-error (funcall command) :type 'user-error)))))
              (should (equal (plist-get (plist-get (romacs-services--fresh-row (romacs-list-row)) :status)
                                        :description)
                             "Session keeper, pid 4242"))))
        (ignore-errors (romacs-service-unregister 'test-ui-mode))
        (when (buffer-live-p buf) (kill-buffer buf))))))

;; The agents and mail subsystems load only for this test: the session
;; layer never requires them.
(declare-function romacs-agent--make "romacs-agent-core" (&rest slots))
(defvar romacs-agent--sessions)

(ert-deftest romacs-services-ui-mail-and-agent-host-rows-read-their-owners ()
  "The mail row follows the daemon connection and the agent-host row counts
the sessions with a live host connection."
  (require 'romacs-agent-relay)
  (require 'romacs-mail)
  (let ((romacs-agent--sessions (make-hash-table :test #'equal))
        (live (make-process :name "test-agent-host" :command '("sleep" "30") :noquery t)))
    (unwind-protect
        (progn
          (puthash "a" (romacs-agent--make :id "a" :connection live) romacs-agent--sessions)
          (puthash "b" (romacs-agent--make :id "b") romacs-agent--sessions)
          (should (= (romacs-agent-host-count) 1))
          (let ((row (romacs-services--builtin-agent-host)))
            (should (eq (plist-get row :phase) 'ready))
            (should (equal (plist-get row :description) "Agent session hosts, 1 attached")))
          (delete-process live)
          (should (= (romacs-agent-host-count) 0))
          (should (eq (plist-get (romacs-services--builtin-agent-host) :phase) 'stopped)))
      (when (process-live-p live) (delete-process live))))
  (cl-letf (((symbol-function 'romacs-mail-connected-p) (lambda () t)))
    (should (eq (plist-get (romacs-services--builtin-mail) :phase) 'ready)))
  (cl-letf (((symbol-function 'romacs-mail-connected-p) #'ignore))
    (should (equal (romacs-services--builtin-mail)
                   '(:name romacs-mail :phase stopped :description "Mail daemon, not connected")))))

(provide 'romacs-service-tests)
;;; romacs-service-tests.el ends here
