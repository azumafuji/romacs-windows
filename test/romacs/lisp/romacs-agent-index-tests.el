;;; romacs-agent-index-tests.el --- Disk-backed session row readers (zero SQLite) -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Verifies the single-source disk session index (`romacs-agent-index-one' and
;; `romacs-agent-index-window') with zero SQLite calls:
;; - Every host (Claude, Codex, agy) writes `status.json' + `host.json' with a
;;   matching `hostRun' and `harness' (regardless of `ring').
;; - Pre-ring, `notesOnly', and mismatched directories derive state from
;;   `manifest.json', markers, and `journal.jsonl'.
;; - Attention-first window selection, ancestor walking, auto-grow past settled
;;   slices, rename order preservation, stop-marker watching, and archive gating.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'romacs-agent)
(require 'romacs-agent-store)
(require 'romacs-agent-index)
(require 'romacs-agent-summary)
(require 'romacs-agent-board)
(require 'romacs-agent-agy)
(require 'romacs-agent-codex)
(require 'romacs-agent-service)
(require 'romacs-agent-tools)
(require 'romacs-mcp)
(require 'romacs-test-socket)

(defmacro romacs-agent-index-tests--with-no-sqlite (&rest body)
  "Run BODY in an isolated state root where any SQLite call fails the test."
  (declare (indent 0))
  `(let* ((root (file-name-as-directory (make-temp-file "romacs-index-" t)))
          (run (romacs-test-socket-directory "idxns"))
          (romacs-agent--sessions (make-hash-table :test #'equal))
          (romacs-agent--children (make-hash-table :test #'equal))
          (romacs-agent--summaries (make-hash-table :test #'equal))
          (romacs-agent--requests (make-hash-table :test #'equal))
          (romacs-agent-ui--unloaded-waiting (make-hash-table :test #'equal))
          (romacs-agent-watch--watches (make-hash-table :test #'equal))
          (romacs-agent-history--listing nil)
          (romacs-agent-board-source romacs-agent-log-local)
          (romacs-agent-board-window-limit 64)
          (romacs-agent-event-functions nil))
     (cl-letf (((symbol-function 'romacs-agent--state-root) (lambda () root))
               ((symbol-function 'romacs-agent--runtime-root) (lambda () run))
               ((symbol-function 'sqlite-open)
                (lambda (&rest _) (ert-fail "Unexpected sqlite-open on disk rows path")))
               ((symbol-function 'sqlite-select)
                (lambda (&rest _) (ert-fail "Unexpected sqlite-select on disk rows path"))))
       (unwind-protect (progn ,@body)
         (delete-directory root t)
         (delete-directory run t)))))

(defun romacs-agent-index-tests--id (n)
  "Deterministic UUID for fixture index N."
  (format "%08x-1111-4111-8111-%012x" n n))

(cl-defun romacs-agent-index-tests--seed
    (root n harness state &key id (at 1700000000) stamp project title parent request
          status status-harness ring host-run notes-only marker journal failed
          (seen 6) (done 6) settled (input 5) numbered)
  "Seed session N (or ID) in ROOT on disk only (no SQLite)."
  (let* ((id (or id (romacs-agent-index-tests--id n)))
         (dir (expand-file-name id root))
         (cwd (concat "/work/" (or project "same")))
         (home (expand-file-name (symbol-name harness) root))
         (title (or title (format "Session %s" n)))
         (opts (make-hash-table :test #'equal))
         (path (expand-file-name "manifest.json" dir))
         (session (romacs-agent--make :id id :dir dir :title title :harness harness
                                      :provider (symbol-name harness)
                                      :config-dir home :cwd cwd :state state
                                      :options (append (and parent (list :parent parent))
                                                       (and request (list :request request)))
                                      :input-seq input :seen-seq seen :done-seq done
                                      :settled-seq settled :last-time (float at)
                                      :failed failed)))
    (make-directory dir t)
    (when parent (puthash "parent" parent opts))
    (when request (puthash "request" request opts))
    (romacs-agent--write-json
     path (romacs-mcp--object "id" id "harness" (symbol-name harness) "provider" (symbol-name harness)
                              "configDir" home "cwd" cwd "title" title "created" (float (- at 10))
                              "seenSeq" (or seen :null) "settledSeq" (or settled :null)
                              "argv" [] "options" opts))
    (set-file-times path (seconds-to-time (or stamp at)))
    (when status
      (let ((file (expand-file-name "status.json" dir))
            (run (or host-run (format "fixture-host-%s" (or n id)))))
        (unless notes-only
          (romacs-agent--write-json (expand-file-name "host.json" dir)
                                    (romacs-mcp--object "ring" (if (or ring (eq harness 'claude)) t :false)
                                                        "hostRun" run)))
        (when notes-only
          (romacs-agent--write-json (expand-file-name "host.json" dir)
                                    (romacs-mcp--object "notesOnly" t)))
        (romacs-agent--write-json file (romacs-mcp--object
                                        "harness" (symbol-name (or status-harness harness))
                                        "hostRun" run
                                        "state" status "seq" (or numbered (max input done))
                                        "turnSeq" input "doneSeq" done
                                        "attention" (if (equal status "ask") 1 0)
                                        "failed" (if failed "fixture failure" :null)
                                        "updated" (float at)))
        (set-file-times file (seconds-to-time (or stamp at)))))
    (when journal
      (let ((file (expand-file-name "journal.jsonl" dir)))
        (write-region (format "{\"seq\":1,\"t\":%s,\"note\":{\"type\":\"run\",\"harness\":\"%s\"}}\n"
                              at harness)
                      nil file nil 'silent)
        (set-file-times file (seconds-to-time at))))
    (pcase marker
      ((or 'stopped 'reaped) (romacs-agent--set-stopped session (if (eq marker 'reaped) 'reaped t)))
      ('cancelled (with-temp-file (expand-file-name "cancelled" dir))))
    session))

(defun romacs-agent-index-tests--socket (session)
  "Create a live host socket server for SESSION."
  (let ((socket (romacs-agent--host-socket (romacs-agent-id session))))
    (make-directory (file-name-directory socket) t)
    (make-network-process :name (concat "idx-test-" (romacs-agent-id session))
                          :family 'local :server t :service socket :noquery t)))

(defun romacs-agent-index-tests--wait (pred &optional timeout)
  "Poll PRED up to TIMEOUT seconds (default 5) while accepting process output."
  (let ((deadline (+ (float-time) (or timeout 5.0))))
    (while (and (not (funcall pred)) (< (float-time) deadline))
      (accept-process-output nil 0.02))
    (should (funcall pred))))

(defun romacs-agent-index-tests--start-real-host (dir socket script)
  "Launch real `romacs-agent-host' (non-ring) for DIR and SOCKET running python SCRIPT."
  (make-directory (file-name-directory socket) t)
  (let ((program (or (romacs-agent--program "romacs-agent-host")
                     (ert-fail "romacs-agent-host binary not found on PATH"))))
    (make-process :name "idx-real-host" :noquery t :connection-type 'pipe
                  :command (list program "--dir" dir "--socket" socket
                                 "--" "python3" "-u" script))))

(defun romacs-agent-index-tests--send-write (client payload)
  "Send one host `write' command containing JSON PAYLOAD over CLIENT."
  (process-send-string
   client
   (concat (json-serialize (romacs-mcp--object "write" (json-serialize payload))) "\n")))

(ert-deftest romacs-agent-index-codex-host-row-without-sqlite ()
  "A real non-ring Codex `romacs-agent-host' drives status.json and board rows with 0 SQLite."
  (romacs-agent-index-tests--with-no-sqlite
    (let* ((s (romacs-agent-index-tests--seed root 501 'codex 'idle :project "codex-live" :title "Codex live"))
           (id (romacs-agent-id s))
           (dir (romacs-agent-dir s))
           (socket (romacs-agent--host-socket id))
           (script (expand-file-name "mock-codex.py" root))
           (host nil) (client nil))
      (with-temp-file script
        (insert
         "import json, sys\n"
         "for raw in sys.stdin:\n"
         "    msg = json.loads(raw)\n"
         "    m = msg.get('method')\n"
         "    i = msg.get('id')\n"
         "    if m == 'initialize':\n"
         "        print(json.dumps({'id': i, 'result': {}}), flush=True)\n"
         "    elif m == 'thread/start':\n"
         "        print(json.dumps({'id': i, 'result': {'thread': {'id': 'th-1'}, 'model': 'gpt-5.4'}}), flush=True)\n"
         "    elif m == 'turn/start':\n"
         "        print(json.dumps({'method': 'turn/started', 'params': {'turn': {'id': 't1'}}}), flush=True)\n"
         "        print(json.dumps({'method': 'item/commandExecution/requestApproval', 'id': 7, 'params': {}}), flush=True)\n"
         "    elif i == 7 and 'result' in msg:\n"
         "        print(json.dumps({'method': 'turn/completed', 'params': {'turn': {'id': 't1', 'status': 'completed'}}}), flush=True)\n"
         "        break\n"))
      (unwind-protect
          (progn
            (setq host (romacs-agent-index-tests--start-real-host dir socket script))
            (romacs-agent-index-tests--wait
             (lambda () (and (file-exists-p socket) (file-exists-p (expand-file-name "host.json" dir)))))
            (setq client (make-network-process :name "codex-client" :family 'local
                                               :service socket :noquery t :filter #'ignore))
            (process-send-string client "{\"attach\":{\"from\":0}}\n")
            (romacs-agent-index-tests--send-write client (romacs-mcp--object "method" "initialize" "id" "initialize:1"))
            (romacs-agent-index-tests--send-write client (romacs-mcp--object "method" "thread/start" "id" "thread/start:2"))
            (romacs-agent-index-tests--wait
             (lambda () (eq (romacs-agent-state (romacs-agent-index-session id)) 'idle)))
            (let ((meta (romacs-agent--read-json (expand-file-name "host.json" dir))))
              (should-not (eq (gethash "ring" meta) t))
              (should (stringp (gethash "hostRun" meta))))
            (should (equal (romacs-agent-model (romacs-agent-index-session id)) "gpt-5.4"))
            (romacs-agent-index-tests--send-write client (romacs-mcp--object "method" "turn/start" "id" "turn/start:3" "params" (romacs-mcp--object "input" [])))
            (romacs-agent-index-tests--wait
             (lambda () (eq (romacs-agent-state (romacs-agent-index-session id)) 'waiting-approval)))
            (let ((row (assoc id (plist-get (romacs-agent-index-window 16) :rows))))
              (should row)
              (should (equal (nth 2 row) "codex"))
              (should (equal (nth 8 row) "waiting-approval")))
            (should (eq (romacs-agent-summary-state-key (romacs-agent-summary id)) 'approval))
            (romacs-agent-index-tests--send-write client (romacs-mcp--object "id" 7 "result" (romacs-mcp--object "decision" "accept")))
            (romacs-agent-index-tests--wait (lambda () (not (process-live-p host))))
            (should (eq (romacs-agent-state (romacs-agent-index-session id)) 'ended)))
        (dolist (p (list client host)) (when (process-live-p p) (delete-process p)))))))

(ert-deftest romacs-agent-index-agy-host-row-without-sqlite ()
  "A real non-ring agy `romacs-agent-host' drives status.json and board rows with 0 SQLite."
  (romacs-agent-index-tests--with-no-sqlite
    (let* ((s (romacs-agent-index-tests--seed root 502 'agy 'idle :project "agy-live" :title "Agy live"))
           (id (romacs-agent-id s))
           (dir (romacs-agent-dir s))
           (socket (romacs-agent--host-socket id))
           (script (expand-file-name "mock-agy.py" root))
           (host nil) (client nil))
      (with-temp-file script
        (insert
         "import json, sys\n"
         "for raw in sys.stdin:\n"
         "    msg = json.loads(raw)\n"
         "    m = msg.get('method')\n"
         "    i = msg.get('id')\n"
         "    if m == 'initialize':\n"
         "        print(json.dumps({'jsonrpc': '2.0', 'id': i, 'result': {}}), flush=True)\n"
         "    elif m == 'session/new':\n"
         "        print(json.dumps({'jsonrpc': '2.0', 'id': i, 'result': {'sessionId': 'agy-1'}}), flush=True)\n"
         "    elif m == 'session/prompt':\n"
         "        print(json.dumps({'jsonrpc': '2.0', 'id': 'perm-1', 'method': 'session/request_permission', 'params': {}}), flush=True)\n"
         "    elif i == 'perm-1' and 'result' in msg:\n"
         "        print(json.dumps({'jsonrpc': '2.0', 'id': 'session/prompt:3', 'result': {'stopReason': 'end_turn'}}), flush=True)\n"
         "        break\n"))
      (unwind-protect
          (progn
            (setq host (romacs-agent-index-tests--start-real-host dir socket script))
            (romacs-agent-index-tests--wait
             (lambda () (and (file-exists-p socket) (file-exists-p (expand-file-name "host.json" dir)))))
            (setq client (make-network-process :name "agy-client" :family 'local
                                               :service socket :noquery t :filter #'ignore))
            (process-send-string client "{\"attach\":{\"from\":0}}\n")
            (romacs-agent-index-tests--send-write client (romacs-mcp--object "jsonrpc" "2.0" "method" "initialize" "id" "initialize:1"))
            (romacs-agent-index-tests--send-write client (romacs-mcp--object "jsonrpc" "2.0" "method" "session/new" "id" "session/new:2"))
            (romacs-agent-index-tests--wait
             (lambda () (eq (romacs-agent-state (romacs-agent-index-session id)) 'idle)))
            (let ((meta (romacs-agent--read-json (expand-file-name "host.json" dir))))
              (should-not (eq (gethash "ring" meta) t))
              (should (stringp (gethash "hostRun" meta))))
            (romacs-agent-index-tests--send-write client (romacs-mcp--object "jsonrpc" "2.0" "method" "session/prompt" "id" "session/prompt:3" "params" (romacs-mcp--object "prompt" [])))
            (romacs-agent-index-tests--wait
             (lambda () (eq (romacs-agent-state (romacs-agent-index-session id)) 'waiting-approval)))
            (let ((row (assoc id (plist-get (romacs-agent-index-window 16) :rows))))
              (should row)
              (should (equal (nth 2 row) "agy"))
              (should (equal (nth 8 row) "waiting-approval")))
            (should (eq (romacs-agent-summary-state-key (romacs-agent-summary id)) 'approval))
            (romacs-agent-index-tests--send-write client (romacs-mcp--object "jsonrpc" "2.0" "id" "perm-1" "result" (romacs-mcp--object "outcome" (romacs-mcp--object "optionId" "allow_once"))))
            (romacs-agent-index-tests--wait (lambda () (not (process-live-p host))))
            (should (eq (romacs-agent-state (romacs-agent-index-session id)) 'ended)))
        (dolist (p (list client host)) (when (process-live-p p) (delete-process p)))))))

(ert-deftest romacs-agent-index-reads-ring-sessions-without-sqlite ()
  "Validated status sessions (including markers and settled) read with 0 SQLite."
  (romacs-agent-index-tests--with-no-sqlite
    (romacs-agent-index-tests--seed root 1 'claude 'waiting-approval :id "s-ask" :title "Ring ask"
                                    :at 1700000100.5 :status "ask" :input 3 :done 4 :failed t)
    (romacs-agent-index-tests--seed root 2 'claude 'idle :id "s-settled" :at 1700000030 :settled -1
                                    :status "idle" :done 2)
    (romacs-agent-index-tests--seed root 3 'claude 'ended :id "s-reaped" :at 1700000020 :marker 'reaped
                                    :status "exited" :done 2)
    (romacs-agent-index-tests--seed root 4 'claude 'running :id "s-stopped" :at 1700000010 :marker 'stopped
                                    :status "running" :done 2)
    (let ((ask (romacs-agent-get "s-ask" t))
          (settled (romacs-agent-get "s-settled" t))
          (reaped (romacs-agent-get "s-reaped" t))
          (stopped (romacs-agent-get "s-stopped" t)))
      (should (eq (romacs-agent-state ask) 'waiting-approval))
      (should (romacs-agent-failed ask))
      (should (= (romacs-agent-input-seq ask) 3))
      (should (= (romacs-agent-done-seq ask) 4))
      (should (romacs-agent-settled-p settled))
      (should (eq (romacs-agent-state reaped) 'idle))
      (should (eq (romacs-agent-state stopped) 'ended))
      (should (= 4 (length (romacs-agent-summary nil)))))))

(ert-deftest romacs-agent-index-legacy-derived-and-notes-only-fallback-without-sqlite ()
  "Pre-ring dirs, notesOnly hosts, and mismatched harnesses derive cleanly with 0 SQLite."
  (romacs-agent-index-tests--with-no-sqlite
    (let ((unstarted (romacs-agent-index-tests--seed root 10 'claude 'unstarted :seen nil))
          (journal (romacs-agent-index-tests--seed root 11 'codex 'idle :journal t :at 1700000050))
          (stopped (romacs-agent-index-tests--seed root 12 'agy 'ended :journal t :marker 'stopped))
          (reaped (romacs-agent-index-tests--seed root 13 'agy 'idle :journal t :marker 'reaped))
          (cancelled (romacs-agent-index-tests--seed root 14 'claude 'ended :journal t :marker 'cancelled))
          (notes (romacs-agent-index-tests--seed root 15 'claude 'idle :status "ask" :notes-only t :journal t))
          (switched (romacs-agent-index-tests--seed root 16 'codex 'idle :status "ask" :status-harness 'claude :journal t)))
      (should (eq (romacs-agent-state (romacs-agent-index-session (romacs-agent-id unstarted))) 'unstarted))
      (let ((j (romacs-agent-index-session (romacs-agent-id journal))))
        (should (eq (romacs-agent-state j) 'idle))
        (should (= (romacs-agent-last-time j) 1700000050.0)))
      (should (eq (romacs-agent-state (romacs-agent-index-session (romacs-agent-id stopped))) 'ended))
      (should (eq (romacs-agent-state (romacs-agent-index-session (romacs-agent-id reaped))) 'idle))
      (should (eq (romacs-agent-state (romacs-agent-index-session (romacs-agent-id cancelled))) 'ended))
      ;; Notes-only and mismatched-harness stale status.json must NOT report ask.
      (should (eq (romacs-agent-state (romacs-agent-index-session (romacs-agent-id notes))) 'idle))
      (should (eq (romacs-agent-state (romacs-agent-index-session (romacs-agent-id switched))) 'idle)))))

(ert-deftest romacs-agent-index-board-window-and-auto-grow-without-sqlite ()
  "Initial board paint stays bounded with no `more-sessions' row and auto-grows near end."
  (romacs-agent-index-tests--with-no-sqlite
    (dotimes (i 20)
      (romacs-agent-index-tests--seed
       root i (pcase (mod i 3) (0 'claude) (1 'codex) (_ 'agy)) 'idle
       :project (format "proj-%02d" i)
       :title (if (= i 1) "needle-oldest-active" (format "Session %02d" i))
       :at (+ 1700000000.0 (* i 60.0)) :status "idle" :done 2))
    (let ((romacs-agent-board-window-limit 4) (resolved 0))
      (cl-letf* ((orig (symbol-function 'romacs--agent-rows-one))
                 ((symbol-function 'romacs--agent-rows-one)
                  (lambda (&rest args) (cl-incf resolved) (apply orig args))))
        (with-temp-buffer
          (romacs-agent-board-mode)
          (romacs-agent-board--redraw t)
          (should (and (> resolved 0) (<= resolved 12)))
          (should (> romacs-agent-board--more-sessions 0))
          (should (= 4 (length (romacs-list-shown-rows))))
          (should-not (romacs-list--find 'more-sessions))
          (goto-char (point-max))
          (forward-line -1)
          (let ((this-command 'romacs-list-next))
            (romacs-agent-board--maybe-grow))
          (should (= 8 romacs-agent-board--window-size))
          (should (= 8 (length (romacs-list-shown-rows))))
          (setq romacs-agent-board--words '("needle-oldest-active"))
          (romacs-agent-board--redraw)
          (should (romacs-list--find (romacs-agent-index-tests--id 1))))))))

(ert-deftest romacs-agent-index-request-retries-with-loaded-and-parked-sessions ()
  (romacs-agent-index-tests--with-no-sqlite
    (let* ((root (romacs-agent--state-root))
           (older (romacs-agent-index-tests--seed root 1 'codex 'idle :parent "p" :request "r"))
           (newer (romacs-agent-index-tests--seed root 2 'codex 'idle :parent "p" :request "r"))
           (id (romacs-agent-id newer)))
      (should (equal (romacs-agent-index-requested "p" "r") id))
      (puthash id newer romacs-agent--sessions)
      (should (equal (romacs-agent-index-requested "p" "r") (romacs-agent-id older)))
      (should (equal (romacs--agent-rows-requested root "p" "r" (list id)) (romacs-agent-id older)))
      ;; A start can finish before the worker hands its answer back.
      (let ((romacs-agent-requested-functions
             (list (lambda (_parent _request)
                     (romacs-agent--index newer)
                     (romacs-agent-id older)))))
        (should (eq newer (romacs-agent-requested "p" "r")))))))

(ert-deftest romacs-agent-index-ids-since-requested-quiet-and-settle ()
  "Statx ids/prefix/since, requested lookup, quiet-p, and settle work with 0 SQLite."
  (romacs-agent-index-tests--with-no-sqlite
    (let* ((s1 (romacs-agent-index-tests--seed
                root 1 'claude 'idle :id "aa000001-0000-4000-8000-000000000001"
                :at 1700000010 :status "idle" :done 7 :numbered 7))
           (s2 (romacs-agent-index-tests--seed
                root 2 'codex 'idle :id "bb000002-0000-4000-8000-000000000002"
                :parent "aa000001-0000-4000-8000-000000000001" :request "req-77"
                :at 1700000020 :status "idle" :done 3 :numbered 3))
           (d1 (romacs-agent-dir s1)) (d2 (romacs-agent-dir s2)))
      (should (= 2 (hash-table-count (romacs-agent-index-ids))))
      (should (equal (romacs-agent-index-prefixed-ids "bb00") '("bb000002-0000-4000-8000-000000000002")))
      (should (equal (romacs-agent-index-requested "aa000001-0000-4000-8000-000000000001" "req-77")
                     "bb000002-0000-4000-8000-000000000002"))
      (should (eql (romacs-agent-index-quiet-p d1) 7))
      (should (romacs-agent-settle-recorded "aa000001-0000-4000-8000-000000000001"))
      (should (eq (romacs-agent-index-quiet-p d1) 'settled))
      (let* ((place (cdr (romacs-agent-index-since nil))) (disk-sec (car place)))
        (should-not (car (romacs-agent-index-since place)))
        (set-file-times (expand-file-name "status.json" d2) (seconds-to-time (+ disk-sec 10)))
        (should (equal (car (romacs-agent-index-since place))
                       '("bb000002-0000-4000-8000-000000000002")))))))

(ert-deftest romacs-agent-index-request-id-survives-loading ()
  (pcase-dolist (`(,current ,legacy) '(("client" nil) ("client" "old") (:null "old") (17 "old")))
    (romacs-agent-index-tests--with-no-sqlite
      (let* ((session (romacs-agent-index-tests--seed (romacs-agent--state-root) 1 'claude 'idle
                                                     :parent "lead" :request current))
             (id (romacs-agent-id session))
             (options (romacs-agent--options-object (romacs-agent-options session))))
        (should (equal (gethash "clientRequestId" options) current))
        (when legacy (puthash "request" legacy options))
        (romacs-agent--manifest-put session "options" options)
        (should-not (romacs-agent-requested "lead" "old"))
        (let ((found (romacs-agent-requested "lead" "client"))
              (loaded (romacs-agent-get id)))
          (should loaded)
          (should (eq found (and (stringp current) loaded)))
          (should (eq found (romacs-agent-requested "lead" "client")))
          (should-not (romacs-agent-requested "lead" "old"))
          (should (equal (plist-get (romacs-agent-options loaded) :request)
                         (and (stringp current) current))))))))

(ert-deftest romacs-agent-index-order-follows-activity-after-rename ()
  "Renaming an older thread does not reorder it ahead of newer activity."
  (romacs-agent-index-tests--with-no-sqlite
    (let* ((old (romacs-agent-index-tests--seed root 20 'codex 'idle :status "idle" :at 1700000001 :project "old"))
           (_new (romacs-agent-index-tests--seed root 21 'agy 'idle :status "idle" :at 1700001000 :project "new")))
      (puthash (romacs-agent-id old) old romacs-agent--sessions)
      (romacs-agent-rename (romacs-agent-id old) "Renamed without new work")
      (remhash (romacs-agent-id old) romacs-agent--sessions)
      (with-temp-buffer
        (romacs-agent-board-mode)
        (romacs-agent-board--redraw t)
        (should (equal (cl-loop for row in (romacs-list-shown-rows)
                                when (eq (plist-get row :kind) 'thread) collect (plist-get row :cwd))
                       (list (expand-file-name "/work/new") (expand-file-name "/work/old"))))))))

(ert-deftest romacs-agent-index-window-keeps-waiting-child-and-older-waiting-root ()
  "Attention-first window returns waiting children and older waiting roots; default board stays root-only."
  (romacs-agent-index-tests--with-no-sqlite
    (let* ((parent (romacs-agent-index-tests--seed root 30 'claude 'idle :settled -1 :status "idle" :project "waiting"))
           (child (romacs-agent-index-tests--seed root 31 'codex 'waiting-approval :status "ask" :project "waiting"
                                                  :parent (romacs-agent-id parent)))
           (ask (romacs-agent-index-tests--seed root 32 'agy 'waiting-approval :status "ask" :project "needs-approval"
                                                :at 1699999000))
           (procs (list (romacs-agent-index-tests--socket child) (romacs-agent-index-tests--socket ask))))
      (unwind-protect
          (progn
            (dotimes (i 65)
              (romacs-agent-index-tests--seed root (+ i 100) 'claude 'idle :status "idle"
                                              :project "recent" :at (+ 1700000100 i)))
            (let ((windowed (romacs-agent-summary nil romacs-agent-log-local 64)))
              (should (eq (romacs-agent-summary-state-key
                           (cl-find (romacs-agent-id child) windowed
                                    :key #'romacs-agent-summary-id :test #'equal))
                          'approval)))
            (with-temp-buffer
              (romacs-agent-board-mode)
              (romacs-agent-board--redraw t)
              (let ((order (cl-loop for row in (romacs-list-shown-rows)
                                    when (eq (plist-get row :kind) 'thread) collect (plist-get row :cwd))))
                (should-not (cl-find (romacs-agent-id child) (romacs-list-shown-rows)
                                     :key (lambda (r) (plist-get r :id)) :test #'equal))
                (should (equal (car order) (expand-file-name "/work/needs-approval"))))))
        (mapc #'delete-process procs)))))

(ert-deftest romacs-agent-index-watcher-and-archive-gate ()
  "Polling detects external stop markers; ordinary board skips archive and SQLite."
  (romacs-agent-index-tests--with-no-sqlite
    (let* ((s (romacs-agent-index-tests--seed root 33 'claude 'idle :status "idle"))
           (id (romacs-agent-id s))
           (romacs-agent-service--list (romacs-agent-service--list-make))
           (romacs-agent-service--dirty nil) (romacs-agent-service--peers nil)
           (romacs-agent-service--store-place nil) (romacs-agent-service--whole-at (float-time))
           (romacs-agent-service--refresh-timer nil))
      (romacs-agent-service--catch-up)
      (let ((romacs-agent-event-functions nil)
            (romacs-agent--summaries (make-hash-table :test #'equal)))
        (romacs-agent-stop s))
      (cl-letf (((symbol-function 'romacs-agent-service--listening-p) (lambda () t)))
        (unwind-protect
            (progn
              (romacs-agent-service--poll)
              (romacs-agent-service--refresh)
              (when (fboundp 'romacs-agent-service--reconcile-ids)
                (romacs-agent-service--reconcile-ids))
              (romacs-agent-service--refresh)
              (let ((row (gethash id (romacs-agent-service--list-rows romacs-agent-service--list))))
                (should (equal (gethash "state" row) "ended")))
              (should (eq (romacs-agent-summary-state (romacs-agent-summary id)) 'ended)))
          (when (timerp romacs-agent-service--refresh-timer)
            (cancel-timer romacs-agent-service--refresh-timer)))))
    (let ((romacs-agent-history--listing
           (list (list :path (expand-file-name "ext.jsonl" root) :harness 'claude :config-dir root
                       :id (romacs-agent-index-tests--id 99) :title "External" :cwd "/work/ext" :mtime 1700000000))))
      (with-temp-buffer
        (romacs-agent-board-mode)
        (romacs-agent-board--redraw t)
        (should-not (romacs-list--find "/work/ext"))))))

(ert-deftest romacs-agent-index-window-fills-past-settled-slice ()
  "Window fill filters settled roots in one Rust scan and preserves display-time order."
  (romacs-agent-index-tests--with-no-sqlite
    (romacs-agent-index-tests--seed root 700 'claude 'idle :status "idle" :at 1700000000 :project "older-unsettled")
    (dotimes (i 193)
      (romacs-agent-index-tests--seed root (+ i 701) 'claude 'idle :status "idle" :settled -1
                                      :at (+ 1700000010 i) :project (format "settled-%03d" i)))
    (let ((scans 0))
      (cl-letf* ((orig (symbol-function 'romacs--agent-rows-candidates))
                 ((symbol-function 'romacs--agent-rows-candidates)
                  (lambda (&rest args) (cl-incf scans) (apply orig args))))
        (with-temp-buffer
          (romacs-agent-board-mode)
          (romacs-agent-board--redraw t)
          (let ((projects (cl-loop for row in (romacs-list-shown-rows)
                                   when (eq (plist-get row :kind) 'thread) collect (plist-get row :cwd))))
            (should (= scans 1))
            (should (equal projects (list (expand-file-name "/work/older-unsettled"))))
            (should (= romacs-agent-board--more-sessions 0))))))))

(ert-deftest romacs-agent-index-pre-ring-display-time-and-host-watermark ()
  "Pre-ring window sorts by displayed time (created vs journal), and host.json advances watermark."
  (romacs-agent-index-tests--with-no-sqlite
    (let* ((active (romacs-agent-index-tests--seed root 900 'codex 'idle :at 1700000900 :journal t))
           (active-id (romacs-agent-id active)))
      (dotimes (i 64)
        (let ((old (romacs-agent-index-tests--seed root i 'codex 'unstarted :at (+ 1700000000 i) :seen nil)))
          (set-file-times (expand-file-name "manifest.json" (romacs-agent-dir old))
                          (seconds-to-time (+ 1710000000 i)))))
      (let ((rows (plist-get (romacs-agent-index-window 64) :rows)))
        (should (equal active-id (caar rows))))
      (let* ((place (cdr (romacs-agent-index-since nil)))
             (dir (romacs-agent-dir active))
             (host-file (expand-file-name "host.json" dir))
             (status-file (expand-file-name "status.json" dir))
             (tie-time (seconds-to-time (+ (car place) 10))))
        (romacs-agent--write-json host-file (romacs-mcp--object "hostRun" "tie-run"))
        (set-file-times host-file tie-time)
        (let ((after-host (romacs-agent-index-since place)))
          (should (member active-id (car after-host)))
          (romacs-agent--write-json status-file (romacs-mcp--object "harness" "codex" "hostRun" "tie-run" "state" "starting"))
          (set-file-times status-file tie-time)
          (let ((after-status (romacs-agent-index-since (cdr after-host))))
            (should (member active-id (car after-status)))
            (should-not (car (romacs-agent-index-since (cdr after-status))))))))))

;; A scan that waits: other turns load and unload sessions meanwhile.
(ert-deftest romacs-agent-index-window-lists-sessions-loaded-while-it-waits-once ()
  ;; Meanwhile "b", passed over as loaded, is unloaded and "a", a
  ;; candidate, loaded; during the second scan "c", its row already taken,
  ;; is loaded.  Each session is listed once, a loaded one as loaded.
  (let* ((romacs-agent--sessions (make-hash-table :test #'equal))
         (romacs-agent-summary--window-more 0)
         (row (lambda (id at) (list id nil "claude" nil nil nil "/p/" nil "idle" at nil nil 0
                                    nil nil nil 0 nil nil nil nil 0 nil)))
         (rows (mapcar (lambda (id) (cons id (funcall row id (if (equal id "b") 2 1)))) '("a" "b" "c" "d")))
         (scans nil))
    (puthash "b" (romacs-agent--make :id "b") romacs-agent--sessions)
    (cl-letf (((symbol-function 'romacs-agent--state-root) #'ignore)
              ((symbol-function 'romacs-agent-index-one) (lambda (id) (cdr (assoc id rows))))
              ((symbol-function 'romacs--agent-rows-candidates)
               (lambda (_root loaded offset &rest _)
                 (push (cons offset loaded) scans)
                 (if (= offset 0)
                     (progn (remhash "b" romacs-agent--sessions)
                            (puthash "a" (romacs-agent--make :id "a") romacs-agent--sessions)
                            (list :recent (list (list "a") (list "c")) :more 1 :total 3))
                   (puthash "c" (romacs-agent--make :id "c") romacs-agent--sessions)
                   (list :recent (list (list "d")) :more 0)))))
      (let ((entries (romacs-agent-summary--own nil 3)))
        (should (equal (reverse scans) '((0 "b") (2 "b"))))
        (should (equal (sort (mapcar (lambda (entry) (cons (car entry) (romacs-agent-p (cadr entry)))) entries)
                             (lambda (x y) (string< (car x) (car y))))
                       '(("a" . t) ("b") ("c" . t) ("d"))))
        (should (= romacs-agent-summary--window-more 0))))))

(ert-deftest romacs-agent-index-unloaded-lists-sessions-loaded-while-it-waits-once ()
  ;; The whole scan waits; meanwhile "b", passed over as loaded, is
  ;; unloaded and "a", read as a row, is loaded.  The rows are those of
  ;; the sessions unloaded once it is answered, newest first, PARENT's alone.
  (let* ((romacs-agent--sessions (make-hash-table :test #'equal))
         (romacs-agent-summary--window-more 0)
         (row (lambda (id at parent) (list id nil "claude" nil nil nil "/p/" parent "idle" at nil nil 0
                                           nil nil nil 0 nil nil nil nil 0 nil nil nil nil)))
         (rows (list (cons "a" (funcall row "a" 4 "p")) (cons "b" (funcall row "b" 3 "p"))
                     (cons "c" (funcall row "c" 2 "p")) (cons "d" (funcall row "d" 5 "q"))))
         (scans nil))
    (cl-flet ((reset () (clrhash romacs-agent--sessions)
                (puthash "b" (romacs-agent--make :id "b") romacs-agent--sessions)))
      (cl-letf (((symbol-function 'romacs-agent--state-root) #'ignore)
                ((symbol-function 'romacs-agent-index-one) (lambda (id) (cdr (assoc id rows))))
                ((symbol-function 'romacs--agent-rows-all)
                 (lambda (_root parent loaded)
                   (push (cons parent loaded) scans)
                   (remhash "b" romacs-agent--sessions)
                   (puthash "a" (romacs-agent--make :id "a") romacs-agent--sessions)
                   (mapcar (lambda (id) (cdr (assoc id rows)))
                           (pcase parent ("p" '("a" "c")) ("q" '("d")) (_ '("d" "a" "c")))))))
        (reset)
        (should (equal (mapcar #'car (romacs-agent-index-unloaded "p")) '("b" "c")))
        (reset)
        (should (equal (mapcar #'car (romacs-agent-index-unloaded "q")) '("d")))
        (reset)
        (should (equal (sort (mapcar (lambda (entry) (cons (car entry) (romacs-agent-p (cadr entry))))
                                     (romacs-agent-summary--own nil))
                             (lambda (x y) (string< (car x) (car y))))
                       '(("a" . t) ("b") ("c") ("d"))))
        (should (equal (reverse scans) '(("p" "b") ("q" "b") (nil "b"))))))))

(defun romacs-agent-index-tests--write-parity-script (path)
  "Write Python protocol fixture driving Claude, Codex, and agy parity cases to PATH."
  (with-temp-file path
    (insert
     "import json, sys, time\n"
     "mode = sys.argv[1]\n"
     "emit = lambda obj: print(json.dumps(obj), flush=True)\n"
     "if mode == 'exec':\n"
     "    emit({'type': 'thread.started', 'thread_id': 'exec-1'})\n"
     "    emit({'type': 'turn.started'})\n"
     "    time.sleep(0.2)\n"
     "    emit({'type': 'turn.failed', 'error': {'message': 'exec boom'}})\n"
     "    sys.exit(1)\n"
     "if mode == 'claude-ring':\n"
     "    emit({'type': 'system', 'subtype': 'init', 'session_id': 'cl-1', 'model': 'claude-haiku'})\n"
     "prompts = []\n"
     "for raw in sys.stdin:\n"
     "    m = json.loads(raw)\n"
     "    meth, ident = m.get('method'), m.get('id')\n"
     "    if mode == 'claude-ring':\n"
     "        if m.get('type') == 'user':\n"
     "            if sys.argv[2:] == ['hold']: continue\n"
     "            emit({'type': 'result', 'subtype': 'success', 'is_error': False, 'result': 'ok'})\n"
     "            break\n"
     "    elif meth == 'initialize': emit({'jsonrpc': '2.0', 'id': ident, 'result': {}})\n"
     "    elif meth == 'thread/start': emit({'id': ident, 'result': {'thread': {'id': 'th-1'}, 'model': 'gpt-5.4'}})\n"
     "    elif meth == 'session/new':\n"
     "        if mode == 'agy-auth': emit({'jsonrpc': '2.0', 'id': ident, 'error': {'code': -32000, 'message': 'auth_required'}})\n"
     "        else: emit({'jsonrpc': '2.0', 'id': ident, 'result': {'sessionId': 'agy-1'}})\n"
     "    elif meth == 'turn/start':\n"
     "        emit({'method': 'turn/started', 'params': {'turn': {'id': 't1'}}})\n"
     "        if mode == 'codex-plan':\n"
     "            emit({'method': 'item/completed', 'params': {'item': {'id': 'p1', 'type': 'plan', 'text': '1. Plan'}, 'turnId': 't1'}})\n"
     "            emit({'method': 'turn/completed', 'params': {'turn': {'id': 't1', 'status': 'completed'}}})\n"
     "        elif mode == 'codex-fail':\n"
     "            emit({'method': 'turn/completed', 'params': {'turn': {'id': 't1', 'status': 'failed', 'error': {'message': 'app boom'}}}})\n"
     "        elif mode == 'codex-ok':\n"
     "            emit({'method': 'turn/completed', 'params': {'turn': {'id': 't1', 'status': 'completed'}}})\n"
     "    elif meth == 'session/prompt':\n"
     "        prompts.append(ident)\n"
     "        if mode == 'agy-fail': emit({'jsonrpc': '2.0', 'id': ident, 'result': {'stopReason': 'error'}})\n"
     "        elif mode == 'agy-ok': emit({'jsonrpc': '2.0', 'id': ident, 'result': {'stopReason': 'end_turn'}})\n"
     "        elif mode == 'agy-steer' and len(prompts) == 2:\n"
     "            emit({'jsonrpc': '2.0', 'id': prompts[0], 'result': {'stopReason': 'cancelled'}})\n"
     "    elif meth == 'fixture/finish': emit({'jsonrpc': '2.0', 'id': prompts[-1], 'result': {'stopReason': 'end_turn'}})\n"
     "    elif meth == 'fixture/exit': break\n")))

(defun romacs-agent-index-tests--fold (dir)
  "Fold DIR's journal through the standard Lisp drivers for parity checking."
  (let (
        (copy (romacs-agent-replay-copy
               (romacs-agent--of-manifest dir (romacs-agent--read-json (expand-file-name "manifest.json" dir)))
               nil)))
    (romacs-agent--read-journal copy (lambda (rec) (romacs-agent-replay-record copy rec)))
    copy))

(defun romacs-agent-index-tests--rpc (client method id &rest params)
  "Send a JSON-RPC request for METHOD and ID with PARAMS over CLIENT."
  (romacs-agent-index-tests--send-write
   client (romacs-mcp--object "jsonrpc" "2.0" "method" method "id" id
                              "params" (apply #'romacs-mcp--object params))))

(defun romacs-agent-index-tests--assert-parity (id dir label)
  "Assert unloaded disk row for ID matches folded DIR journal on state/failure/plan/key."
  (let ((row (romacs-agent-get id t))
        (summary (romacs-agent-summary id))
        (fold (romacs-agent-index-tests--fold dir)))
    (ert-info ((format "parity case %s: row=(%S fail=%S offer=%S key=%S) fold=(%S fail=%S offer=%S key=%S)"
                       label (romacs-agent-state row) (romacs-agent-failed row)
                       (romacs-agent-plan-offer-waits row) (romacs-agent-summary-state-key summary)
                       (romacs-agent-state fold) (romacs-agent-failed fold)
                       (romacs-agent-plan-offer-waits fold) (romacs-agent-ui--state-key fold)))
      (should (eq (romacs-agent-state row) (romacs-agent-state fold)))
      (should (eq (and (romacs-agent-failed row) t) (and (romacs-agent-failed fold) t)))
      (should (eq (and (romacs-agent-plan-offer-waits row) t) (and (romacs-agent-plan-offer-waits fold) t)))
      (should (eq (romacs-agent-summary-state-key summary) (romacs-agent-ui--state-key fold))))))

(ert-deftest romacs-agent-index-status-matches-lisp-fold-parity ()
  "Table-driven parity: real `romacs-agent-host' status matches Lisp fold across harnesses."
  (romacs-agent-index-tests--with-no-sqlite
    (let ((script (expand-file-name "parity-child.py" root))
          (program (or (romacs-agent--program "romacs-agent-host")
                       (ert-fail "romacs-agent-host binary not found on PATH")))
          (cases '((codex-ok codex "codex-ok" nil)
                   (codex-plan codex "codex-plan" t)
                   (codex-plan-mode codex "codex-plan" t)
                   (codex-fail codex "codex-fail" nil)
                   (codex-exec codex "exec" nil)
                   (agy-ok agy "agy-ok" nil)
                   (agy-steer agy "agy-steer" nil)
                   (agy-auth agy "agy-auth" nil)
                   (agy-fail agy "agy-fail" nil)
                   (claude-ring claude "claude-ring" nil))))
      (romacs-agent-index-tests--write-parity-script script)
      (cl-loop for (name harness mode plan) in cases
               for idx from 800
               do (let* ((s (romacs-agent-index-tests--seed root idx harness 'idle :seen 0))
                         (id (romacs-agent-id s))
                         (dir (romacs-agent-dir s))
                         (sock (romacs-agent--host-socket id))
                         (log (expand-file-name (format "claude-%d.jsonl" idx) root))
                         (input (expand-file-name (format "exec-%d.in" idx) root))
                         (host nil) (client nil))
                    (when plan
                      (let* ((mf (expand-file-name "manifest.json" dir))
                             (doc (romacs-agent--read-json mf)))
                        (puthash "plan" t (gethash "options" doc))
                        (romacs-agent--write-json mf doc)))
                    (make-directory (file-name-directory sock) t)
                    (unwind-protect
                        (pcase name
                          ('codex-exec
                           (with-temp-file input (insert "one shot"))
                           (setq host (make-process :name "parity-exec" :noquery t :connection-type 'pipe
                                                    :command (list program "--dir" dir "--socket" sock
                                                                   "--input" input "--" "python3" "-u" script mode)))
                           (romacs-agent-index-tests--wait (lambda () (not (process-live-p host))))
                           (romacs-agent-index-tests--assert-parity id dir name))
                          ('claude-ring
                           (with-temp-file log)
                           (setq host (make-process :name "parity-ring" :noquery t :connection-type 'pipe
                                                    :command (list program "--dir" dir "--socket" sock
                                                                   "--ring" "--log" log "--" "python3" "-u" script mode)))
                           (romacs-agent-index-tests--wait
                            (lambda () (and (file-exists-p sock) (file-exists-p (expand-file-name "host.json" dir)))))
                           (setq client (make-network-process :name "parity-cli" :family 'local :service sock :noquery t :filter #'ignore))
                           (process-send-string client "{\"attach\":{\"from\":0}}\n")
                           (romacs-agent-index-tests--wait (lambda () (eq 'idle (romacs-agent-state (romacs-agent-get id t)))))
                           (romacs-agent-index-tests--send-write
                            client (romacs-mcp--object "type" "user" "uuid" "000000aa-1111-4111-8111-0000000000aa"
                                                       "message" (romacs-mcp--object "role" "user" "content" "hi")))
                           (romacs-agent-index-tests--wait (lambda () (not (process-live-p host))))
                           (should (eq 'ended (romacs-agent-state (romacs-agent-get id t))))
                           (should-not (romacs-agent-failed (romacs-agent-get id t))))
                          (_
                           (setq host (make-process :name "parity-host" :noquery t :connection-type 'pipe
                                                    :command (list program "--dir" dir "--socket" sock
                                                                   "--" "python3" "-u" script mode)))
                           (romacs-agent-index-tests--wait
                            (lambda () (and (file-exists-p sock) (file-exists-p (expand-file-name "host.json" dir)))))
                           (setq client (make-network-process :name "parity-cli" :family 'local :service sock :noquery t :filter #'ignore))
                           (process-send-string client "{\"attach\":{\"from\":0}}\n")
                           (romacs-agent-index-tests--rpc client "initialize" "initialize:1"
                                                          "capabilities" (romacs-mcp--object "experimentalApi" t))
                           (if (eq harness 'codex)
                               (romacs-agent-index-tests--rpc client "thread/start" "thread/start:2")
                             (romacs-agent-index-tests--rpc client "session/new" "session/new:2"))
                           (pcase name
                             ('agy-auth
                              (romacs-agent-index-tests--wait (lambda () (eq 'unstarted (romacs-agent-state (romacs-agent-get id t)))))
                              (romacs-agent-index-tests--assert-parity id dir name))
                             ('agy-steer
                              (romacs-agent-index-tests--wait (lambda () (eq 'idle (romacs-agent-state (romacs-agent-get id t)))))
                              (romacs-agent-index-tests--rpc client "session/prompt" "session/prompt:3" "prompt" [])
                              (romacs-agent-index-tests--wait (lambda () (eq 'running (romacs-agent-state (romacs-agent-get id t)))))
                              (let ((first-seq (gethash "turnSeq" (romacs-agent--read-json (expand-file-name "status.json" dir)))))
                                (romacs-agent-index-tests--rpc client "session/prompt" "session/prompt:4" "prompt" [])
                                (romacs-agent-index-tests--wait
                                 (lambda () (> (gethash "seq" (romacs-agent--read-json (expand-file-name "status.json" dir))) (1+ first-seq))))
                                (romacs-agent-index-tests--assert-parity id dir 'agy-steer-interim)
                                (romacs-agent-index-tests--rpc client "fixture/finish" "fixture/finish:5")
                                (romacs-agent-index-tests--wait (lambda () (eq 'idle (romacs-agent-state (romacs-agent-get id t)))))
                                (romacs-agent-index-tests--assert-parity id dir 'agy-steer-done)))
                             ('codex-plan-mode
                              (romacs-agent-index-tests--wait (lambda () (eq 'idle (romacs-agent-state (romacs-agent-get id t)))))
                              (romacs-agent-index-tests--rpc client "turn/start" "turn/start:3" "input" [])
                              (romacs-agent-index-tests--wait
                               (lambda () (integerp (gethash "planOffer" (romacs-agent--read-json (expand-file-name "status.json" dir))))))
                              (let ((live (romacs-agent-get id t))
                                    (romacs-agent--held-notes (make-hash-table :test #'equal)))
                                (setf (romacs-agent-connection live) client)
                                (romacs-agent-set-mode live "untrusted readOnly user")
                                (romacs-agent-set-plan live t)
                                (romacs-agent-index-tests--wait
                                 (lambda () (not (gethash "planOffer" (romacs-agent--read-json (expand-file-name "status.json" dir))))))
                                (romacs-agent-index-tests--assert-parity id dir name)))
                             (_
                              (romacs-agent-index-tests--wait (lambda () (eq 'idle (romacs-agent-state (romacs-agent-get id t)))))
                              (if (eq harness 'codex)
                                  (romacs-agent-index-tests--rpc client "turn/start" "turn/start:3" "input" [])
                                (romacs-agent-index-tests--rpc client "session/prompt" "session/prompt:3" "prompt" []))
                              (romacs-agent-index-tests--wait
                               (lambda () (> (or (gethash "doneSeq" (romacs-agent--read-json (expand-file-name "status.json" dir))) 0) 0)))
                              (romacs-agent-index-tests--assert-parity id dir name)))))
                      (dolist (p (list client host)) (when (process-live-p p) (delete-process p)))))))))

(ert-deftest romacs-agent-index-dead-host-resolves-ended-for-all-harnesses ()
  "SIGKILL on a live supervisor resolves busy rows to `ended' across all harnesses despite stale sockets."
  (romacs-agent-index-tests--with-no-sqlite
    (let ((script (expand-file-name "dead-child.py" root))
          (program (or (romacs-agent--program "romacs-agent-host")
                       (ert-fail "romacs-agent-host binary not found on PATH"))))
      (romacs-agent-index-tests--write-parity-script script)
      (cl-loop for (harness mode extras) in `((codex "hold" nil) (agy "hold" nil)
                                              (claude "claude-ring" ("--ring" "--log" ,(expand-file-name "d.jsonl" root))))
               for idx from 850
               do (let* ((s (romacs-agent-index-tests--seed root idx harness 'idle :seen 0))
                         (id (romacs-agent-id s))
                         (dir (romacs-agent-dir s))
                         (sock (romacs-agent--host-socket id))
                         (host nil) (client nil))
                    (when (eq harness 'claude) (with-temp-file (nth 2 extras)))
                    (make-directory (file-name-directory sock) t)
                    (unwind-protect
                        (progn
                          (setq host (make-process :name "dead-host" :noquery t :connection-type 'pipe
                                                   :command (append (list program "--dir" dir "--socket" sock)
                                                                    extras
                                                                    (list "--" "python3" "-u" script mode "hold"))))
                          (romacs-agent-index-tests--wait
                           (lambda () (and (file-exists-p sock) (file-exists-p (expand-file-name "host.json" dir)))))
                          (setq client (make-network-process :name "dead-cli" :family 'local :service sock :noquery t :filter #'ignore))
                          (process-send-string client "{\"attach\":{\"from\":0}}\n")
                          (unless (eq harness 'claude)
                            (romacs-agent-index-tests--rpc client "initialize" "initialize:1"
                                                          "capabilities" (romacs-mcp--object "experimentalApi" t))
                            (romacs-agent-index-tests--rpc client (if (eq harness 'codex) "thread/start" "session/new")
                                                           (if (eq harness 'codex) "thread/start:2" "session/new:2")))
                          (romacs-agent-index-tests--wait (lambda () (eq 'idle (romacs-agent-state (romacs-agent-get id t)))))
                          (pcase harness
                            ('claude (romacs-agent-index-tests--send-write
                                      client (romacs-mcp--object "type" "user" "uuid" "000000aa-1111-4111-8111-0000000000bb"
                                                                 "message" (romacs-mcp--object "role" "user" "content" "hold"))))
                            ('codex (romacs-agent-index-tests--rpc client "turn/start" "turn/start:3" "input" []))
                            ('agy (romacs-agent-index-tests--rpc client "session/prompt" "session/prompt:3" "prompt" [])))
                          (romacs-agent-index-tests--wait (lambda () (eq 'running (romacs-agent-state (romacs-agent-get id t)))))
                          (let ((romacs-agent-service--list (romacs-agent-service--list-make))
                                (peer (romacs-agent-rpc-make nil (romacs-agent-service--peer-make)))
                                (romacs-agent-service--peers nil)
                                (romacs-agent-service--dirty nil)
                                (romacs-agent-service--whole-at (float-time))
                                (romacs-agent-service--refresh-timer nil)
                                (romacs-agent-service--idle-timer nil))
                            (setq romacs-agent-service--peers (list peer))
                            (romacs-agent-service--watch peer (romacs-agent-rpc-object))
                            (signal-process (process-id host) 9)
                            (romacs-agent-index-tests--wait (lambda () (not (process-live-p host))))
                            (should (file-exists-p sock))
                            (romacs-agent-service--reconcile-ids)
                            (romacs-agent-service--refresh)
                            (let ((served (gethash id (romacs-agent-service--list-rows romacs-agent-service--list))))
                              (should (equal (gethash "state" served) "ended")))
                            (should (eq 'ended (romacs-agent-state (romacs-agent-get id t))))))
                      (dolist (p (list client host)) (when (process-live-p p) (delete-process p)))))))))

(provide 'romacs-agent-index-tests)
;;; romacs-agent-index-tests.el ends here
