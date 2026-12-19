;;; romacs-agent-cold-start-tests.el --- Cold attach to journal hosts and a quiet catch-up -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; End-to-end ERT tests of a cold start against a live journal (non-ring)
;; `romacs-agent-host' running a fake agy harness: the cold summary a
;; `coldAttach' host replays from seq 0, with the turn ends and request
;; ids it leaves out; a legacy host's long journal folded near its end
;; before attaching, or not when its last turn does not open there; and a
;; replay that redraws, wakes and writes nothing until it catches up, or
;; until it is cut.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'json)
(require 'romacs-agent)
(require 'romacs-agent-kept)
(require 'romacs-agent-fold)
(require 'romacs-agent-log)
(require 'romacs-agent-ui)
(require 'romacs-agent-tools)
(require 'romacs-test-socket)

(defconst romacs-agent-cold-tests--harness
  "import json, sys
pad = int(sys.argv[1])
def out(o):
    print(json.dumps(o, separators=(',', ':')), flush=True)
for line in sys.stdin:
    try:
        m = json.loads(line)
    except ValueError:
        continue
    mid, method = m.get('id'), m.get('method')
    if method is None:
        continue
    if method == 'initialize':
        out({'jsonrpc': '2.0', 'id': mid, 'result': {'protocolVersion': 1}})
    elif method in ('session/new', 'session/load', 'session/resume'):
        out({'jsonrpc': '2.0', 'id': mid, 'result': {'sessionId': '11111111-1111-4111-8111-111111111111'}})
    elif method == 'session/prompt' and 'hang' in json.dumps(m):
        for n in range(100):
            out({'jsonrpc': '2.0', 'method': 'session/update', 'params': {
                'sessionId': '11111111-1111-4111-8111-111111111111',
                'update': {'sessionUpdate': 'agent_message_chunk',
                           'content': {'type': 'text', 'text': 'x' * pad}}}})
    elif method == 'session/prompt' and 'pause' in json.dumps(m):
        out({'jsonrpc': '2.0', 'method': 'session/update', 'params': {
            'sessionId': '11111111-1111-4111-8111-111111111111',
            'update': {'sessionUpdate': 'agent_message_chunk', 'content': {'type': 'text', 'text': 'thinking'}}}})
    elif method == 'session/prompt':
        for n in range(3):
            out({'jsonrpc': '2.0', 'method': 'session/update', 'params': {
                'sessionId': '11111111-1111-4111-8111-111111111111',
                'update': {'sessionUpdate': 'agent_message_chunk',
                           'content': {'type': 'text', 'text': ('reply %d ' % n) + 'x' * pad}}}})
        out({'jsonrpc': '2.0', 'id': mid, 'result': {'stopReason': 'end_turn'}})
    elif mid is not None:
        out({'jsonrpc': '2.0', 'id': mid, 'result': {}})
"
  "A fake `agy acp': it answers its startup, and each prompt with three
chunks of a reply padded by its first argument's characters, then its end;
one saying `hang' with a hundred such chunks, and no end; one saying
`pause' with one short chunk, and no end.")

(defconst romacs-agent-cold-tests--parent-id "p0000000-1111-4111-8111-111111111111"
  "The id of the parent a delegated session of these tests has.")

(defun romacs-agent-cold-tests--parent (state)
  "A parent session in STATE, in memory alone, to hand ends to."
  (let ((parent (romacs-agent--make :id romacs-agent-cold-tests--parent-id :harness 'claude :state state
                                    :dir (make-temp-file "romacs-cold-parent-" t))))
    (puthash romacs-agent-cold-tests--parent-id parent romacs-agent--sessions)
    parent))

(defun romacs-agent-cold-tests--pending ()
  "The seqs of the turn ends waiting for the parent, oldest first."
  (sort (mapcar #'cadr (gethash romacs-agent-cold-tests--parent-id romacs-agent-tools--pending)) #'<))

(defun romacs-agent-cold-tests--wait (pred &optional timeout what)
  "Wait up to TIMEOUT seconds (10 by default) until PRED holds, WHAT failing."
  (let ((deadline (+ (float-time) (or timeout 10.0))))
    (while (and (not (funcall pred)) (< (float-time) deadline))
      (accept-process-output nil 0.05))
    (or (funcall pred) (ert-fail (list 'timeout (or what "condition"))))))

(defun romacs-agent-cold-tests--drop (session)
  "Wait for the host to release SESSION's attachment, then forget SESSION."
  (cl-letf (((symbol-function 'romacs-agent--reattach-later) #'ignore))
    (let ((process (romacs-agent-connection session)))
      (should (process-live-p process))
      (process-send-eof process))
    (romacs-agent-cold-tests--wait (lambda () (null (romacs-agent-connection session))) 5 "host detach"))
  (remhash (romacs-agent-id session) romacs-agent--sessions))

(defun romacs-agent-cold-tests--turns (session prompts)
  "Send SESSION PROMPTS, each once the turn before it ended."
  (dolist (text prompts)
    (let ((turns (romacs-agent-turns session)))
      (romacs-agent-send session text)
      (romacs-agent-cold-tests--wait (lambda () (> (romacs-agent-turns session) turns)) 10 text))))

(defun romacs-agent-cold-tests--journal (dir)
  "DIR's journal's records, oldest first."
  (with-temp-buffer
    (insert-file-contents (expand-file-name "journal.jsonl" dir))
    (mapcar (lambda (line) (json-parse-string line :object-type 'hash-table :null-object :null :false-object :false))
            (split-string (buffer-string) "\n" t))))

(defun romacs-agent-cold-tests--max-request (dir)
  "The highest request id DIR's journaled prompts carry."
  (apply #'max 0 (delq nil (mapcar #'romacs-agent--record-request (romacs-agent-cold-tests--journal dir)))))

(defun romacs-agent-cold-tests--legacy (dir)
  "Make DIR's supervisor read as one built before cold summaries: its
`host.json' without `coldAttach'."
  (let* ((file (expand-file-name "host.json" dir)) (meta (romacs-agent--read-json file)))
    (remhash "coldAttach" meta)
    (romacs-agent--write-json file meta)))

(defun romacs-agent-cold-tests--forget-conversation (dir)
  "Take the harness conversation out of DIR's manifest, as if it was never kept."
  (let* ((file (expand-file-name "manifest.json" dir)) (manifest (romacs-agent--read-json file)))
    (remhash "harnessSession" manifest)
    (remhash "segments" manifest)
    (romacs-agent--write-json file manifest)))

(defun romacs-agent-cold-tests--attach-froms ()
  "A list kept of each attach's `from', newest first, by advice: its cell."
  (let ((froms (list nil)))
    (advice-add 'romacs-agent--attach-from :filter-return
                (lambda (from) (push from (car froms)) from) '((name . romacs-agent-cold-tests)))
    froms))

(defun romacs-agent-cold-tests--host (host dir sock script pad)
  "Start HOST, a `romacs-agent-host', for DIR on SOCK running SCRIPT, the
fake harness, with PAD; its process, once its `host.json' names it."
  (let ((proc (start-process "romacs-cold-test-host" nil host "--dir" dir "--socket" sock
                             "--note" "{\"type\":\"run\",\"harness\":\"agy\",\"provider\":\"agy\"}"
                             "--" "python3" script (number-to-string pad))))
    (romacs-agent-cold-tests--wait
     (lambda () (equal (gethash "pid" (or (romacs-agent--read-json (expand-file-name "host.json" dir)) (make-hash-table)))
                       (process-id proc)))
     5 "host.json")
    proc))

(defmacro romacs-agent-cold-tests--with (spec &rest body)
  "BODY with `session' attached to a live journal host of a fake agy whose
replies are padded by SPEC's :pad characters, its options SPEC's :options;
`dir' is its directory, `id' its id, `proc' its host's process (`host',
`sock' and `script' start another: `romacs-agent-cold-tests--host').  The
ends handed to a parent are this test's alone."
  (declare (indent 1))
  `(let ((host (romacs-agent--found-program "romacs-agent-host")))
     (unless host (ert-skip "no romacs-agent-host"))
     (let* ((root (make-temp-file "romacs-cold-" t))
            (run (romacs-test-socket-directory "cold"))
            (script (expand-file-name "agy.py" root))
            (process-environment (append (list (concat "HOME=" root) (concat "XDG_STATE_HOME=" root "/state")
                                               (concat "XDG_RUNTIME_DIR=" run))
                                         process-environment))
            (romacs-agent--sessions (make-hash-table :test #'equal))
            (romacs-agent-log--chats (make-hash-table :test #'equal))
            (romacs-agent-tools--pending (make-hash-table :test #'equal))
            (romacs-agent-tools--waking (make-hash-table :test #'equal))
            (romacs-agent-tools--handed (make-hash-table :test #'eq :weakness 'key))
            (romacs-agent-approval-policy 'allow)
            (id "c0ld0000-1111-4111-8111-111111111111")
            (dir (expand-file-name id (romacs-agent--state-root)))
            (sock (romacs-agent--host-socket id))
            (proc nil) (session nil))
       (unwind-protect
           (progn
             (make-directory dir t)
             (make-directory (file-name-directory sock) t)
             (with-temp-file script (insert romacs-agent-cold-tests--harness))
             (romacs-agent--write-json
              (expand-file-name "manifest.json" dir)
              (romacs-mcp--object "id" id "harness" "agy" "provider" "agy" "cwd" root "title" "cold"
                                  "titleAuto" :false "argv" []
                                  "options" (romacs-agent--options-object (plist-get ',spec :options))))
             (setq proc (romacs-agent-cold-tests--host host dir sock script (or (plist-get ',spec :pad) 10)))
             (unless (eq (gethash "coldAttach" (romacs-agent--read-json (expand-file-name "host.json" dir))) t)
               (ert-skip "romacs-agent-host has no cold summary"))
             (setq session (romacs-agent--load dir))
             (romacs-agent-cold-tests--wait (lambda () (and (romacs-agent-caught-up session) (romacs-agent--ready-p session)))
                                            10 "started")
             ,@body)
         (advice-remove 'romacs-agent--attach-from 'romacs-agent-cold-tests)
         (when-let* ((s (romacs-agent-loaded id)) (p (romacs-agent-connection s)))
           (when (process-live-p p) (delete-process p)))
         (romacs-agent-cold-tests--clean proc root run)))))

(defun romacs-agent-cold-tests--clean (host &rest dirs)
  "End HOST's process and delete DIRS once nothing writes to them: HOST
gone, a write already under way is let finish."
  (when-let* ((pid (and host (process-id host))))
    (when (process-live-p host) (delete-process host))
    (romacs-agent-cold-tests--wait (lambda () (member (alist-get 'state (process-attributes pid)) '(nil "Z"))) 5 "host gone"))
  (dolist (dir dirs)
    (let ((tries 20))
      (while (condition-case nil (progn (delete-directory dir t) nil)
               (file-error (> (cl-decf tries) 0)))
        (accept-process-output nil 0.05)))))

(ert-deftest romacs-agent-cold-attach-to-a-journal-host-replays-its-summary ()
  "A first attach to a live journal host asks from 0 and is replayed its
cold summary: its state, turns and request ids come back, and it is no
ring (no `ring-reattach')."
  (romacs-agent-cold-tests--with ()
    (romacs-agent-cold-tests--turns session '("one" "two" "three" "four" "five"))
    (let ((requests (romacs-agent-cold-tests--max-request dir))
          (records (length (romacs-agent-cold-tests--journal dir)))
          (froms (romacs-agent-cold-tests--attach-froms))
          (replayed 0) (events nil))
      (romacs-agent-cold-tests--drop session)
      (cl-letf* ((handle (symbol-function 'romacs-agent--apply-attachment-record))
                 ((symbol-function 'romacs-agent--apply-attachment-record)
                  (lambda (s p record)
                    (when (and (hash-table-p record) (gethash "seq" record)) (cl-incf replayed))
                    (funcall handle s p record))))
        (let ((romacs-agent-event-functions
               (cons (lambda (_ event) (push (plist-get event :type) events)) romacs-agent-event-functions)))
          (setq session (romacs-agent--load dir))
          (romacs-agent-cold-tests--wait (lambda () (romacs-agent-caught-up session)) 5 "cold attach")))
      (should (equal (car froms) '(0)))
      (should (< replayed (/ records 2)))
      (should-not (memq 'ring-reattach events))
      (should-not (process-get (romacs-agent-connection session) 'ring-host))
      (should (= (romacs-agent-turns session) 5))
      (should (eq (romacs-agent-state session) 'idle))
      (should (romacs-agent--ready-p session))
      (should (>= (romacs-agent-inputs session) requests))
      (should (> (romacs-agent-request-id session) requests)))))

(ert-deftest romacs-agent-legacy-journal-host-is-folded-near-its-end-first ()
  "A long journal of a host without cold summaries is folded near its end
\(its run's startup, its last turns, its status) before attaching, so the
attach replays from its tip, not from seq 1."
  (romacs-agent-cold-tests--with (:pad 30000)
    (romacs-agent-cold-tests--turns session '("one" "two" "three" "four" "five" "six" "seven" "eight"))
    (should (> (file-attribute-size (file-attributes (expand-file-name "journal.jsonl" dir))) 262144))
    (romacs-agent-cold-tests--legacy dir)
    (let ((tip (gethash "seq" (car (last (romacs-agent-cold-tests--journal dir)))))
          (froms (romacs-agent-cold-tests--attach-froms)))
      (romacs-agent-cold-tests--drop session)
      (romacs-agent-cold-tests--prefold-bounded dir)
      (setq session (romacs-agent--load dir))
      (romacs-agent-cold-tests--wait (lambda () (romacs-agent-caught-up session)) 5 "attach")
      (should (= (length (car froms)) 1))
      (should (>= (caar froms) (1- tip)))
      (should (= (romacs-agent-seq session) tip))
      (should (= (romacs-agent-turns session) 8))
      (should (eq (romacs-agent-state session) 'idle))
      (should (romacs-agent--ready-p session)))))

(defun romacs-agent-cold-tests--prefold-bounded (dir)
  "Check that DIR's long single-run journal's startup is found near its
start, its journal never read whole, and that none is folded when its
host's `run' note is near neither end."
  (let* ((manifest (romacs-agent--read-json (expand-file-name "manifest.json" dir)))
         (journal (expand-file-name "journal.jsonl" dir))
         (size (file-attribute-size (file-attributes journal)))
         (host (expand-file-name "host.json" dir))
         (meta (romacs-agent--read-json host))
         (probe (romacs-agent--of-manifest dir manifest)))
    (should (> size (+ (car romacs-agent--run-reach) (cdr romacs-agent--run-reach))))
    (cl-letf (((symbol-function 'romacs-agent--journal-file-last) (lambda (&rest _) (error "Read whole")))
              ((symbol-function 'romacs-agent--journal-file-after) (lambda (&rest _) (error "Read whole"))))
      (should (romacs-agent--note-p (car (romacs-agent--handshake probe journal size)) "run"))
      ;; Another host's run, as far as the journal goes.
      (puthash "started" (- (gethash "started" meta) 3600) meta)
      (romacs-agent--write-json host meta)
      (unwind-protect
          (progn (should-not (romacs-agent--prefold-legacy probe manifest))
                 (should (zerop (romacs-agent-seq probe))))
        (puthash "started" (+ (gethash "started" meta) 3600) meta)
        (romacs-agent--write-json host meta)))))

(ert-deftest romacs-agent-a-turn-outgrowing-the-page-is-not-folded-short ()
  "A legacy host's turn under way whose output outgrew the journal's last
page is not folded from there, its prompt left out: the attach replays
from the start, and the turn is under way still, its prompt known."
  (romacs-agent-cold-tests--with (:pad 12000)
    (romacs-agent-cold-tests--turns session '("one" "two"))
    (romacs-agent-send session "hang")
    (let ((journal (expand-file-name "journal.jsonl" dir)))
      (romacs-agent-cold-tests--wait
       (lambda () (> (file-attribute-size (file-attributes journal)) (* 1100 1024))) 10 "its output")
      (romacs-agent-cold-tests--wait
       (lambda () (equal (gethash "state" (romacs-agent--read-status session)) "running")) 5 "running"))
    (romacs-agent-cold-tests--legacy dir)
    (let ((froms (romacs-agent-cold-tests--attach-froms)))
      (romacs-agent-cold-tests--drop session)
      (setq session (romacs-agent--load dir))
      (romacs-agent-cold-tests--wait (lambda () (romacs-agent-caught-up session)) 10 "attach")
      (should (equal (car froms) '(1)))
      (should (eq (romacs-agent-state session) 'running))
      (should (plist-get (romacs-agent-driver-state session) :prompt)))))

(defun romacs-agent-cold-tests--owed-ends (session reload)
  "Check that SESSION's ends its busy parent was not given survive RELOAD,
a function that loads it again and returns it, as a restart does: they
are read back a slice at a time once it is attached, handed on together
in order, and given once the parent is free.  Its journal must be longer
than a slice by the time its first end is."
  (let ((parent (romacs-agent-cold-tests--parent 'running)) (recovering 'unset) (delivered nil))
    ;; Its wake is never run: busy, the parent takes none.
    (puthash romacs-agent-cold-tests--parent-id t romacs-agent-tools--waking)
    (romacs-agent-cold-tests--turns session '("one" "two" "three"))
    (romacs-agent-cold-tests--wait (lambda () (= (length (romacs-agent-cold-tests--pending)) 3)) 5 "owed")
    (should (romacs-agent--owed-p session))
    (let ((owed (romacs-agent-cold-tests--pending))
          (seen (lambda (s) (setq recovering (romacs-agent--recovering-ends-p s)))))
      (romacs-agent-cold-tests--drop session)
      ;; A restart: what this process handed on is gone, the mark kept.
      (clrhash romacs-agent-tools--pending)
      (add-hook 'romacs-agent-caught-up-functions seen 100)
      (unwind-protect
          (let ((romacs-agent--drain-turn 0))
            (setq session (funcall reload))
            ;; A restore hands its tasks on at once, their replay not
            ;; over: what it owes is not known yet, so its mark stays.
            (romacs-agent-tools--wake-missed)
            (should (romacs-agent--owed-p session))
            (romacs-agent-cold-tests--wait (lambda () (equal (romacs-agent-cold-tests--pending) owed)) 10 "handed on"))
        (remove-hook 'romacs-agent-caught-up-functions seen))
      ;; Attached before they were read: never all at once.
      (should (eq recovering t))
      (should (equal (mapcar #'cadr (gethash romacs-agent-cold-tests--parent-id romacs-agent-tools--pending))
                     (reverse owed)))
      (setf (romacs-agent-state parent) 'idle)
      (cl-letf (((symbol-function 'romacs-agent-tools--deliver)
                 (lambda (_s text done &rest _) (push text delivered) (funcall done))))
        (romacs-agent-tools--flush parent))
      (should (= (length delivered) 1))
      (should (= (cl-count-if (lambda (line) (string-prefix-p "Delegated task" line))
                              (split-string (car delivered) "\n"))
                 3))
      (should (= (romacs-agent-tools--woken session) (car (last owed)))))))

(ert-deftest romacs-agent-ends-a-cold-summary-left-out-still-reach-the-parent ()
  "A delegated session's ends its busy parent was not given yet survive a
cold attach that replays its last alone: all are read back, without
holding up the attach, handed on, and given once the parent is free."
  (romacs-agent-cold-tests--with (:pad 30000 :options (:parent "p0000000-1111-4111-8111-111111111111"))
    (romacs-agent-cold-tests--owed-ends session (lambda () (romacs-agent--load dir)))))

(ert-deftest romacs-agent-ends-of-a-host-s-earlier-run-still-reach-the-parent ()
  "A delegated session's ends owed its parent from its host's earlier run
survive the host starting again, no prompt given it yet: a cold attach
reads them back from the journal."
  (romacs-agent-cold-tests--with (:pad 30000 :options (:parent "p0000000-1111-4111-8111-111111111111"))
    (romacs-agent-cold-tests--owed-ends
     session (lambda ()
               (romacs-agent-cold-tests--clean proc)
               (setq proc (romacs-agent-cold-tests--host host dir sock script 30000))
               (romacs-agent--load dir)))))

(ert-deftest romacs-agent-ends-of-a-switched-session-are-read-forward ()
  "A session that switched harness reads the ends it owes back from its
journal's start, its run notes telling its harness: it looks none up
back from a record (`romacs-agent--harness-at')."
  (romacs-agent-cold-tests--with (:pad 30000 :options (:parent "p0000000-1111-4111-8111-111111111111"))
    (let ((inside nil) (scans 0))
      (cl-letf* ((fold (symbol-function 'romacs-agent--fold-slices))
                 ((symbol-function 'romacs-agent--fold-slices)
                  (lambda (&rest args) (setq inside t) (unwind-protect (apply fold args) (setq inside nil))))
                 (at (symbol-function 'romacs-agent--harness-at))
                 ((symbol-function 'romacs-agent--harness-at)
                  (lambda (&rest args) (when inside (cl-incf scans)) (apply at args))))
        (romacs-agent-cold-tests--owed-ends
         session (lambda ()
                   (let* ((file (expand-file-name "manifest.json" dir)) (manifest (romacs-agent--read-json file)))
                     (puthash "startHarness" "agy" manifest)
                     (romacs-agent--write-json file manifest))
                   (romacs-agent--load dir))))
      (should (= scans 0)))))

(ert-deftest romacs-agent-owed-ends-read-back-hold-the-mark-and-a-failure-lets-go ()
  "While a session's owed ends are read back its `owed' mark stays; a
read failing on a later slice lets its ends go on, and its mark with
them when none is wanted; ends read at once, one wanted, keep it."
  (let* ((root (make-temp-file "romacs-cold-owed-" t))
         (session (romacs-agent--make :id "0bed0000-1111-4111-8111-111111111111" :harness 'agy :dir root
                                      :options (list :parent romacs-agent-cold-tests--parent-id)))
         (slices 0) (woken 0))
    (cl-letf (((symbol-function 'romacs-agent--marks-dir) (lambda () (expand-file-name "marks" root)))
              ;; Its parent recorded: its ends have somewhere to go.
              ((symbol-function 'romacs-agent--takes-ends-p) #'always)
              ((symbol-function 'romacs-agent--fold-slices)
               (lambda (&rest _) (if (= (cl-incf slices) 1) 100 (error "Journal gone"))))
              ((symbol-function 'romacs-agent-tools--wake-replayed) (lambda (_) (cl-incf woken))))
      (unwind-protect
          (progn
            (romacs-agent-mark (romacs-agent-id session) 'owed t)
            (romacs-agent--read-owed-ends session 0 50)
            (should (romacs-agent--recovering-ends-p session))
            (romacs-agent-tools--owed-paid session)
            (should (romacs-agent--owed-p session))
            (romacs-agent-cold-tests--wait (lambda () (not (romacs-agent--recovering-ends-p session))) 2 "the failed slice")
            (should (= slices 2))
            (should (= woken 1))
            (should-not (romacs-agent--owed-p session))
            ;; Read at once, an older end found: it is wanted, so marked still.
            (romacs-agent-mark (romacs-agent-id session) 'owed t)
            (cl-letf (((symbol-function 'romacs-agent--fold-slices)
                       (lambda (probe &rest _) (push (list 7) (romacs-agent-ends probe)) nil)))
              (romacs-agent--read-owed-ends session 0 50))
            (should (assoc 7 (romacs-agent-ends session)))
            (should-not (romacs-agent--recovering-ends-p session))
            (should (romacs-agent--owed-p session))
            (should (= woken 1)))
        (delete-directory root t)))))

(ert-deftest romacs-agent-a-steer-without-its-first-prompt-opens-no-turn ()
  "A long journal's last records whose only prompt follows output, no
turn's end before it (a steer, the prompt it superseded further back),
open no turn there; ones whose prompt follows a turn's end do, in them
or in the journal just before them.  A tail of a prompt alone written
just after output (its seq the record's after it) is such a steer."
  (romacs-agent-cold-tests--with ()
    (romacs-agent-cold-tests--turns session '("one" "two"))
    (let* ((records (romacs-agent-cold-tests--journal dir))
           (out-p (lambda (record key)
                    (let ((out (gethash "out" record)))
                      (and (hash-table-p out)
                           (if (equal key "stopReason")
                               (and (hash-table-p (gethash "result" out)) (gethash key (gethash "result" out)))
                             (equal (gethash "method" out) key))))))
           (prompt (cl-position-if #'romacs-agent--record-request records :from-end t))
           (done (cl-position-if (lambda (r) (funcall out-p r "stopReason")) records :end prompt :from-end t))
           (chunk (cl-position-if (lambda (r) (funcall out-p r "session/update")) records :end done :from-end t))
           (handshake (list (car records))))
      (should (and prompt done chunk))
      (should (romacs-agent--tail-opens-turn-p session (nthcdr done records) handshake))
      (should-not (romacs-agent--tail-opens-turn-p session (cons (nth chunk records) (nthcdr prompt records)) handshake))
      ;; The tail its prompt alone: what the journal holds before it tells.
      (should (romacs-agent--tail-opens-turn-p session (nthcdr prompt records) handshake))
      (let ((steer (copy-hash-table (nth prompt records))))
        (puthash "seq" (gethash "seq" (nth (1+ chunk) records)) steer)
        (should-not (romacs-agent--tail-opens-turn-p session (list steer) handshake))
        ;; A later turn whole after it lets no steer through.
        (should-not (romacs-agent--tail-opens-turn-p session (cons steer (nthcdr done records)) handshake))))))

(ert-deftest romacs-agent-a-legacy-host-at-work-replays-from-the-start ()
  "A legacy host's long journal is not folded near its end while a turn
is under way, its prompt there or not (a steer may have superseded
another): the attach replays from the start, the turn under way still."
  (romacs-agent-cold-tests--with (:pad 30000)
    (romacs-agent-cold-tests--turns session '("one" "two" "three" "four"))
    (romacs-agent-send session "pause")
    (romacs-agent-cold-tests--wait
     (lambda () (equal (gethash "state" (romacs-agent--read-status session)) "running")) 5 "running")
    (romacs-agent-cold-tests--legacy dir)
    (let ((froms (romacs-agent-cold-tests--attach-froms)))
      (romacs-agent-cold-tests--drop session)
      (setq session (romacs-agent--load dir))
      (romacs-agent-cold-tests--wait (lambda () (romacs-agent-caught-up session)) 10 "attach")
      (should (equal (car froms) '(1)))
      (should (eq (romacs-agent-state session) 'running))
      (should (plist-get (romacs-agent-driver-state session) :prompt)))))

(ert-deftest romacs-agent-a-failed-write-after-a-cut-replay-is-owed-still ()
  "A manifest write that fails after a replay cut short is owed still,
and the attachment's end is handled whole: its relays let go, its
attaching again scheduled."
  (romacs-agent-cold-tests--with ()
    (romacs-agent-cold-tests--turns session '("one"))
    (romacs-agent-cold-tests--drop session)
    (romacs-agent-cold-tests--forget-conversation dir)
    (romacs-agent-cold-tests--wait (lambda () (null (gethash id romacs-agent-tools--scheduled))) 2 "drop settled")
    (let ((detached 0) (reattached 0))
      (cl-letf* ((handle (symbol-function 'romacs-agent--apply-attachment-record))
                 ((symbol-function 'romacs-agent--apply-attachment-record)
                  (lambda (s p record)
                    (if (and (hash-table-p record) (gethash "attached" record))
                        (delete-process p)
                      (funcall handle s p record))))
                 ((symbol-function 'romacs-agent--reattach-later) (lambda (&rest _) (cl-incf reattached)))
                 (detach (symbol-function 'romacs-agent-relay-detached))
                 ((symbol-function 'romacs-agent-relay-detached) (lambda (id) (cl-incf detached) (funcall detach id)))
                 ((symbol-function 'romacs-agent--update-manifest)
                  (lambda (&rest _) (signal 'file-error '("Writing" "No space left on device")))))
        (setq session (romacs-agent--load dir))
        (romacs-agent-cold-tests--wait (lambda () (null (romacs-agent-connection session))) 5 "cut")
        (should (gethash session romacs-agent--manifest-owed))
        (should (= detached 1))
        (should (= reattached 1))))))

(ert-deftest romacs-agent-a-restarted-host-s-request-ids-go-on ()
  "A host started again, no prompt given it yet, tells a cold attach its
journal's last request id: the next prompt's is above it."
  (romacs-agent-cold-tests--with ()
    (romacs-agent-cold-tests--turns session '("one" "two" "three"))
    (let ((requests (romacs-agent-cold-tests--max-request dir)))
      (romacs-agent-cold-tests--drop session)
      (romacs-agent-cold-tests--clean proc)
      (setq proc (romacs-agent-cold-tests--host host dir sock script 10))
      (setq session (romacs-agent--load dir))
      (romacs-agent-cold-tests--wait (lambda () (and (romacs-agent-caught-up session) (romacs-agent--ready-p session)))
                                     10 "attached again")
      (should (= (romacs-agent-turns session) 3))
      (should (> (romacs-agent-request-id session) requests)))))

(ert-deftest romacs-agent-a-replay-cut-short-does-what-it-put-off ()
  "A replay whose attachment ends before it is over (no acknowledgement)
still writes the manifest it put off and hands its parent the end it
held."
  (romacs-agent-cold-tests--with (:options (:parent "p0000000-1111-4111-8111-111111111111"))
    (romacs-agent-cold-tests--turns session '("one" "two"))
    (romacs-agent-cold-tests--drop session)
    (romacs-agent-cold-tests--forget-conversation dir)
    (romacs-agent-cold-tests--wait (lambda () (null (gethash id romacs-agent-tools--scheduled))) 2 "drop settled")
    (romacs-agent-cold-tests--parent 'idle)
    (let ((delivered nil))
      (cl-letf* ((handle (symbol-function 'romacs-agent--apply-attachment-record))
                 ((symbol-function 'romacs-agent--apply-attachment-record)
                  (lambda (s p record)
                    (if (and (hash-table-p record) (gethash "attached" record))
                        (delete-process p)
                      (funcall handle s p record))))
                 ((symbol-function 'romacs-agent--reattach-later) #'ignore)
                 ((symbol-function 'romacs-agent-tools--deliver)
                  (lambda (_s text done &rest _) (push text delivered) (funcall done))))
        (setq session (romacs-agent--load dir))
        (romacs-agent-cold-tests--wait (lambda () (null (romacs-agent-connection session))) 5 "cut")
        (should-not (romacs-agent-caught-up session))
        (should (equal (gethash "harnessSession" (romacs-agent--manifest-of session))
                       "11111111-1111-4111-8111-111111111111"))
        (romacs-agent-cold-tests--wait (lambda () delivered) 3 "the parent's wake")
        (should (= (length delivered) 1))))))

(ert-deftest romacs-agent-catch-up-redraws-and-wakes-once-it-is-over ()
  "Replay quietly, redraw once at catch-up and once on settlement.
Putting the settled harness to sleep must leave the views alone."
  (romacs-agent-cold-tests--with (:options (:parent "p0000000-1111-4111-8111-111111111111" :wake "all"))
    (romacs-agent-cold-tests--turns session (mapcar #'number-to-string (number-sequence 1 10)))
    (romacs-agent-cold-tests--legacy dir)
    (should (> (length (romacs-agent-cold-tests--journal dir)) 50))
    (romacs-agent-cold-tests--drop session)
    (romacs-agent-cold-tests--forget-conversation dir)
    ;; What its drop redraws is drawn, and its live turns' wakes made, before it loads again.
    (romacs-agent-cold-tests--wait (lambda () (and (null romacs-agent-ui--children-timer)
                                                   (null (gethash id romacs-agent-tools--scheduled))))
                                   2 "drop settled")
    (romacs-agent-cold-tests--parent 'idle)
    (let* ((redraws nil) (scheduled 0) (writes 0) (slices 0) (records 0) (delivered nil)
           (hook (lambda ()
                   (push (cond ((not (and session (romacs-agent-caught-up session))) 'during)
                               ((romacs-agent-settled-p session) 'settled)
                               (t 'after)) redraws)))
           (romacs-agent-ui-changed-hook (cons hook romacs-agent-ui-changed-hook))
           (romacs-agent--drain-turn 0))
      (cl-letf* ((record (symbol-function 'romacs-agent--record))
                 ((symbol-function 'romacs-agent--record)
                  (lambda (s r)
                    (funcall record s r)
                    (unless (romacs-agent-caught-up s)
                      (cl-incf records)
                      (when (gethash (romacs-agent-id s) romacs-agent-tools--scheduled) (cl-incf scheduled)))))
                 (put (symbol-function 'romacs-agent--manifest-put))
                 ((symbol-function 'romacs-agent--manifest-put)
                  (lambda (s &rest fields)
                    (unless (romacs-agent-caught-up s) (cl-incf writes))
                    (apply put s fields)))
                 (drain (symbol-function 'romacs-agent--drain-later))
                 ((symbol-function 'romacs-agent--drain-later)
                  (lambda (p) (cl-incf slices) (funcall drain p)))
                 ((symbol-function 'romacs-agent-tools--deliver)
                  (lambda (_s _text done &rest _)
                    (push (if (romacs-agent-caught-up session) 'after 'during) delivered)
                    (funcall done))))
        (setq session nil)
        (setq session (romacs-agent--load dir))
        (romacs-agent-cold-tests--wait (lambda () (romacs-agent-caught-up session)) 10 "catch-up")
        (romacs-agent-cold-tests--wait (lambda () (memq 'after redraws)) 2 "the redraw")
        (romacs-agent-cold-tests--wait (lambda () delivered) 3 "the parent's wake")
        (romacs-agent-cold-tests--wait
         (lambda () (and (memq 'settled redraws) (null (romacs-agent-connection session))
                         (null romacs-agent-ui--children-timer)))
         3 "the settlement redraw and supervisor shutdown"))
      (should (> records 50))
      (should (> slices 10))
      (should (romacs-agent-settled-p session))
      (should (equal redraws '(settled after)))
      (should (= scheduled 0))
      (should (equal delivered '(after)))
      (should (= writes 0))
      ;; Written once caught up: the conversation its replay came to.
      (should (equal (gethash "harnessSession" (romacs-agent--manifest-of session))
                     "11111111-1111-4111-8111-111111111111"))
      (should (= (romacs-agent-turns session) 10)))))

(provide 'romacs-agent-cold-start-tests)
;;; romacs-agent-cold-start-tests.el ends here
