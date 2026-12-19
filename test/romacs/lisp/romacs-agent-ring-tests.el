;;; romacs-agent-ring-tests.el --- Live ring host, whole-turn join, and interleaving -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; End-to-end ERT tests for memory-only whole-turn ring hosts
;; (`romacs-agent-host --ring'), exact logEnd boundary joins, drop-on-evidence,
;; unified open/reattach/gap refill preserving draft and window position,
;; per-segment mixed history, and seeded interleaving invariants.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'json)
(require 'romacs-agent)
(require 'romacs-agent-kept)
(require 'romacs-agent-fold)
(require 'romacs-agent-log)
(require 'romacs-agent-history)
(require 'romacs-agent-board)
(require 'romacs-agent-store)
(require 'romacs-agent-test-stored)
(require 'romacs-agent-events)
(require 'romacs-test-socket)

(defun romacs-agent-ring-tests--host ()
  "Path to `romacs-agent-host' when it supports `--ring', or nil."
  (when-let* ((host (romacs-agent--found-program "romacs-agent-host")))
    (with-temp-buffer
      (call-process host nil t nil)
      (and (search-backward "--ring" nil t) host))))

(defun romacs-agent-ring-tests--wait (pred &optional timeout what)
  "Wait up to TIMEOUT seconds until PRED returns non-nil."
  (let ((deadline (+ (float-time) (or timeout 10.0))))
    (while (and (not (funcall pred)) (< (float-time) deadline))
      (accept-process-output nil 0.05))
    (or (funcall pred) (ert-fail (list 'timeout (or what "condition"))))))

(defun romacs-agent-ring-tests--write-claude-log (path turns)
  "Write Claude JSONL TURNS (list of `(UUID PROMPT MSG-ID REPLY)') to PATH."
  (make-directory (file-name-directory path) t)
  (let ((parent nil) (lines nil))
    (pcase-dolist (`(,uuid ,prompt ,mid ,reply) turns)
      (let ((auuid (concat uuid "-a")))
        (push (json-serialize
               (romacs-mcp--object
                "type" "user" "uuid" uuid "parentUuid" (or parent :null)
                "sessionId" "native-1" "cwd" "/tmp/proj" "timestamp" "2026-12-01T00:00:00Z"
                "message" (romacs-mcp--object "role" "user" "content" prompt)))
              lines)
        (push (json-serialize
               (romacs-mcp--object
                "type" "assistant" "uuid" auuid "parentUuid" uuid
                "sessionId" "native-1" "cwd" "/tmp/proj" "timestamp" "2026-12-01T00:00:01Z"
                "message" (romacs-mcp--object
                           "id" mid "role" "assistant" "model" "claude-test"
                           "content" (vector (romacs-mcp--object "type" "text" "text" reply)))))
              lines)
        (setq parent auuid)))
    (with-temp-file path
      (insert (mapconcat #'identity (nreverse lines) "\n") "\n"))))

(defun romacs-agent-ring-tests--write-harness (path script)
  "Write executable Python harness SCRIPT to PATH."
  (with-temp-file path (insert script))
  (set-file-modes path #o755))

(defun romacs-agent-ring-tests--start-host (host dir sock extra argv)
  "Spawn HOST for DIR on SOCK with EXTRA flags and harness ARGV."
  (apply #'start-process "romacs-ring-test-host" nil host
         (append (list "--dir" dir "--socket" sock
                       "--note" "{\"type\":\"run\",\"harness\":\"claude\",\"provider\":\"claude\"}")
                 extra (cons "--" argv))))

(defun romacs-agent-ring-tests--count (needle text)
  "Count non-overlapping occurrences of NEEDLE in TEXT."
  (let ((pos 0) (n 0) (step (max 1 (length needle))))
    (while (setq pos (string-search needle text pos))
      (setq n (1+ n) pos (+ pos step)))
    n))

(defun romacs-agent-ring-tests--assert-once-in-order (text tokens)
  "Assert every token in TOKENS appears exactly once in TEXT, in strict order."
  (let ((prev -1))
    (dolist (tok tokens)
      (let ((count (romacs-agent-ring-tests--count tok text))
            (pos (string-search tok text)))
        (unless (= count 1)
          (ert-fail (list 'count-mismatch :token tok :count count :text text)))
        (unless (and pos (> pos prev))
          (ert-fail (list 'order-mismatch :token tok :pos pos :prev prev :text text)))
        (setq prev pos)))))

(defconst romacs-agent-ring-tests--control-script
  "import json, select, sys
from pathlib import Path

log, control, native = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3]
past, pending, current = 'prior-a', {}, None

def emit(out):
    print(json.dumps(out, separators=(',', ':')), flush=True)

def assistant(msg, blocks, parent, uuid_suffix='-uuid'):
    return {'type': 'assistant', 'uuid': msg + uuid_suffix, 'parentUuid': parent,
            'message': {'id': msg, 'role': 'assistant', 'content': blocks}}

def append_lines(records):
    global past
    log.parent.mkdir(parents=True, exist_ok=True)
    with log.open('a', encoding='utf-8') as f:
        for rec in records:
            print(json.dumps(rec, separators=(',', ':')), file=f)
    for rec in records:
        if rec.get('uuid'):
            past = rec['uuid']

def delta(text):
    emit({'type': 'stream_event', 'event': {'type': 'content_block_delta', 'index': 0,
          'delta': {'type': 'text_delta', 'text': text}}})

def command(action):
    if action == 'result':
        emit({'type': 'result', 'subtype': 'success', 'is_error': False, 'result': 'ok'})
    elif action == 'abort':
        emit({'type': 'result', 'subtype': 'error_during_execution', 'is_error': True, 'errors': ['interrupted']})
    elif action.startswith('flush-'):
        append_lines(pending[action.removeprefix('flush-')])
    elif action in ('partial-mid', 'partial-ordinal'):
        mode = action.removeprefix('partial-')
        user, reply = pending[mode]
        pref = assistant(reply['message']['id'], [{'type': 'thinking', 'thinking': 'durable-prefix-' + mode}],
                         user['uuid'], '-thinking')
        append_lines([user, pref])
    elif action in ('late-mid', 'late-ordinal'):
        mode = action.removeprefix('late-')
        append_lines(pending[mode][1:])
    elif action == 'ask':
        emit({'type': 'control_request', 'request_id': 'pending-question',
              'request': {'subtype': 'can_use_tool', 'tool_name': 'Bash',
                          'input': {'command': 'echo fixture'}}})
    elif action == 'log-prefix':
        ans = assistant('m-durable', [{'type': 'text', 'text': 'prefix only'}], current)
        append_lines([pending['durable'][0], ans])
    elif action == 'ring-fuller':
        ans = assistant('m-durable', [{'type': 'text', 'text': 'prefix only then actual suffix arrived'}], current)
        emit(ans)
    elif action == 'finish-detached':
        ans = assistant('m-detached-finish', [{'type': 'text', 'text': 'reply-detached-finish'}], current)
        pending['detached-finish'] = [pending['detached-finish'][0], ans]
        emit(ans)
        emit({'type': 'result', 'subtype': 'success', 'is_error': False, 'result': 'ok'})
    elif action == 'exit':
        raise SystemExit(9)
    (control / (action + '.done')).touch()

def prompt(obj):
    global current
    text = obj['message']['content']
    current = obj['uuid']
    user = {**obj, 'parentUuid': past, 'timestamp': '2026-12-01T00:00:00Z', 'sessionId': native}
    if text == 'durable':
        pending[text] = [user]
        (control / 'durable-prompt.done').touch()
        return
    if text == 'detached-finish':
        pending[text] = [user]
        (control / 'detached-prompt.done').touch()
        return
    if text in ('mid', 'ordinal'):
        reply = assistant('m-' + text, [{'type': 'text', 'text': 'reply-' + text}], current)
        reply['parentUuid'] = reply['uuid'] + '-thinking'
        pending[text] = [user, reply]
        if text == 'mid':
            emit({'type': 'stream_event', 'event': {'type': 'message_start', 'message': {'id': 'm-mid'}}})
        delta('reply-' + text)
        return
    if text == 'thinking':
        t_rec = assistant('m-thinking', [{'type': 'thinking', 'thinking': 'review distinct thought'}], current, '-t')
        a_rec = assistant('m-thinking', [{'type': 'text', 'text': 'reply-thinking'}], t_rec['uuid'], '-a')
        pending[text] = [user, t_rec, a_rec]
        emit(t_rec)
        emit(a_rec)
        return
    reply = assistant('m-' + text, [{'type': 'text', 'text': 'reply-' + text}], current)
    pending[text] = [user, reply]
    if text == 'race':
        append_lines([user, reply])
        (control / 'race-prompt.done').touch()
    emit(reply)

emit({'type': 'system', 'subtype': 'init', 'session_id': native, 'model': 'claude-test'})
while True:
    # write-region briefly creates a .#NAME.go lock beside the command.
    for marker in sorted(control.glob('[!.]*.go')):
        marker.unlink()
        command(marker.stem)
    if select.select([sys.stdin], [], [], 0.02)[0]:
        # Do not read the next prompt into a buffer select cannot see.
        line = sys.stdin.buffer.raw.readline()
        if not line:
            break
        obj = json.loads(line)
        if obj.get('type') == 'user':
            prompt(obj)
"
  "Controllable mock Claude harness for live-ring regression tests.")

(defun romacs-agent-ring-tests--send-prompt (session text &optional uuid)
  "Write a Claude user prompt TEXT (with optional UUID) to SESSION's host."
  (process-send-string
   (romacs-agent-connection session)
   (concat (json-serialize
            (romacs-mcp--object "write"
                                (json-serialize
                                 (romacs-mcp--object "type" "user" "uuid" (or uuid (concat "u-" text))
                                                     "message" (romacs-mcp--object "role" "user" "content" text)))))
           "\n")))

(defun romacs-agent-ring-tests--action (control action)
  "Trigger ACTION in CONTROL directory and wait for its completion marker."
  (let ((done (expand-file-name (concat action ".done") control)))
    (when (file-exists-p done) (delete-file done))
    (write-region "" nil (expand-file-name (concat action ".go") control) nil 'silent)
    (romacs-agent-ring-tests--wait (lambda () (file-exists-p done)) 5 action)))

(defun romacs-agent-ring-tests--snap-has (session marker)
  "Whether SESSION's ring snapshot records contain MARKER."
  (cl-some (lambda (rec) (string-search marker (json-serialize rec)))
           (plist-get (romacs-agent--fetch-ring session) :records)))

(defun romacs-agent-ring-tests--drop (session)
  "Disconnect SESSION's attachment without scheduling an automatic reconnect."
  (cl-letf (((symbol-function 'romacs-agent--reattach-later) #'ignore))
    (let ((p (romacs-agent-connection session)))
      (when (process-live-p p) (delete-process p))
      (romacs-agent-ring-tests--wait
       (lambda () (not (process-live-p (romacs-agent-connection session)))) 5 "disconnect"))))

(defun romacs-agent-ring-tests--chat-text (buffer)
  "Return the transcript body of chat BUFFER."
  (with-current-buffer buffer
    (buffer-substring-no-properties (point-min) romacs-agent-log--end)))

(defun romacs-agent-ring-tests--board-open (id)
  "Open session ID through the board's normal path."
  (save-window-excursion
    (romacs-agent-board--open-row (list :kind 'thread :summary (romacs-agent-summary--make :id id)))))

(defun romacs-agent-ring-tests--with-live (cap fn)
  "Run FN with a live ring host (optional CAP) and controllable mock harness."
  (unless (romacs-agent-ring-tests--host) (ert-skip "no ring host"))
  (let* ((host (romacs-agent-ring-tests--host))
         (root (make-temp-file "romacs-ring-reg-" t))
         (run (romacs-test-socket-directory "rreg"))
         (cfg (expand-file-name "claude-cfg" root))
         (control (expand-file-name "control" root))
         (script (expand-file-name "harness.py" root))
         (id "a6171100-1111-4111-8111-111111111111")
         (native "a6172200-1111-4111-8111-111111111111")
         (log (expand-file-name (concat "projects/-test/" native ".jsonl") cfg))
         (process-environment (append (list (concat "HOME=" root)
                                            (concat "XDG_STATE_HOME=" root "/state")
                                            (concat "XDG_RUNTIME_DIR=" run))
                                      process-environment))
         (romacs-agent--sessions (make-hash-table :test #'equal))
         (romacs-agent-log--chats (make-hash-table :test #'equal))
         (romacs-agent-approval-policy 'ask)

         (romacs-agent-store--db nil)
         (romacs-agent-approval-policy 'ask)
         (romacs-agent-board-source romacs-agent-log-local)
         (dir (expand-file-name id (romacs-agent--state-root)))
         (sock (romacs-agent--host-socket id))
         (proc nil))
    (unwind-protect
        (progn
          (make-directory dir t)
          (make-directory control)
          (make-directory (file-name-directory sock) t)
          (romacs-agent-ring-tests--write-harness script (concat "#!/usr/bin/env python3\n"
                                                                 romacs-agent-ring-tests--control-script))
          (romacs-agent-ring-tests--write-claude-log log '(("prior" "known prior prompt" "m-prior" "known prior reply")))
          (romacs-agent--write-json
           (expand-file-name "manifest.json" dir)
           (romacs-mcp--object "id" id "harness" "claude" "provider" "claude" "cwd" root
                               "configDir" cfg "title" "ring reg" "titleAuto" :false
                               "harnessSession" native
                               "segments" (vector (romacs-mcp--object "harness" "claude" "configDir" cfg "id" native))
                               "argv" [] "options" (romacs-mcp--object)))
          (setq proc (romacs-agent-ring-tests--start-host
                      host dir sock
                      (list "--ring" "--log" log)
                      (list "python3" script log control native)))
          (romacs-agent-ring-tests--wait (lambda () (file-exists-p sock)) 5 "socket")
          (let ((session (romacs-agent--load dir)))
            (romacs-agent-ring-tests--wait (lambda () (romacs-agent-caught-up session)) 5 "attach")
            (funcall fn (list :id id :native native :dir dir :cfg cfg :log log
                              :control control :proc proc :session session :root root))))
      (maphash (lambda (_ b) (when (buffer-live-p b) (kill-buffer b))) romacs-agent-log--chats)
      (when-let* ((s (romacs-agent-loaded id)) (p (romacs-agent-connection s)))
        (when (process-live-p p) (delete-process p)))
      (when (process-live-p proc) (delete-process proc))
      (when (cdr romacs-agent-store--db) (ignore-errors (sqlite-close (cdr romacs-agent-store--db))))
      (delete-directory root t)
      (delete-directory run t))))

(ert-deftest romacs-agent-ring-launch-uses-ring-for-claude-and-codex ()
  "Claude and Codex launch with `--ring'; agy writes `journal.jsonl'."
  (let* ((root (make-temp-file "romacs-ring-cmd-" t))
         (process-environment (cons (concat "HOME=" root) process-environment)))
    (unwind-protect
        (let* ((claude (romacs-agent--make :id "aaaaaaaa-0000-4000-8000-000000000001"
                                           :harness 'claude :provider "claude" :cwd "/tmp/proj"
                                           :dir root :seq 42
                                           :host-socket (expand-file-name "c.sock" root)))
               (codex (romacs-agent--make :id "bbbbbbbb-0000-4000-8000-000000000002"
                                          :harness 'codex :provider "codex" :cwd "/tmp/proj"
                                          :dir root :seq 5
                                          :host-socket (expand-file-name "x.sock" root)))
               (agy (romacs-agent--make :id "cccccccc-0000-4000-8000-000000000003"
                                        :harness 'agy :provider "agy" :cwd "/tmp/proj"
                                        :dir root :seq 9
                                        :host-socket (expand-file-name "a.sock" root)))
               (claude-cmd (romacs-agent--host-command claude '("claude") nil nil))
               (codex-cmd (romacs-agent--host-command codex '("codex") nil nil))
               (agy-cmd (romacs-agent--host-command agy '("agy") nil nil))
               (non-ring-cmd (cl-letf (((symbol-function 'romacs-agent--ring-launch-p) #'ignore))
                               (romacs-agent--host-command codex '("codex") nil nil))))
          (should (member "--ring" claude-cmd))
          (should (member "--log" claude-cmd))
          (should (equal (cadr (member "--seq-floor" claude-cmd)) "42"))
          (should-not (member "--store" claude-cmd))
          (should (member "--ring" codex-cmd))
          (should-not (member "--store" codex-cmd))
          (should-not (member "--ring" agy-cmd))
          (should-not (member "--store" agy-cmd))
          (should-not (member "--ring" non-ring-cmd))
          ;; Imported, its records go on in its journal past SQLite's.
          (should-not (member "--store" non-ring-cmd))
          (should (equal (cadr (member "--seq-floor" non-ring-cmd)) "5")))
      (delete-directory root t))))

(ert-deftest romacs-agent-ring-chat-joins-log-and-live-stream-without-duplicates ()
  "Opening a live ring chat bounds log strictly before the active turn and streams live."
  (skip-unless (romacs-agent-ring-tests--host))
  (let* ((host (romacs-agent-ring-tests--host))
         (root (make-temp-file "romacs-ring-live-" t))
         (run (romacs-test-socket-directory "ring"))
         (process-environment (append (list (concat "HOME=" root)
                                            (concat "XDG_STATE_HOME=" root "/state")
                                            (concat "XDG_RUNTIME_DIR=" run))
                                      process-environment))
         (romacs-agent--sessions (make-hash-table :test #'equal))
         (romacs-agent-log--chats (make-hash-table :test #'equal))
         (romacs-agent-approval-policy 'ask)
         (id "11111111-1111-4111-8111-111111111111")
         (native "22222222-2222-4222-8222-222222222222")
         (dir (expand-file-name id (romacs-agent--state-root)))
         (sock (romacs-agent--host-socket id))
         (log (expand-file-name (format ".claude/projects/-tmp-proj/%s.jsonl" native) root))
         (script (expand-file-name "fake.py" root))
         (proc nil) (chat nil))
    (unwind-protect
        (progn
          (make-directory dir t)
          (make-directory (file-name-directory sock) t)
          (romacs-agent-ring-tests--write-claude-log
           log '(("u-1" "old question one" "m-1" "old answer one")
                 ("u-2" "old question two" "m-2" "old answer two")))
          (romacs-agent--write-json
           (expand-file-name "manifest.json" dir)
           (romacs-mcp--object
            "id" id "harness" "claude" "provider" "claude" "cwd" "/tmp/proj"
            "title" "live-ring" "titleAuto" :false "harnessSession" native
            "segments" (vector (romacs-mcp--object "harness" "claude" "configDir" :null "id" native))
            "argv" [] "options" (romacs-mcp--object)))
          (romacs-agent-ring-tests--write-harness
           script
           (concat "#!/usr/bin/env python3\n"
                   "import json, sys\n"
                   "log_path = sys.argv[1]\n"
                   "print(json.dumps({'type':'system','subtype':'init','session_id':'" native "'}), flush=True)\n"
                   "for line in sys.stdin:\n"
                   "    obj = json.loads(line)\n"
                   "    if obj.get('type') != 'user':\n"
                   "        continue\n"
                   "    content = obj.get('message', {}).get('content', '')\n"
                   "    if content == 'finish':\n"
                   "        print(json.dumps({'type':'stream_event','event':{'type':'content_block_delta','index':0,'delta':{'type':'text_delta','text':' tail-chunk'}}}), flush=True)\n"
                   "        print(json.dumps({'type':'assistant','uuid':'a-4','message':{'id':'m-live','role':'assistant','content':[{'type':'text','text':'live-head tail-chunk'}]}}), flush=True)\n"
                   "        print(json.dumps({'type':'result','subtype':'success','is_error':False,'result':'done'}), flush=True)\n"
                   "        break\n"
                   "    # Write u-live to log too so exact boundary cuts strictly before u-live.\n"
                   "    with open(log_path, 'a') as f:\n"
                   "        f.write(json.dumps({'type':'user','uuid':'u-live','parentUuid':'u-2-a','sessionId':'" native "','cwd':'/tmp/proj','timestamp':'2026-12-01T00:00:02Z','message':{'role':'user','content':'live prompt'}}) + '\\n')\n"
                   "    print(json.dumps({'type':'stream_event','event':{'type':'message_start','message':{'id':'m-live'}}}), flush=True)\n"
                   "    print(json.dumps({'type':'stream_event','event':{'type':'content_block_delta','index':0,'delta':{'type':'text_delta','text':'live-head'}}}), flush=True)\n"))
          (setq proc (romacs-agent-ring-tests--start-host
                      host dir sock (list "--ring" "--log" log) (list "python3" script log)))
          (romacs-agent-ring-tests--wait (lambda () (file-exists-p sock)) 5 "socket")
          (let ((session (romacs-agent--load dir)))
            (romacs-agent-ring-tests--wait (lambda () (romacs-agent-caught-up session)) 5 "attach")
            (should-not (file-exists-p (expand-file-name "journal.jsonl" dir)))
            (should (file-exists-p (expand-file-name "status.json" dir)))
            (romacs-agent-ring-tests--send-prompt session "live prompt" "u-live")
            (romacs-agent-ring-tests--wait (lambda () (romacs-agent-ring-tests--snap-has session "live-head")) 5 "ring")
            (setq chat (romacs-agent-show session '(display-buffer-same-window)))
            (romacs-agent-ring-tests--assert-once-in-order
             (romacs-agent-ring-tests--chat-text chat)
             '("old answer one" "old answer two" "live prompt" "live-head"))
            (romacs-agent-ring-tests--send-prompt session "finish" "u-finish")
            (romacs-agent-ring-tests--wait
             (lambda () (string-search "tail-chunk" (romacs-agent-ring-tests--chat-text chat))) 5 "tail")
            (romacs-agent-ring-tests--assert-once-in-order
             (romacs-agent-ring-tests--chat-text chat)
             '("old answer one" "old answer two" "live prompt" "live-head" "tail-chunk"))
            (should-not (file-exists-p (expand-file-name "journal.jsonl" dir)))))
      (when (buffer-live-p chat) (kill-buffer chat))
      (when (process-live-p proc) (delete-process proc))
      (delete-directory root t)
      (delete-directory run t))))

(ert-deftest romacs-agent-ring-late-flushed-turn-stays-visible-at-both-joins ()
  "LR-01: A completed turn flushed late stays visible while idle and during the next turn."
  (romacs-agent-ring-tests--with-live
   nil
   (lambda (ctx)
     (let ((session (plist-get ctx :session))
           (control (plist-get ctx :control))
           (id (plist-get ctx :id)))
       (romacs-agent-ring-tests--send-prompt session "first")
       (romacs-agent-ring-tests--wait (lambda () (romacs-agent-ring-tests--snap-has session "reply-first")) 5 "reply-first")
       (romacs-agent-ring-tests--action control "result")
       (romacs-agent-ring-tests--wait
        (lambda () (equal (gethash "state" (plist-get (romacs-agent--fetch-ring session) :meta)) "idle")) 5 "idle")
       (let ((idle (romacs-agent-ring-tests--board-open id)))
         (romacs-agent-ring-tests--assert-once-in-order
          (romacs-agent-ring-tests--chat-text idle) '("known prior reply" "reply-first"))
         (kill-buffer idle))
       (romacs-agent-ring-tests--send-prompt session "second")
       (romacs-agent-ring-tests--wait (lambda () (romacs-agent-ring-tests--snap-has session "reply-second")) 5 "reply-second")
       (romacs-agent-ring-tests--action control "flush-first")
       (let ((active (romacs-agent-ring-tests--board-open id)))
         (romacs-agent-ring-tests--assert-once-in-order
          (romacs-agent-ring-tests--chat-text active)
          '("known prior reply" "reply-first" "reply-second")))))))

(ert-deftest romacs-agent-ring-thinking-block-drawn-once-across-join ()
  "LR-01a: Completed thinking + text message with shared msg_id draws once."
  (romacs-agent-ring-tests--with-live
   nil
   (lambda (ctx)
     (let ((session (plist-get ctx :session))
           (control (plist-get ctx :control))
           (id (plist-get ctx :id)))
       (romacs-agent-ring-tests--send-prompt session "thinking")
       (romacs-agent-ring-tests--wait (lambda () (romacs-agent-ring-tests--snap-has session "review distinct thought")) 5 "thought")
       ;; Check before flush (ring only) and after flush + result (log only).
       (let ((mid (romacs-agent-ring-tests--board-open id)))
         (romacs-agent-ring-tests--assert-once-in-order
          (romacs-agent-ring-tests--chat-text mid) '("known prior reply" "review distinct thought" "reply-thinking"))
         (kill-buffer mid))
       (romacs-agent-ring-tests--action control "flush-thinking")
       (romacs-agent-ring-tests--action control "result")
       (romacs-agent-ring-tests--wait
        (lambda () (equal (gethash "state" (plist-get (romacs-agent--fetch-ring session) :meta)) "idle")) 5 "idle")
       (let ((after (romacs-agent-ring-tests--board-open id)))
         (romacs-agent-ring-tests--assert-once-in-order
          (romacs-agent-ring-tests--chat-text after)
          '("known prior reply" "review distinct thought" "reply-thinking")))))))

(ert-deftest romacs-agent-ring-log-prefix-does-not-hide-fuller-ring-message ()
  "LR-01a: Exact turn boundary cuts before the active turn so a log prefix never hides fuller ring text."
  (romacs-agent-ring-tests--with-live
   nil
   (lambda (ctx)
     (let ((session (plist-get ctx :session))
           (control (plist-get ctx :control))
           (id (plist-get ctx :id)))
       (romacs-agent-ring-tests--send-prompt session "durable")
       (romacs-agent-ring-tests--wait (lambda () (file-exists-p (expand-file-name "durable-prompt.done" control))) 5 "prompt")
       (romacs-agent-ring-tests--action control "log-prefix")
       (romacs-agent-ring-tests--action control "ring-fuller")
       (romacs-agent-ring-tests--wait (lambda () (romacs-agent-ring-tests--snap-has session "actual suffix arrived")) 5 "fuller")
       (let ((chat (romacs-agent-ring-tests--board-open id)))
         (romacs-agent-ring-tests--assert-once-in-order
          (romacs-agent-ring-tests--chat-text chat)
          '("known prior reply" "prefix only then actual suffix arrived")))))))

(ert-deftest romacs-agent-ring-reattach-shows-detached-completed-turn-and-keeps-draft ()
  "LR-01b: Reattach refills an open chat with a detached unflushed turn and keeps draft and scroll."
  (romacs-agent-ring-tests--with-live
   nil
   (lambda (ctx)
     (let ((session (plist-get ctx :session))
           (control (plist-get ctx :control))
           (id (plist-get ctx :id)))
       (let ((chat (romacs-agent-ring-tests--board-open id))
             (win (selected-window))
             saved-pos)
         (set-window-buffer win chat)
         (with-current-buffer chat
           (romacs-agent-log--edit-draft (lambda () (goto-char (point-max)) (insert "keep-this-draft")))
           (goto-char (point-min))
           (should (search-forward "known prior reply" nil t))
           (setq saved-pos (match-beginning 0))
           (set-window-point win saved-pos))
         (romacs-agent-ring-tests--send-prompt session "detached-finish")
         (romacs-agent-ring-tests--wait
          (lambda ()
            (when-let* ((snap (romacs-agent--fetch-ring session)))
              (and (cl-some (lambda (r) (hash-table-p (gethash "in" r))) (plist-get snap :records))
                   (>= (romacs-agent-seq session) (gethash "seq" (plist-get snap :meta))))))
          5 "prompt recorded")
         (romacs-agent-ring-tests--drop session)
         ;; The host can record input before the harness consumes it.
         (romacs-agent-ring-tests--wait
          (lambda () (file-exists-p (expand-file-name "detached-prompt.done" control)))
          5 "detached prompt received")
         (romacs-agent-ring-tests--action control "finish-detached")
         (romacs-agent-ring-tests--wait (lambda () (romacs-agent-ring-tests--snap-has session "reply-detached-finish")) 5 "retained")
         (romacs-agent--connect session 0 t)
         (romacs-agent-ring-tests--wait (lambda () (romacs-agent-caught-up session)) 5 "reconnect")
         (romacs-agent-ring-tests--assert-once-in-order
          (romacs-agent-ring-tests--chat-text chat)
          '("known prior reply" "❯ detached-finish" "reply-detached-finish"))
         (with-current-buffer chat
           (should (equal (romacs-agent-log--draft-raw) "keep-this-draft"))
           (should (<= (abs (- (window-point win) saved-pos)) 2))))))))

(ert-deftest romacs-agent-ring-cross-run-paging-and-missing-log-open-journal ()
  "LR-04: Paging across 3 paged runs keeps oldest segments; missing logs and unpaged rows open journal."
  (romacs-agent-ring-tests--with-live
   nil
   (lambda (ctx)
     (let* ((session (plist-get ctx :session))
            (dir (plist-get ctx :dir))
            (cfg (plist-get ctx :cfg))
            (id (plist-get ctx :id))
            (native (plist-get ctx :native))
            (log-dir (file-name-directory (plist-get ctx :log)))
            (older "a6173300-1111-4111-8111-111111111111")
            (oldest "a6174400-1111-4111-8111-111111111111")
            (romacs-agent-history-page '(1 500 1))
            (segments (list (list :harness 'claude :config-dir cfg :id "missing-old-claude")
                            (list :harness 'claude :config-dir cfg :id oldest)
                            (list :harness 'agy :config-dir cfg :id "older-agy")
                            (list :harness 'claude :config-dir cfg :id older)
                            (list :harness 'codex :config-dir cfg :id "later-codex")
                            (list :harness 'claude :config-dir cfg :id native))))
       (romacs-agent-ring-tests--write-claude-log
        (expand-file-name (concat older ".jsonl") log-dir)
        (cl-loop for i from 1 to 4 collect (list (format "u-old-%d" i) "middle prompt"
                                                 (format "m-old-%d" i) (format "middle reply %d" i))))
       (romacs-agent-ring-tests--write-claude-log
        (expand-file-name (concat oldest ".jsonl") log-dir)
        '(("u-oldest" "oldest prompt" "m-oldest" "oldest-run reply")))
       (let ((m (romacs-agent--manifest-of session)))
         (puthash "segments" (romacs-agent--segments-object segments) m)
         (romacs-agent--write-json (expand-file-name "manifest.json" dir) m))
       (romacs-agent--set-segments session segments)
       (let ((chat (romacs-agent-ring-tests--board-open id)))
         (with-current-buffer chat
           (let ((n 0))
             (while (and romacs-agent-log--from (< (cl-incf n) 30))
               (romacs-agent-log-earlier)))
           (should-not romacs-agent-log--from)
           (romacs-agent-ring-tests--assert-once-in-order
            (romacs-agent-ring-tests--chat-text chat)
            '("earlier Claude log missing: open the journal view"
              "oldest-run reply" "earlier Agy log missing: open the journal view"
              "middle reply 1" "middle reply 4"
              "earlier Codex log missing: open the journal view" "known prior reply"))
           ;; RET on the journal placeholder opens the journal view cleanly.
           (goto-char (point-min))
           (should (search-forward "earlier Codex log missing: open the journal view" nil t))
           (backward-char 4)
           (let ((jbuf (save-window-excursion (romacs-agent-log-open))))
             (should (buffer-live-p jbuf))
             (kill-buffer jbuf))))))))

(ert-deftest romacs-agent-ring-quiet-watcher-wakes-on-unattached-ring-ask ()
  "LR-06 (quiet watcher): An unloaded quiet ring session wakes when status.json reports an ask."
  (romacs-agent-ring-tests--with-live
   nil
   (lambda (ctx)
     (let (
           (romacs-agent--quiet (make-hash-table :test #'equal))
           (romacs-agent--quiet-timer nil)
           (session (plist-get ctx :session))
           (dir (plist-get ctx :dir))
           (id (plist-get ctx :id)))
       (unwind-protect
           (progn
             (romacs-agent-test-old-records session nil)
             (setf (romacs-agent-state session) 'idle)
             (romacs-agent-ring-tests--wait
              (lambda () (integerp (romacs-agent-index-quiet-p dir))) 5 "quiet idle")
             (should (integerp (romacs-agent-index-quiet-p dir)))
             (romacs-agent-ring-tests--drop session)
             (remhash id romacs-agent--sessions)
             (should (romacs-agent--unloaded-p dir))
             (should (gethash id romacs-agent--quiet))
             (romacs-agent-ring-tests--action (plist-get ctx :control) "ask")
             (romacs-agent-ring-tests--wait
              (lambda () (romacs-agent-ring-tests--snap-has session "pending-question")) 5 "ask in ring")
             (romacs-agent--quiet-tick)
             (let ((loaded (romacs-agent-loaded id)))
               (should loaded)
               (romacs-agent-ring-tests--wait (lambda () (romacs-agent-caught-up loaded)) 5 "reattach")
               (should (gethash "pending-question" (romacs-agent-approvals loaded)))))
         (romacs-agent--quiet-stop))))))

(ert-deftest romacs-agent-ring-warm-desktop-restore-fills-from-live-ring-not-row ()
  "LR-06 (warm view): Desktop restore fills from log pages plus live ring, never a SQLite row."
  (romacs-agent-ring-tests--with-live
   nil
   (lambda (ctx)
     (let ((session (plist-get ctx :session))
           (id (plist-get ctx :id)))
       (romacs-agent-ring-tests--send-prompt session "first")
       (romacs-agent-ring-tests--wait (lambda () (romacs-agent-ring-tests--snap-has session "reply-first")) 5 "wire reply")
       (should (romacs-agent-index-session id))
       (romacs-agent-ring-tests--drop session)
       (remhash id romacs-agent--sessions)
       (let* ((draft "unsent fixture draft")
              (chat (romacs-agent-log-desktop-restore nil nil (list :session id :draft draft))))
         (should (bufferp chat))
         (with-current-buffer chat (romacs-agent-log--ensure-filled))
         (should (string-search "reply-first" (romacs-agent-ring-tests--chat-text chat)))
         (should (with-current-buffer chat (string-search draft (buffer-string)))))))))

(ert-deftest romacs-agent-ring-kept-prompt-not-replayed-after-delete-fails ()
  "A ring has no durable journal to prove a message was already sent."
  (romacs-agent-ring-tests--with-live
   nil
   (lambda (ctx)
     (let* ((session (plist-get ctx :session)) (id (plist-get ctx :id))
            (dir (plist-get ctx :dir)) (control (plist-get ctx :control))
            (save (symbol-function 'romacs-agent-store--queued-write-file))
            (writes 0) warnings
            (romacs-agent-input-functions (cons (lambda (&rest _) (cl-incf writes)) romacs-agent-input-functions)))
       (should (process-get (romacs-agent-connection session) 'ring-host))
       ;; This harness speaks after its first prompt.
       (romacs-agent-ring-tests--send-prompt session "prime")
       (romacs-agent-ring-tests--wait (lambda () (romacs-agent-ring-tests--snap-has session "reply-prime")) 5 "prime")
       (romacs-agent-ring-tests--action control "result")
       (romacs-agent-ring-tests--wait
        (lambda () (and (romacs-agent--ready-p session) (eq (romacs-agent-state session) 'idle))) 5 "ready")
       (cl-letf (((symbol-function 'romacs-agent-store--queued-write-file)
                  (lambda (path items)
                    (if items (funcall save path items) (error "Disk full")))))
         (romacs-agent-send-later session "first")
         (romacs-agent-ring-tests--wait (lambda () (romacs-agent-ring-tests--snap-has session "reply-first")) 5 "reply"))
       (should (= writes 1))
       (should (equal (mapcar #'car (romacs-agent-store-queued id)) '("first")))
       (romacs-agent-ring-tests--action control "result")
       (romacs-agent-ring-tests--wait
        (lambda () (equal (gethash "state" (plist-get (romacs-agent--fetch-ring session) :meta)) "idle")) 5 "idle")
       (should-not (file-exists-p (expand-file-name "journal.jsonl" dir)))
       (let ((romacs-agent-event-functions
              (cons (lambda (_s event) (when (plist-get event :unsure) (push event warnings)))
                    romacs-agent-event-functions)))
         (dotimes (_ 2)
           (romacs-agent-ring-tests--drop session)
           (remhash id romacs-agent--sessions)
           (setq session (romacs-agent--load dir))
           (romacs-agent-ring-tests--wait (lambda () (romacs-agent-caught-up session)) 5 "reattach")
           (should (= writes 1))
           (should-not (romacs-agent-queue session))
           (should (equal (mapcar #'car (romacs-agent-store-queued id)) '("first")))))
       (should (= (length warnings) 2))))))

(ert-deftest romacs-agent-ring-cold-attach-and-exit-preserve-resume ()
  "LR-07: Cold-attaching to an idle ring host preserves --resume after exit via the non-empty log."
  (romacs-agent-ring-tests--with-live
   nil
   (lambda (ctx)
     (let ((session (plist-get ctx :session))
           (dir (plist-get ctx :dir))
           (id (plist-get ctx :id))
           (control (plist-get ctx :control)))
       (romacs-agent-ring-tests--send-prompt session "first")
       (romacs-agent-ring-tests--wait (lambda () (romacs-agent-ring-tests--snap-has session "reply-first")) 5 "reply")
       (romacs-agent-ring-tests--action control "flush-first")
       (romacs-agent-ring-tests--action control "result")
       (romacs-agent-ring-tests--wait
        (lambda () (equal (gethash "state" (plist-get (romacs-agent--fetch-ring session) :meta)) "idle")) 5 "idle")
       (romacs-agent-ring-tests--drop session)
       (remhash id romacs-agent--sessions)
       (setq session (romacs-agent--load dir))
       (romacs-agent-ring-tests--wait (lambda () (romacs-agent-caught-up session)) 5 "cold attach")
       (write-region "" nil (expand-file-name "exit.go" control) nil 'silent)
       (romacs-agent-ring-tests--wait (lambda () (not (process-live-p (plist-get ctx :proc)))) 5 "exited")
       (romacs-agent-ring-tests--wait (lambda () (not (process-live-p (romacs-agent-connection session)))) 5 "closed")
       (let ((argv nil))
         (cl-letf (((symbol-function 'romacs-agent--check-resume) #'ignore)
                   ((symbol-function 'romacs-agent--launch) (lambda (_ args &rest _) (setq argv args)))
                   ((symbol-function 'romacs-agent--attach) #'ignore))
           (romacs-agent-resume session))
         (should (member "--resume" argv)))))))

(ert-deftest romacs-agent-ring-sigkill-marks-unreachable-session-ended ()
  "SIGKILL: Reloading a ring session whose socket refuses and pid is gone marks it ended."
  (romacs-agent-ring-tests--with-live
   nil
   (lambda (ctx)
     (let* ((session (plist-get ctx :session))
            (dir (plist-get ctx :dir))
            (id (plist-get ctx :id))
            (proc (plist-get ctx :proc))
            (child (gethash "harness" (romacs-agent--read-json (expand-file-name "host.json" dir)))))
       (romacs-agent-ring-tests--send-prompt session "first")
       (romacs-agent-ring-tests--wait (lambda () (romacs-agent-ring-tests--snap-has session "reply-first")) 5 "wire reply")
       (signal-process (process-id proc) 'SIGKILL)
       (romacs-agent-ring-tests--wait (lambda () (not (process-live-p proc))) 5 "host killed")
       (when (integerp child) (ignore-errors (signal-process child 'SIGKILL)))
       (romacs-agent-ring-tests--wait (lambda () (not (process-live-p (romacs-agent-connection session)))) 5 "disconnect")
       (should (equal (gethash "state" (romacs-agent--read-status session)) "running"))
       (remhash id romacs-agent--sessions)
       (setq session (romacs-agent--load dir))
       (should (eq (romacs-agent-state session) 'ended))))))

(ert-deftest romacs-agent-ring-idle-snapshot-bounds-concurrent-append ()
  "LR3-01: Idle snapshot returns an exact byte logEnd so concurrent appends never duplicate."
  (romacs-agent-ring-tests--with-live
   nil
   (lambda (ctx)
     (let* ((session (plist-get ctx :session))
            (control (plist-get ctx :control))
            (id (plist-get ctx :id))
            (fill (symbol-function 'romacs-agent-log--fill-ring))
            (fired nil)
            (chat
             (cl-letf (((symbol-function 'romacs-agent-log--fill-ring)
                        (lambda (s snap)
                          (unless fired
                            (setq fired t)
                            (should (integerp (gethash "logEnd" (plist-get snap :meta))))
                            (should (stringp (gethash "logPath" (plist-get snap :meta))))
                            (romacs-agent-ring-tests--send-prompt s "race")
                            ;; Wait for independent disk append without pumping primary attachment.
                            (let ((until (+ (float-time) 5.0))
                                  (done (expand-file-name "race-prompt.done" control)))
                              (while (and (not (file-exists-p done)) (< (float-time) until)))
                              (should (file-exists-p done))))
                          (funcall fill s snap))))
               (romacs-agent-ring-tests--board-open id))))
       (should fired)
       (romacs-agent-ring-tests--wait (lambda () (romacs-agent-ring-tests--snap-has session "reply-race")) 5 "wire")
       (let ((seq (gethash "seq" (plist-get (romacs-agent--fetch-ring session) :meta))))
         (romacs-agent-ring-tests--wait (lambda () (with-current-buffer chat (>= romacs-agent-log--seq seq))) 5 "drawn"))
       (romacs-agent-ring-tests--assert-once-in-order
        (romacs-agent-ring-tests--chat-text chat)
        '("known prior reply" "reply-race"))))))

(ert-deftest romacs-agent-ring-interrupted-stream-not-pruned-by-prefix-id-or-offset ()
  "LR4-01: Neither message_start id nor assistant offset prunes an interrupted stream."
  (dolist (mode '("mid" "ordinal"))
    (romacs-agent-ring-tests--with-live
     nil
     (lambda (ctx)
       (let ((session (plist-get ctx :session))
             (control (plist-get ctx :control))
             (id (plist-get ctx :id))
             (token (concat "reply-" mode)))
         (romacs-agent-ring-tests--send-prompt session mode)
         (romacs-agent-ring-tests--wait (lambda () (romacs-agent-ring-tests--snap-has session token)) 5 "delta")
         (romacs-agent-ring-tests--action control (concat "partial-" mode))
         (romacs-agent-ring-tests--action control "abort")
         (romacs-agent-ring-tests--wait
          (lambda () (equal (gethash "state" (plist-get (romacs-agent--fetch-ring session) :meta)) "idle")) 5 "abort")
         ;; Ring MUST keep the interrupted turn despite the prefix line sharing message.id/offset.
         (let* ((snap (romacs-agent--fetch-ring session))
                (fresh (romacs-agent-ring-tests--board-open id)))
           (should (equal (gethash "boundaryUuid" (plist-get snap :meta)) (concat "u-" mode)))
           (romacs-agent-ring-tests--assert-once-in-order
            (romacs-agent-ring-tests--chat-text fresh) (list "known prior reply" token))
           (kill-buffer fresh))
         ;; Once the final block and next turn's start uuid land in the log, turn 1 prunes cleanly.
         (romacs-agent-ring-tests--action control (concat "late-" mode))
         (romacs-agent-ring-tests--send-prompt session "next")
         (romacs-agent-ring-tests--wait (lambda () (romacs-agent-ring-tests--snap-has session "reply-next")) 5 "next")
         (romacs-agent-ring-tests--action control "flush-next")
         (let* ((snap2 (romacs-agent--fetch-ring session))
                (after (romacs-agent-ring-tests--board-open id)))
           (should (equal (gethash "boundaryUuid" (plist-get snap2 :meta)) "u-next"))
           (romacs-agent-ring-tests--assert-once-in-order
            (romacs-agent-ring-tests--chat-text after) (list "known prior reply" token "reply-next"))))))))

(ert-deftest romacs-agent-ring-long-project-slug-uses-old-path-not-ring ()
  "LR4-04: Fresh Claude chats in >200-char project slugs launch on the old path, never --ring."
  (skip-unless (romacs-agent-ring-tests--host))
  (let* ((root (make-temp-file "romacs-long-slug-" t))
         (run (romacs-test-socket-directory "long-slug"))
         (cwd (expand-file-name (concat (make-string 210 ?d) "/checkout") root))
         (cfg (expand-file-name "claude-cfg" root))
         (control (expand-file-name "control" root))
         (script (expand-file-name "harness.py" root))
         (id "a6178888-1111-4111-8111-111111111111")
         (native "a6178889-1111-4111-8111-111111111111")
         (log (expand-file-name (concat "projects/project-slug-3f3/" native ".jsonl") cfg))
         (process-environment (append (list (concat "HOME=" root)
                                            (concat "XDG_STATE_HOME=" root "/state")
                                            (concat "XDG_RUNTIME_DIR=" run))
                                      process-environment))
         (romacs-agent--sessions (make-hash-table :test #'equal))
         (romacs-agent-log--chats (make-hash-table :test #'equal))

         (romacs-agent-board-source romacs-agent-log-local)
         (dir (expand-file-name id (romacs-agent--state-root)))
         (sock (romacs-agent--host-socket id))
         (config (romacs-agent--make :id id :dir dir :host-socket sock :harness 'claude
                                     :provider "claude" :config-dir cfg :cwd cwd :harness-session native))
         (proc nil) (session nil) (chat nil))
    (unwind-protect
        (progn
          (make-directory dir t)
          (make-directory cwd t)
          (make-directory control)
          (make-directory (file-name-directory sock) t)
          (romacs-agent-ring-tests--write-harness script (concat "#!/usr/bin/env python3\n"
                                                                 romacs-agent-ring-tests--control-script))
          (romacs-agent--write-json
           (expand-file-name "manifest.json" dir)
           (romacs-mcp--object "id" id "harness" "claude" "provider" "claude" "cwd" cwd
                               "configDir" cfg "title" "long project" "titleAuto" :false
                               "harnessSession" native "argv" [] "options" (romacs-mcp--object)
                               "segments" (vector (romacs-mcp--object "harness" "claude" "configDir" cfg "id" native))))
          (let ((argv (romacs-agent--host-command config (list "python3" script log control native) nil nil)))
            (should-not (member "--ring" argv))
            (should-not (member "--log" argv))
            (let ((default-directory cwd))
              (setq proc (apply #'start-process "romacs-long-slug-host" nil (car argv) (cdr argv)))))
          (romacs-agent-ring-tests--wait (lambda () (file-exists-p sock)) 5 "socket")
          (setq session (romacs-agent--load dir))
          (romacs-agent-ring-tests--wait (lambda () (romacs-agent-caught-up session)) 5 "attach")
          (should-not (romacs-agent--ring-host-p session))
          (romacs-agent-ring-tests--send-prompt session "first")
          (romacs-agent-ring-tests--wait
           (lambda () (with-temp-buffer
                        (let ((j (expand-file-name "journal.jsonl" dir)))
                          (when (file-exists-p j) (insert-file-contents j)))
                        (string-search "reply-first" (buffer-string))))
           5 "journal reply")
          (romacs-agent-ring-tests--action control "flush-first")
          (setq chat (romacs-agent-ring-tests--board-open id))
          (romacs-agent-ring-tests--assert-once-in-order
           (romacs-agent-ring-tests--chat-text chat) '("reply-first")))
      (when (buffer-live-p chat) (kill-buffer chat))
      (when (and session (process-live-p (romacs-agent-connection session)))
        (delete-process (romacs-agent-connection session)))
      (when (process-live-p proc) (delete-process proc))
      (delete-directory root t)
      (delete-directory run t))))

(ert-deftest romacs-agent-ring-missing-active-log-keeps-older-segment ()
  "LR3-04: A missing active log bounds only itself and leaves earlier readable segments whole."
  (romacs-agent-ring-tests--with-live
   nil
   (lambda (ctx)
     (let* ((session (plist-get ctx :session))
            (cfg (plist-get ctx :cfg))
            (id (plist-get ctx :id))
            (native (plist-get ctx :native))
            (older-id "a6173300-1111-4111-8111-111111111111")
            (older (expand-file-name (concat "projects/-test/" older-id ".jsonl") cfg)))
       (delete-file (plist-get ctx :log))
       (romacs-agent-ring-tests--write-claude-log older '(("older" "older prompt" "m-older" "readable older reply")))
       (romacs-agent--set-segments
        session (list (list :harness 'claude :config-dir cfg :id older-id)
                      (list :harness 'claude :config-dir cfg :id native)))
       (romacs-agent-ring-tests--send-prompt session "first")
       (romacs-agent-ring-tests--wait (lambda () (romacs-agent-ring-tests--snap-has session "reply-first")) 5 "active")
       (let ((chat (romacs-agent-ring-tests--board-open id)))
         (romacs-agent-ring-tests--assert-once-in-order
          (romacs-agent-ring-tests--chat-text chat)
          '("readable older reply" "reply-first"))
         (should-not (string-search "log missing" (romacs-agent-ring-tests--chat-text chat))))))))

(ert-deftest romacs-agent-ring-non-ring-host-never-receives-snapshot-probe ()
  "LR3-05: Opening a non-ring host never sends `{\"ring\":true}' over its socket."
  (skip-unless (romacs-agent-ring-tests--host))
  (let* ((host (romacs-agent-ring-tests--host))
         (root (make-temp-file "romacs-non-ring-" t))
         (run (romacs-test-socket-directory "non-ring"))
         (process-environment (append (list (concat "HOME=" root)
                                            (concat "XDG_STATE_HOME=" root "/state")
                                            (concat "XDG_RUNTIME_DIR=" run))
                                      process-environment))
         (romacs-agent--sessions (make-hash-table :test #'equal))
         (romacs-agent-log--chats (make-hash-table :test #'equal))
         (romacs-agent-board-source romacs-agent-log-local)
         (id "a6179999-1111-4111-8111-111111111111")
         (dir (expand-file-name id (romacs-agent--state-root)))
         (sock (romacs-agent--host-socket id))
         (probed nil) (proc nil) (chat nil))
    (unwind-protect
        (progn
          (make-directory dir t)
          (make-directory (file-name-directory sock) t)
          (romacs-agent--write-json
           (expand-file-name "manifest.json" dir)
           (romacs-mcp--object "id" id "harness" "claude" "provider" "claude" "cwd" root
                               "configDir" root "title" "old-host" "argv" [] "options" (romacs-mcp--object)))
          (with-temp-file (expand-file-name "journal.jsonl" dir)
            (insert "{\"seq\":1,\"t\":1.0,\"note\":{\"type\":\"run\",\"harness\":\"claude\"}}\n"
                    "{\"seq\":2,\"t\":1.0,\"in\":{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"old sentinel\"}}}\n"))
          ;; Start a non-ring host (no --ring flag): host.json has no "ring": true.
          (setq proc (romacs-agent-ring-tests--start-host host dir sock nil (list "cat")))
          (romacs-agent-ring-tests--wait (lambda () (file-exists-p sock)) 5 "socket")
          (romacs-agent-ring-tests--wait (lambda () (file-exists-p (expand-file-name "host.json" dir))) 5 "host.json")
          (let ((parse (symbol-function 'romacs-agent--parse-ring-snapshot)))
            (cl-letf (((symbol-function 'romacs-agent--parse-ring-snapshot)
                       (lambda (text) (setq probed text) (funcall parse text))))
              (setq chat (romacs-agent-ring-tests--board-open id))
              (should-not probed)
              (should-not (romacs-agent--fetch-ring (romacs-agent-loaded id))))))
      (when (buffer-live-p chat) (kill-buffer chat))
      (when (process-live-p proc) (delete-process proc))
      (delete-directory root t)
      (delete-directory run t))))

;;; Seeded interleaving invariant suite (DESIGN §13.22)

(defconst romacs-agent-ring-tests--interleave-script
  "import json, select, sys
from pathlib import Path

log, control, native = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3]
past = 'prior-a'
turns = {}
prompts = set()

def emit(out):
    print(json.dumps(out, separators=(',', ':')), flush=True)

def append_recs(recs):
    global past
    log.parent.mkdir(parents=True, exist_ok=True)
    with log.open('a', encoding='utf-8') as f:
        for r in recs:
            print(json.dumps(r, separators=(',', ':')), file=f)
    for r in recs:
        if r.get('uuid'):
            past = r['uuid']

def append_split_head(recs):
    global past
    log.parent.mkdir(parents=True, exist_ok=True)
    if len(recs) > 1:
        append_recs(recs[:-1])
    raw = (json.dumps(recs[-1], separators=(',', ':')) + '\\n').encode('utf-8')
    mid = len(raw) // 2
    with log.open('ab') as f:
        f.write(raw[:mid])
    return raw[mid:]

def handle(spec):
    global past
    op = spec['op']
    k = spec.get('k')
    if op == 'begin':
        u = spec['uuid']
        user = {'type': 'user', 'uuid': u, 'parentUuid': past,
                'timestamp': '2026-12-01T00:00:00Z', 'sessionId': native,
                'message': {'role': 'user', 'content': spec['prompt']}}
        shape = spec['shape']
        recs = [user]
        if shape == 'simple':
            a = {'type': 'assistant', 'uuid': f'a-{k}', 'parentUuid': u,
                 'message': {'id': f'm-{k}', 'role': 'assistant',
                             'content': [{'type': 'text', 'text': f'T{k}-TEXT'}]}}
            recs.append(a)
        elif shape == 'medium':
            a = {'type': 'assistant', 'uuid': f'a-{k}', 'parentUuid': u,
                 'message': {'id': f'm-{k}', 'role': 'assistant',
                             'content': [{'type': 'text', 'text': f'T{k}-MED ' + ('m' * 1100)}]}}
            recs.append(a)
        elif shape == 'thinking':
            th = {'type': 'assistant', 'uuid': f'th-{k}', 'parentUuid': u,
                  'message': {'id': f'm-{k}', 'role': 'assistant',
                              'content': [{'type': 'thinking', 'thinking': f'T{k}-THINK'}]}}
            a = {'type': 'assistant', 'uuid': f'a-{k}', 'parentUuid': f'th-{k}',
                 'message': {'id': f'm-{k}', 'role': 'assistant',
                             'content': [{'type': 'text', 'text': f'T{k}-TEXT'}]}}
            recs.extend([th, a])
        elif shape == 'multiblock':
            a = {'type': 'assistant', 'uuid': f'a-{k}', 'parentUuid': u,
                 'message': {'id': f'm-{k}', 'role': 'assistant',
                             'content': [{'type': 'text', 'text': f'T{k}-B1'},
                                         {'type': 'text', 'text': f'T{k}-B2'}]}}
            recs.append(a)
        elif shape == 'tool-ask':
            tu = {'type': 'assistant', 'uuid': f'tu-{k}', 'parentUuid': u,
                  'message': {'id': f'mt-{k}', 'role': 'assistant',
                              'content': [{'type': 'tool_use', 'id': f'tool-{k}', 'name': 'Bash',
                                           'input': {'command': f'echo TOOL{k}'}}]}}
            tr = {'type': 'user', 'uuid': f'tr-{k}', 'parentUuid': f'tu-{k}',
                  'message': {'role': 'user',
                              'content': [{'type': 'tool_result', 'tool_use_id': f'tool-{k}',
                                           'content': f'OUT{k}'}]}}
            a = {'type': 'assistant', 'uuid': f'a-{k}', 'parentUuid': f'tr-{k}',
                 'message': {'id': f'm-{k}', 'role': 'assistant',
                             'content': [{'type': 'text', 'text': f'T{k}-AFTERTOOL'}]}}
            recs.extend([tu, tr, a])
        elif shape == 'interrupted':
            th = {'type': 'assistant', 'uuid': f'th-{k}', 'parentUuid': u,
                  'message': {'id': f'm-{k}', 'role': 'assistant',
                              'content': [{'type': 'thinking', 'thinking': f'T{k}-ITHINK'}]}}
            a = {'type': 'assistant', 'uuid': f'a-{k}', 'parentUuid': f'th-{k}',
                 'message': {'id': f'm-{k}', 'role': 'assistant',
                             'content': [{'type': 'text', 'text': f'T{k}-INT'}]}}
            recs.extend([th, a])
        turns[k] = {'shape': shape, 'recs': recs, 'flushed': 0, 'split_tail': None}
        if shape == 'interrupted':
            if spec.get('with_mid', True):
                emit({'type': 'stream_event', 'event': {'type': 'message_start', 'message': {'id': f'm-{k}'}}})
            emit({'type': 'stream_event', 'event': {'type': 'content_block_delta', 'index': 0,
                  'delta': {'type': 'text_delta', 'text': f'T{k}-INT'}}})
        elif shape == 'tool-ask':
            emit(recs[1])
            emit({'type': 'control_request', 'request_id': f'ask-{k}',
                  'request': {'subtype': 'can_use_tool', 'tool_name': 'Bash',
                              'input': {'command': f'echo TOOL{k}'}}})
        else:
            for r in recs[1:]:
                emit(r)
            if spec.get('flush_now'):
                append_recs(recs)
                turns[k]['flushed'] = len(recs)
    elif op == 'tool-finish':
        t = turns[k]
        for r in t['recs'][2:]:
            emit(r)
    elif op == 'flush-prefix':
        t = turns[k]
        if t['flushed'] == 0:
            if t['shape'] in ('thinking', 'interrupted'):
                append_recs(t['recs'][:2])
                t['flushed'] = 2
            else:
                append_recs([t['recs'][0]])
                t['flushed'] = 1
    elif op == 'flush-split-head':
        t = turns[k]
        rem = t['recs'][t['flushed']:]
        if rem and t['split_tail'] is None:
            t['split_tail'] = append_split_head(rem)
    elif op == 'flush-split-tail':
        t = turns[k]
        if t['split_tail'] is not None:
            with log.open('ab') as f:
                f.write(t['split_tail'])
            t['split_tail'] = None
            t['flushed'] = len(t['recs'])
            if t['recs'][-1].get('uuid'):
                past = t['recs'][-1]['uuid']
    elif op == 'flush-all':
        t = turns[k]
        if t['split_tail'] is not None:
            with log.open('ab') as f:
                f.write(t['split_tail'])
            t['split_tail'] = None
            t['flushed'] = len(t['recs'])
        else:
            rem = t['recs'][t['flushed']:]
            if rem:
                append_recs(rem)
                t['flushed'] = len(t['recs'])
    elif op == 'result':
        emit({'type': 'result', 'subtype': 'success', 'is_error': False, 'result': 'ok'})
    elif op == 'abort':
        emit({'type': 'result', 'subtype': 'error_during_execution', 'is_error': True, 'errors': ['interrupted']})

emit({'type': 'system', 'subtype': 'init', 'session_id': native, 'model': 'claude-test'})
while True:
    for marker in sorted(control.glob('*.json')):
        spec = json.loads(marker.read_text())
        if spec['op'] == 'begin' and spec['uuid'] not in prompts:
            break
        marker.unlink()
        handle(spec)
        (control / (marker.stem + '.done')).touch()
    if select.select([sys.stdin], [], [], 0.01)[0]:
        # Leave a prompt queued behind the handshake visible to select.
        line = sys.stdin.buffer.raw.readline()
        if not line:
            break
        message = json.loads(line)
        if message.get('type') == 'user':
            prompts.add(message['uuid'])
"
  "Seeded interleaving harness for late, prefix, thinking, multi-block,
large unevidenced, tool/approval, split JSONL, and interrupted-stream turns.")

(defun romacs-agent-ring-tests--rand (cell bound)
  "Advance LCG state in CELL and return integer in [0, BOUND)."
  (setcar cell (mod (+ (* 1103515245 (car cell)) 12345) 2147483648))
  (mod (/ (car cell) 65536) bound))

(defun romacs-agent-ring-tests--write-cmd (control stem spec)
  "Atomically write JSON command SPEC as STEM.json into CONTROL."
  (let ((tmp (expand-file-name (concat stem ".tmp") control))
        (dst (expand-file-name (concat stem ".json") control)))
    (write-region (json-serialize spec) nil tmp nil 'silent)
    (rename-file tmp dst t)))

(defun romacs-agent-ring-tests--cmd (control seq spec)
  "Send JSON command SPEC to interleaving harness CONTROL with sequence SEQ."
  (let* ((stem (format "c%04d" seq))
         (done (expand-file-name (concat stem ".done") control)))
    (romacs-agent-ring-tests--write-cmd control stem spec)
    (romacs-agent-ring-tests--wait (lambda () (file-exists-p done)) 5 stem)))

(defun romacs-agent-ring-tests--expected-tokens (k shape)
  "Expected rendered tokens for turn K of SHAPE."
  (pcase shape
    ("simple" (list (format "P%d" k) (format "T%d-TEXT" k)))
    ("medium" (list (format "P%d" k) (format "T%d-MED" k)))
    ("thinking" (list (format "P%d" k) (format "T%d-THINK" k) (format "T%d-TEXT" k)))
    ("multiblock" (list (format "P%d" k) (format "T%d-B1" k) (format "T%d-B2" k)))
    ("tool-ask" (list (format "P%d" k) (format "T%d-AFTERTOOL" k)))
    ("interrupted" (list (format "P%d" k) (format "T%d-INT" k)))))

(defun romacs-agent-ring-tests--flush-turn (control cmd-seq-cell k split-p)
  "Flush turn K on CONTROL, optionally splitting the final JSONL record."
  (if split-p
      (progn
        (romacs-agent-ring-tests--cmd control (cl-incf (car cmd-seq-cell))
                                      (romacs-mcp--object "op" "flush-split-head" "k" k))
        (romacs-agent-ring-tests--cmd control (cl-incf (car cmd-seq-cell))
                                      (romacs-mcp--object "op" "flush-split-tail" "k" k)))
    (romacs-agent-ring-tests--cmd control (cl-incf (car cmd-seq-cell))
                                  (romacs-mcp--object "op" "flush-all" "k" k))))

(defun romacs-agent-ring-tests--flush-up-to (control cmd-seq-cell unflushed-cell limit split-p)
  "Flush pending turns older than LIMIT in strict monotonic turn order."
  (let ((to-flush nil) (keep nil))
    (dolist (old (nreverse (car unflushed-cell)))
      (if (< old limit) (push old to-flush) (push old keep)))
    (setcar unflushed-cell keep)
    (dolist (old (nreverse to-flush))
      (romacs-agent-ring-tests--flush-turn control cmd-seq-cell old split-p))))

(defun romacs-agent-ring-tests--run-seed (seed)
  "Run one deterministic interleaving schedule for SEED against a real ring host."
  (let* ((rng (list (+ 17 (* seed 7919))))
         (host (romacs-agent-ring-tests--host))
         (root (make-temp-file (format "romacs-ring-s%d-" seed) t))
         (run (romacs-test-socket-directory (format "s%d" seed)))
         (cfg (expand-file-name "cfg" root))
         (control (expand-file-name "ctl" root))
         (script (expand-file-name "inter.py" root))
         (id (format "a617%04d-1111-4111-8111-111111111111" seed))
         (native (format "b617%04d-1111-4111-8111-111111111111" seed))
         (older-id (format "c617%04d-1111-4111-8111-111111111111" seed))
         (log (expand-file-name (concat "projects/-s/" native ".jsonl") cfg))
         (older-log (expand-file-name (concat "projects/-s/" older-id ".jsonl") cfg))
         (mixed (= (mod seed 2) 0))
         (missing-active (and mixed (= (mod seed 4) 0)))
         (process-environment (append (list (concat "HOME=" root)
                                            (concat "XDG_STATE_HOME=" root "/state")
                                            (concat "XDG_RUNTIME_DIR=" run))
                                      process-environment))
         (romacs-agent--sessions (make-hash-table :test #'equal))
         (romacs-agent-log--chats (make-hash-table :test #'equal))
         (romacs-agent-approval-policy 'ask)

         (romacs-agent-board-source romacs-agent-log-local)
         (dir (expand-file-name id (romacs-agent--state-root)))
         (sock (romacs-agent--host-socket id))
         (shapes ["simple" "medium" "thinking" "multiblock" "tool-ask" "interrupted"])
         (cmd-seq (list 0))
         (expected (unless missing-active (list "PRIOR-REPLY")))
         (earlier-expected (when mixed (list "OLDER-SEG-REPLY" "earlier Codex log missing: open the journal view")))
         (unflushed (list nil)) (proc nil) (chat nil))
    (unwind-protect
        (progn
          (make-directory dir t)
          (make-directory control)
          (make-directory (file-name-directory sock) t)
          (romacs-agent-ring-tests--write-harness script (concat "#!/usr/bin/env python3\n"
                                                                 romacs-agent-ring-tests--interleave-script))
          (when mixed
            (romacs-agent-ring-tests--write-claude-log older-log '(("old-u" "OLD-Q" "m-old" "OLDER-SEG-REPLY"))))
          (unless missing-active
            (romacs-agent-ring-tests--write-claude-log log '(("prior" "PRIOR-Q" "m-prior" "PRIOR-REPLY"))))
          (romacs-agent--write-json
           (expand-file-name "manifest.json" dir)
           (romacs-mcp--object
            "id" id "harness" "claude" "provider" "claude" "cwd" root
            "configDir" cfg "title" (format "seed-%d" seed) "titleAuto" :false
            "harnessSession" native
            "segments" (if mixed
                           (vector (romacs-mcp--object "harness" "claude" "configDir" cfg "id" older-id)
                                   (romacs-mcp--object "harness" "codex" "configDir" cfg "id" "codex-mid")
                                   (romacs-mcp--object "harness" "claude" "configDir" cfg "id" native))
                         (vector (romacs-mcp--object "harness" "claude" "configDir" cfg "id" native)))
            "argv" [] "options" (romacs-mcp--object)))
          (setq proc (romacs-agent-ring-tests--start-host
                      host dir sock (list "--ring" "--log" log)
                      (list "python3" script log control native)))
          (romacs-agent-ring-tests--wait (lambda () (file-exists-p sock)) 5 "socket")
          (let ((session (romacs-agent--load dir)))
            (romacs-agent-ring-tests--wait (lambda () (romacs-agent-caught-up session)) 5 "attach")
            (setq chat (romacs-agent-ring-tests--board-open id))
            (when missing-active
              (romacs-agent-ring-tests--assert-once-in-order
               (romacs-agent-ring-tests--chat-text chat) earlier-expected))
            (dotimes (idx 5)
              (let* ((k (1+ idx))
                     (raw-shape (cond ((and (= seed 1) (< idx 2)) "medium")
                                      ((and (= seed 2) (= idx 1)) "interrupted")
                                      ((and (= seed 3) (= idx 1)) "tool-ask")
                                      (t (aref shapes (romacs-agent-ring-tests--rand rng (length shapes))))))
                     ;; Leave room for a subsequent turn after an interrupted stream so the ring can drain idle.
                     (shape (if (and (= idx 4) (equal raw-shape "interrupted")) "simple" raw-shape))
                     (flush-mode (cond ((and (= seed 1) (< idx 2)) 3)
                                       ((equal shape "interrupted") 0)
                                       (t (romacs-agent-ring-tests--rand rng 4))))
                     (do-detach (cond ((equal shape "tool-ask") nil)
                                      (t (= (romacs-agent-ring-tests--rand rng 2) 1))))
                     (split-flush (= (romacs-agent-ring-tests--rand rng 2) 1))
                     (uuid (format "u-%d-%d" seed k))
                     (prompt-txt (format "P%d" k)))
                ;; Keep up to 2 unevidenced turns retained together before flushing the oldest.
                (when (> (length (car unflushed)) 1)
                  (let ((oldest (car (last (car unflushed)))))
                    (setcar unflushed (butlast (car unflushed)))
                    (romacs-agent-ring-tests--flush-turn control cmd-seq oldest split-flush)))
                (romacs-agent-ring-tests--send-prompt session prompt-txt uuid)
                (romacs-agent-ring-tests--wait
                 (lambda () (romacs-agent-ring-tests--snap-has session uuid)) 5 "prompt in ring")
                (when do-detach (romacs-agent-ring-tests--drop session))
                (romacs-agent-ring-tests--cmd control (cl-incf (car cmd-seq))
                                              (romacs-mcp--object "op" "begin" "k" k "uuid" uuid
                                                                  "prompt" prompt-txt "shape" shape
                                                                  "with_mid" (if (= (mod (+ seed k) 2) 0) t :false)))
                (when (equal shape "tool-ask")
                  (let ((ask-id (format "ask-%d" k)))
                    (romacs-agent-ring-tests--wait
                     (lambda () (gethash ask-id (romacs-agent-approvals session))) 5 "tool ask")
                    (romacs-agent-respond session ask-id t)
                    (romacs-agent-ring-tests--cmd control (cl-incf (car cmd-seq))
                                                  (romacs-mcp--object "op" "tool-finish" "k" k))))
                (when (= flush-mode 0)
                  (romacs-agent-ring-tests--flush-up-to control cmd-seq unflushed k split-flush)
                  (romacs-agent-ring-tests--cmd control (cl-incf (car cmd-seq))
                                                (romacs-mcp--object "op" "flush-prefix" "k" k)))
                (when (= flush-mode 1)
                  (romacs-agent-ring-tests--flush-up-to control cmd-seq unflushed k split-flush)
                  (romacs-agent-ring-tests--flush-turn control cmd-seq k split-flush))
                (romacs-agent-ring-tests--cmd control (cl-incf (car cmd-seq))
                                              (romacs-mcp--object "op" (if (equal shape "interrupted") "abort" "result")
                                                                  "k" k))
                (romacs-agent-ring-tests--wait
                 (lambda () (equal (gethash "state" (plist-get (romacs-agent--fetch-ring session) :meta)) "idle")) 5 "idle")
                (when (= flush-mode 2)
                  (romacs-agent-ring-tests--flush-up-to control cmd-seq unflushed k split-flush)
                  (romacs-agent-ring-tests--flush-turn control cmd-seq k split-flush))
                (when (memq flush-mode '(0 3))
                  (push k (car unflushed)))
                (if do-detach
                    (progn
                      (romacs-agent--connect session 0 t)
                      (romacs-agent-ring-tests--wait (lambda () (romacs-agent-caught-up session)) 5 "reattach"))
                  (let ((target-seq (gethash "seq" (plist-get (romacs-agent--fetch-ring session) :meta))))
                    (romacs-agent-ring-tests--wait
                     (lambda () (with-current-buffer chat (>= romacs-agent-log--seq target-seq))) 5 "live caught up")))
                (setq expected (append expected (romacs-agent-ring-tests--expected-tokens k shape)))
                (romacs-agent-ring-tests--assert-once-in-order (romacs-agent-ring-tests--chat-text chat) expected)
                (when (or (equal shape "interrupted") (= (romacs-agent-ring-tests--rand rng 2) 1))
                  (kill-buffer chat)
                  (setq chat (romacs-agent-ring-tests--board-open id))
                  (romacs-agent-ring-tests--assert-once-in-order (romacs-agent-ring-tests--chat-text chat) expected))))
            ;; Flush any remaining late turns, then exercise idle-snapshot-vs-concurrent-append race!
            (romacs-agent-ring-tests--flush-up-to control cmd-seq unflushed 99 t)
            (romacs-agent-ring-tests--wait
             (lambda () (null (plist-get (romacs-agent--fetch-ring session) :records)))
             5 "ring drained idle")
            (kill-buffer chat)
            (let* ((fill (symbol-function 'romacs-agent-log--fill-ring))
                   (race-fired nil)
                   (race-k 99)
                   (race-uuid (format "u-%d-race" seed)))
              (setq chat
                    (cl-letf (((symbol-function 'romacs-agent-log--fill-ring)
                               (lambda (s snap)
                                 (unless race-fired
                                   (setq race-fired t)
                                   (should (integerp (gethash "logEnd" (plist-get snap :meta))))
                                   (romacs-agent-ring-tests--send-prompt s (format "P%d" race-k) race-uuid)
                                   (let ((stem (format "c%04d" (cl-incf (car cmd-seq)))))
                                     (romacs-agent-ring-tests--write-cmd
                                      control stem
                                      (romacs-mcp--object "op" "begin" "k" race-k "uuid" race-uuid
                                                          "prompt" (format "P%d" race-k) "shape" "simple"
                                                          "flush_now" t))
                                     (let ((until (+ (float-time) 5.0))
                                           (done (expand-file-name (concat stem ".done") control)))
                                       (while (and (not (file-exists-p done)) (< (float-time) until)))
                                       (should (file-exists-p done)))))
                                 (funcall fill s snap))))
                      (romacs-agent-ring-tests--board-open id)))
              (romacs-agent-ring-tests--cmd control (cl-incf (car cmd-seq))
                                            (romacs-mcp--object "op" "result" "k" race-k))
              (romacs-agent-ring-tests--wait
               (lambda ()
                 (and (string-search (format "T%d-TEXT" race-k) (romacs-agent-ring-tests--chat-text chat))
                      (let ((seq (gethash "seq" (plist-get (romacs-agent--fetch-ring session) :meta))))
                        (with-current-buffer chat (>= romacs-agent-log--seq seq)))))
               5 "race drawn")
              (setq expected (append expected (romacs-agent-ring-tests--expected-tokens race-k "simple")))
              (romacs-agent-ring-tests--assert-once-in-order (romacs-agent-ring-tests--chat-text chat) expected)
              (when earlier-expected
                (with-current-buffer chat
                  (let ((pages 0))
                    (while (and romacs-agent-log--from (< (cl-incf pages) 20))
                      (romacs-agent-log-earlier))))
                (romacs-agent-ring-tests--assert-once-in-order
                 (romacs-agent-ring-tests--chat-text chat)
                 (append earlier-expected expected))))))
      (when (buffer-live-p chat) (kill-buffer chat))
      (when-let* ((s (romacs-agent-loaded id)) (p (romacs-agent-connection s)))
        (when (process-live-p p) (delete-process p)))
      (when (process-live-p proc) (delete-process proc))
      (delete-directory root t)
      (delete-directory run t))))

(ert-deftest romacs-agent-ring-seeded-interleaving-invariants ()
  "Every turn's rows appear once and in order across seeded wire/log/reattach/interrupted interleavings."
  (skip-unless (romacs-agent-ring-tests--host))
  (dotimes (seed 12)
    (romacs-agent-ring-tests--run-seed (1+ seed))))

(provide 'romacs-agent-ring-tests)
;;; romacs-agent-ring-tests.el ends here
