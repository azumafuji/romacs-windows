;;; romacs-agent-tail-tests.el --- A long chat draws its last turns -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
(require 'ert)
(require 'romacs-agent-test-stored)
(require 'cl-lib)
(require 'romacs-mcp)
(require 'romacs-test-socket)

;; Loading romacs-agent installs romacs-agent-tools: the endpoint's
;; registrations are left as they were.
(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent)
  (require 'romacs-agent-claude)
  (require 'romacs-agent-codex)
  (require 'romacs-agent-ui))

(defconst romacs-agent-tail-tests--id "7e570000-2222-4333-8444-555566667777")

(defun romacs-agent-tail-tests--line (seq key value)
  "Record SEQ's line as the supervisor writes it: keys sorted."
  (concat (json-serialize (romacs-mcp--object key value "seq" seq "t" (+ 1794600000.25 seq))) "\n"))

(defun romacs-agent-tail-tests--turn (n seq &optional padding unended)
  "Turn N's lines from SEQ: its prompt, its answer (PADDING characters
more, or 100001 of its character when it is (char . C)), its result, unless UNENDED
\(the next prompt steers it)."
  (concat (romacs-agent-tail-tests--line
           seq "in" (romacs-mcp--object "message" (romacs-mcp--object "content" (format "question %d" n) "role" "user")
                                        "romacsRequest" n "type" "user"))
          (romacs-agent-tail-tests--line
           (+ seq 1) "out" (romacs-mcp--object
                            "message" (romacs-mcp--object
                                       "content" (vector (romacs-mcp--object
                                                          "text" (concat (format "answer %d" n)
                                                                         (if (consp padding) (make-string 100001 (cdr padding))
                                                                           (make-string (or padding 0) ?.)))
                                                          "type" "text"))
                                       "id" (format "m%d" n))
                            "parent_tool_use_id" :null "type" "assistant"))
          (if unended ""
            (romacs-agent-tail-tests--line
             (+ seq 2) "out" (romacs-mcp--object "result" (format "answer %d" n) "type" "result")))))

(defun romacs-agent-tail-tests--with-session (turns padding body &optional unended)
  "Call BODY with a session whose journal holds TURNS turns, each answer
PADDING characters long, and its journal's file; turn UNENDED has no
result."
  (let* ((root (make-temp-file "romacs-tail-" t))
         (run (romacs-test-socket-directory "tail-"))
         (process-environment (append (list (concat "XDG_STATE_HOME=" root "/state")
                                            (concat "XDG_RUNTIME_DIR=" run))
                                      process-environment))
         (romacs-agent--sessions (make-hash-table :test #'equal))
         (dir (expand-file-name romacs-agent-tail-tests--id (romacs-agent--state-root)))
         (journal (expand-file-name "journal.jsonl" dir)))
    (unwind-protect
        (progn
          (make-directory dir t)
          (romacs-agent--write-json (expand-file-name "manifest.json" dir)
                                    (romacs-mcp--object "id" romacs-agent-tail-tests--id "harness" "claude"
                                                        "provider" "claude" "cwd" root "title" "tail" "titleAuto" :false
                                                        "argv" [] "options" (romacs-mcp--object) "seenSeq" 0
                                                        "hostSocket" (expand-file-name "none/host.sock" root)))
          (let ((coding-system-for-write 'utf-8-unix))
            (write-region (concat (romacs-agent-tail-tests--line 1 "note" (romacs-mcp--object "type" "run"))
                                  (mapconcat (lambda (n) (romacs-agent-tail-tests--turn n (+ 2 (* 3 (1- n))) padding (eql n unended)))
                                             (number-sequence 1 turns) ""))
                          nil journal nil 'silent))
          (cl-letf (((symbol-function 'romacs-agent--keep-models) #'ignore))
            (romacs-agent-restore)
            (funcall body (romacs-agent-get romacs-agent-tail-tests--id) journal)))
      (when (cdr romacs-agent-store--db)
        (ignore-errors (sqlite-close (cdr romacs-agent-store--db)))
        (setq romacs-agent-store--db nil))
      (ignore-errors (romacs-agent-store--release-owner))
      (delete-directory root t)
      (delete-directory run t))))

(defun romacs-agent-tail-tests--byte-of (journal text)
  "The byte at which JOURNAL's line holding TEXT starts."
  (with-temp-buffer
    (set-buffer-multibyte nil)
    (insert-file-contents-literally journal)
    (search-forward text)
    (1- (line-beginning-position))))

(defun romacs-agent-tail-tests--prompt-byte (journal n)
  "The byte at which prompt N starts in JOURNAL."
  (romacs-agent-tail-tests--byte-of journal (format "\"question %d\"" n)))

(defun romacs-agent-tail-tests--write (journal &rest records)
  "Replace JOURNAL with the UTF-8 lines in RECORDS."
  (let ((coding-system-for-write 'utf-8-unix))
    (write-region (apply #'concat records) nil journal nil 'silent)))

(ert-deftest romacs-agent-journal-tail-finds-the-last-prompts ()
  ;; From the journal's end, as far back as its last prompts go: a span
  ;; begun inside a record (answers longer than the first span) is no
  ;; prompt's line.
  ;; Answers of two- and three-byte characters put spans' starts inside
  ;; them: a byte is still a byte.
  (dolist (padding '(0 100000 (char . ?é) (char . ?漢)))
    (romacs-agent-tail-tests--with-session
     5 padding
     (lambda (session journal)
       (should (equal (romacs-agent--journal-tail session 2)
                      (cons (romacs-agent-tail-tests--byte-of journal "\"question 4\"") 2)))
       (should (equal (romacs-agent--journal-tail session 4)
                      (cons (romacs-agent-tail-tests--byte-of journal "\"question 2\"") 4)))
       ;; No more than that many: the whole journal, and how many it holds.
       (should (equal (romacs-agent--journal-tail session 5) '(nil . 5)))
       (should (equal (romacs-agent--journal-tail session 9) '(nil . 5)))))))

(ert-deftest romacs-agent-journal-tail-starts-where-no-turn-is-under-way ()
  ;; Prompt 4 came while turn 3 went on: a replay from it would parse
  ;; turn 3's end without its start, so the tail starts at prompt 3.
  (romacs-agent-tail-tests--with-session
   5 0
   (lambda (session journal)
     (should (equal (romacs-agent--journal-file-tail session 2)
                    (cons (romacs-agent-tail-tests--prompt-byte journal 3) 3))))
   3))

(ert-deftest romacs-agent-journal-file-tail-cuts-after-renew-or-exit ()
  (romacs-agent-tail-tests--with-session
   0 0
   (lambda (session journal)
     (dolist (boundary (list (romacs-agent-tail-tests--line 3 "note" (romacs-mcp--object "type" "renew"))
                             (romacs-agent-tail-tests--line 3 "exit" 0)))
       (ert-info ((format "Run boundary %s" boundary))
         (romacs-agent-tail-tests--write
          journal (romacs-agent-tail-tests--turn 1 1 nil t) boundary
          (romacs-agent-tail-tests--turn 2 4) (romacs-agent-tail-tests--turn 3 7))
         (should (equal (romacs-agent--journal-file-tail session 2)
                        (cons (romacs-agent-tail-tests--prompt-byte journal 2) 2))))))))

(defun romacs-agent-tail-tests--codex-turn (n seq)
  "Codex prompt N and its completion, starting at SEQ."
  (let ((input (vector (romacs-mcp--object "text" (format "question %d" n) "type" "text")))
        (turn (romacs-mcp--object "id" (format "t%d" n) "status" "completed")))
    (concat (romacs-agent-tail-tests--line
             seq "in" (romacs-mcp--object "id" (format "turn/start:%d" n)
                                         "method" "turn/start"
                                         "params" (romacs-mcp--object "input" input "threadId" "th")
                                         "romacsRequest" n))
            (romacs-agent-tail-tests--line
             (1+ seq) "out" (romacs-mcp--object "method" "turn/completed"
                                              "params" (romacs-mcp--object "threadId" "th" "turn" turn))))))

(ert-deftest romacs-agent-journal-file-tail-decodes-both-harnesses-across-a-switch ()
  (romacs-agent-tail-tests--with-session
   0 0
   (lambda (session journal)
     (let ((claude (romacs-agent-tail-tests--line 1 "note" (romacs-mcp--object "type" "run" "harness" "claude")))
           (codex (romacs-agent-tail-tests--line 9 "note" (romacs-mcp--object "type" "run" "harness" "codex"))))
       (romacs-agent-tail-tests--write
        journal claude (romacs-agent-tail-tests--turn 1 2) (romacs-agent-tail-tests--turn 2 5)
        (romacs-agent-tail-tests--line 8 "note" (romacs-mcp--object "type" "renew" "harness" "codex" "provider" "codex"))
        codex (romacs-agent-tail-tests--codex-turn 3 10) (romacs-agent-tail-tests--codex-turn 4 12))
       ;; The driver's run lookup uses SQLite, while the cuts use the file.
       (romacs-agent-test-old-records session (list claude codex))
       (romacs-agent--manifest-put session "startHarness" "claude" "harness" "codex" "provider" "codex")
       (setf (romacs-agent-harness session) 'codex)
       (cl-loop for n from 2 to 4
                for turns downfrom 3
                do (should (equal (romacs-agent--journal-file-tail session turns)
                                  (cons (romacs-agent-tail-tests--prompt-byte journal n) turns))))))))

(ert-deftest romacs-agent-journal-file-tail-replays-a-turn-longer-than-the-budget ()
  (romacs-agent-tail-tests--with-session
   1 100000
   (lambda (session journal)
     (let ((budget 65536)
           (end (file-attribute-size (file-attributes journal))))
       (should (< (romacs-agent-tail-tests--prompt-byte journal 1) (- end budget)))
       ;; FROM requests the full replay as documented.  The docstring
       ;; describes its count (one); the bounded scan counts zero in its window.
       (should-not (car (romacs-agent--journal-file-tail session 1 end nil budget)))
       (should (equal (romacs-agent--journal-file-tail session 1 end nil 'none)
                      '(nil . 1)))))))

(ert-deftest romacs-agent-journal-file-tail-honors-the-400-record-reach ()
  (romacs-agent-tail-tests--with-session
   0 0
   (lambda (session journal)
     (dolist (distance '(399 400 401))
       (ert-info ((format "Completion %d records back" distance))
         (romacs-agent-tail-tests--write
          journal (romacs-agent-tail-tests--turn 1 1)
          (mapconcat (lambda (seq)
                       (romacs-agent-tail-tests--line seq "note" (romacs-mcp--object "type" "status")))
                     (number-sequence 4 (+ distance 2)) "")
          (romacs-agent-tail-tests--turn 2 (+ distance 3))
          (romacs-agent-tail-tests--turn 3 (+ distance 6)))
         (should (equal (romacs-agent--journal-file-tail session 2)
                        (if (= distance 401) '(nil . 3)
                          (cons (romacs-agent-tail-tests--prompt-byte journal 2) 2)))))))))

(ert-deftest romacs-agent-journal-file-tail-uses-the-earliest-cut-at-the-budget ()
  (romacs-agent-tail-tests--with-session
   5 70000
   (lambda (session journal)
     (let* ((end (file-attribute-size (file-attributes journal)))
            (start (+ (romacs-agent-tail-tests--byte-of journal "\"text\":\"answer 1") 500))
            (budget (- end start)))
       ;; Turn 1 starts before the window, but its completion is in it.
       (should (equal (romacs-agent--journal-file-tail session 9 end nil budget)
                      (cons (romacs-agent-tail-tests--prompt-byte journal 2) 4)))))))

(ert-deftest romacs-agent-journal-file-tail-starts-inside-a-utf-8-character ()
  (romacs-agent-tail-tests--with-session
   0 0
   (lambda (session journal)
     (let* ((note (romacs-agent-tail-tests--line
                   1 "note" (romacs-mcp--object "type" "status" "text" (make-string 128 ?é))))
            (start (1+ (string-bytes (substring note 0 (string-match "é" note))))))
       (romacs-agent-tail-tests--write
        journal note (romacs-agent-tail-tests--turn 1 2 '(char . ?漢))
        (romacs-agent-tail-tests--turn 2 5) (romacs-agent-tail-tests--turn 3 8))
       (let* ((end (file-attribute-size (file-attributes journal)))
              (budget (- end start)))
         (should (equal (romacs-agent--journal-file-tail session 2 end nil budget)
                        (cons (romacs-agent-tail-tests--prompt-byte journal 2) 2))))))))

(ert-deftest romacs-agent-journal-file-tail-replays-all-for-a-wide-request ()
  (romacs-agent-tail-tests--with-session
   5 0
   (lambda (session _journal)
     (should (equal (romacs-agent--journal-file-tail session 9) '(nil . 5))))))

(ert-deftest romacs-agent-journal-file-tail-parses-each-line-at-most-once ()
  (romacs-agent-tail-tests--with-session
   0 0
   (lambda (session journal)
     (let* ((records (mapconcat (lambda (n)
                                 (romacs-agent-tail-tests--turn
                                  n (1+ (* 3 (1- n))) (and (= n 651) 262144)
                                  (<= 651 n 679)))
                               (number-sequence 1 1000) ""))
            (lines (cl-count ?\n records))
            (parsed 0)
            (parsed-lines (make-hash-table :test #'equal))
            (result nil))
       (romacs-agent-tail-tests--write journal records)
       ;; The first span starts in turn 651's answer, so both that span
       ;; and the larger span examine the prompts that steer turn 651.
       (cl-letf* ((parse (symbol-function 'json-parse-string))
                  ((symbol-function 'json-parse-string)
                   (lambda (line &rest args)
                     (cl-incf parsed)
                     (puthash line t parsed-lines)
                     (apply parse line args))))
         (setq result (romacs-agent--journal-file-tail session 321)))
       (should (equal result (cons (romacs-agent-tail-tests--prompt-byte journal 651) 350)))
       ;; Byte offsets identify the same lines across both spans.  The
       ;; whole journal is read by the larger span, so bound the total
       ;; parses for this call by its line count.  Each line has a unique
       ;; seq, so a repeated parser input identifies a repeated record.
       (should (<= parsed lines))
       (should (= parsed (hash-table-count parsed-lines)))))))

(defun romacs-agent-tail-tests--prompt-line (n seq)
  "Codex turn N's prompt line, its record SEQ."
  (let ((turn (romacs-agent-tail-tests--codex-turn n seq)))
    (substring turn 0 (1+ (string-match "\n" turn)))))

(defun romacs-agent-tail-tests--pad-note (seq)
  "A 256 KiB status note, record SEQ: the next span starts before it."
  (romacs-agent-tail-tests--line seq "note" (romacs-mcp--object "type" "status" "text" (make-string 262144 ?.))))

(defun romacs-agent-tail-tests--run-note (seq harness)
  "A run note for HARNESS, record SEQ."
  (romacs-agent-tail-tests--line seq "note" (romacs-mcp--object "type" "run" "harness" harness)))

(ert-deftest romacs-agent-journal-tail-a-stateful-decoder-is-told-each-walk ()
  ;; The probe's state, set by an earlier walk, tells a later one.
  (romacs-agent-define-harness
   'tail-stateful
   :decode-context (lambda (probe _direction _object)
                     (prog1 (romacs-agent-driver-state probe)
                       (setf (romacs-agent-driver-state probe) '(:seen t))))
   :decode (lambda (_direction _object seen) (when seen (list (list :type 'done)))))
  (romacs-agent-tail-tests--with-session
   0 0
   (lambda (session journal)
     (setf (romacs-agent-harness session) 'tail-stateful)
     (romacs-agent-tail-tests--write
      journal (romacs-agent-tail-tests--prompt-line 1 1) (romacs-agent-tail-tests--pad-note 2)
      (romacs-agent-tail-tests--line 3 "out" (romacs-mcp--object "type" "result"))
      (romacs-agent-tail-tests--prompt-line 2 4) (romacs-agent-tail-tests--prompt-line 3 5))
     (let ((result (romacs-agent--journal-tail session 2))
           (expect (cons (romacs-agent-tail-tests--prompt-byte journal 2) 2)))
       (should (equal result expect))))))

(ert-deftest romacs-agent-journal-file-tail-tells-a-record-in-each-walk-s-context ()
  ;; A Codex child's completion reads `done' once a walk past the Claude
  ;; run has cleared the probe's thread: the next span's walk must say so.
  (romacs-agent-tail-tests--with-session
   0 0
   (lambda (session journal)
     (let ((claude (romacs-agent-tail-tests--run-note 1 "claude"))
           (codex (romacs-agent-tail-tests--run-note 10 "codex")))
       (romacs-agent-tail-tests--write
        journal claude (romacs-agent-tail-tests--prompt-line 1 2) (romacs-agent-tail-tests--pad-note 3)
        (romacs-agent-tail-tests--line 4 "out"
         (romacs-mcp--object "type" "assistant" "message"
          (romacs-mcp--object "id" "m" "content" (vector (romacs-mcp--object "text" "continues" "type" "text")))))
        (romacs-agent-tail-tests--prompt-line 2 5)
        (romacs-agent-tail-tests--line 6 "out" (romacs-mcp--object "type" "result" "result" "end"))
        (romacs-agent-tail-tests--line 7 "note" (romacs-mcp--object "type" "renew" "harness" "codex"))
        (romacs-agent-tail-tests--line 8 "exit" 0) codex
        (romacs-agent-tail-tests--line 11 "out"
         (romacs-mcp--object "method" "item/agentMessage/delta" "params"
                             (romacs-mcp--object "threadId" "th" "itemId" "i" "delta" "work")))
        (romacs-agent-tail-tests--line 12 "out"
         (romacs-mcp--object "method" "turn/completed" "params"
          (romacs-mcp--object "threadId" "child" "turn" (romacs-mcp--object "id" "child-t" "status" "completed"))))
        (romacs-agent-tail-tests--prompt-line 3 13) (romacs-agent-tail-tests--prompt-line 4 14))
       (romacs-agent-test-old-records session (list claude codex))
       (romacs-agent--manifest-put session "startHarness" "claude" "harness" "codex")
       (setf (romacs-agent-harness session) 'codex
             (romacs-agent-harness-session session) "th")
       (let ((result (romacs-agent--journal-file-tail session 2))
             (expect (cons (romacs-agent-tail-tests--prompt-byte journal 3) 2)))
         (should (equal result expect)))))))

(ert-deftest romacs-agent-journal-tail-a-missing-harness-skips-its-output ()
  ;; Its output tells nothing; the exit before it still does.
  (romacs-agent-tail-tests--with-session
   0 0
   (lambda (session journal)
     (romacs-agent--manifest-put session "harness" "tail-unavailable" "provider" "tail-unavailable")
     (let ((session (romacs-agent--of-manifest
                     (romacs-agent-dir session) (romacs-agent--manifest-of session))))
       (should-not (romacs-agent-events-p session))
       (romacs-agent-tail-tests--write
        journal (romacs-agent-tail-tests--prompt-line 1 1)
        (romacs-agent-tail-tests--line 2 "exit" 0)
        (romacs-agent-tail-tests--line 3 "out" (romacs-mcp--object "type" "unknown"))
        (romacs-agent-tail-tests--prompt-line 2 4) (romacs-agent-tail-tests--prompt-line 3 5))
       (let* ((result (condition-case err (romacs-agent--journal-tail session 2)
                        (error (cons 'error err))))
              (expected (cons (romacs-agent-tail-tests--prompt-byte journal 2) 2)))
         (should (equal result expected)))))))

(ert-deftest romacs-agent-journal-tail-decodes-an-out-record-with-a-note-or-input ()
  ;; An out record that also carries a note or an input is still decoded.
  (romacs-agent-define-harness
   'tail-mixed
   :decode (lambda (_direction object _context)
             (when (gethash "result" object) (list (list :type 'done)))))
  (romacs-agent-tail-tests--with-session
   0 0
   (lambda (session journal)
     (setf (romacs-agent-harness session) 'tail-mixed)
     (dolist (extra '(("note" . "status") ("in" . "handshake")))
       (romacs-agent-tail-tests--write
        journal (romacs-agent-tail-tests--prompt-line 1 1) (romacs-agent-tail-tests--pad-note 2)
        (concat (json-serialize (romacs-mcp--object
                                  "out" (romacs-mcp--object "result" "done")
                                  (car extra) (romacs-mcp--object "type" (cdr extra))
                                  "seq" 3 "t" 1794600003.25)) "\n")
        (romacs-agent-tail-tests--prompt-line 2 4) (romacs-agent-tail-tests--prompt-line 3 5))
       (let ((result (romacs-agent--journal-tail session 2))
             (expected (cons (romacs-agent-tail-tests--prompt-byte journal 2) 2)))
         (should (equal result expected)))))))

(ert-deftest romacs-agent-journal-span-keys-a-line-alike-decoded-or-raw ()
  ;; The scan's memo keys lines by journal byte, in decoded and raw spans.
  (let ((journal (make-temp-file "tail-offset-"))
        (coding-system-for-write 'no-conversion))
    (unwind-protect
        (progn
          (with-temp-buffer
            (set-buffer-multibyte nil)
            (insert (unibyte-string #xff ?\n))
            (insert (encode-coding-string (concat "{\"pad\":\"" (make-string 50 ?漢) "\"}\n{\"note\":\"é\"}\n{\"target\":true}\n") 'utf-8-unix))
            (write-region (point-min) (point-max) journal nil 'silent))
          (let ((end (file-attribute-size (file-attributes journal))))
            (with-temp-buffer
              (let (keys modes starts)
                (dolist (start '(11 0))
                  (let ((base (romacs-agent--journal-span journal start end)))
                    (push base starts)
                    (push enable-multibyte-characters modes)
                    (when (> base 0)
                      (goto-char (point-min))
                      (narrow-to-region (1+ (line-end-position)) (point-max)))
                    (goto-char (point-min))
                    (search-forward "\"target\"")
                    (beginning-of-line)
                    (push (+ base (1- (position-bytes (point)))) keys)))
                (should (equal (reverse modes) '(t nil)))
                (should (apply #'= keys))))))
      (delete-file journal))))

(ert-deftest romacs-agent-prompt-line-end-fits-every-harness ()
  ;; Claude's prompt, Codex's turn start and its steering: the request id
  ;; Romacs sent it under; a tool's output quoting one is no prompt.
  (dolist (line '("{\"in\":{\"message\":{\"content\":\"hi\",\"role\":\"user\"},\"romacsRequest\":7,\"type\":\"user\"},\"seq\":12,\"t\":1794662969.3}"
                  "{\"in\":{\"id\":\"turn/start:4\",\"method\":\"turn/start\",\"params\":{\"input\":[]},\"romacsRequest\":4},\"seq\":21,\"t\":1794662969.3056054}"))
    (should (string-match-p romacs-agent--prompt-line-end line)))
  (should-not (string-match-p romacs-agent--prompt-line-end
                              "{\"out\":{\"text\":\"\\\"romacsRequest\\\":7},\"},\"seq\":13,\"t\":1.5}")))

(defun romacs-agent-tail-tests--open (session)
  "SESSION's chat, drawn as a chat finds it (`romacs-agent-test-stored'),
point at its end."
  (romacs-agent-test-stored session)
  (let ((buffer (romacs-agent-ui--make-chat session)))
    (with-current-buffer buffer
      (romacs-agent-ui--fill buffer)
      (goto-char (point-max)))
    buffer))

(defun romacs-agent-tail-tests--questions (buffer)
  "The questions BUFFER's chat draws, in order."
  (with-current-buffer buffer
    (let ((found nil) (at (point-min)))
      (while (string-match "question \\([0-9]+\\)" (buffer-string) at)
        (push (string-to-number (match-string 1 (buffer-string))) found)
        (setq at (match-end 0)))
      (nreverse found))))

;; A message streamed, then said whole: the replay passes over its
;; deltas, unparsed, and draws it once.  One cut short has no whole
;; record: its deltas are what it said, and are read.
(defun romacs-agent-tail-tests--streamed (n seq &optional cut)
  "Turn N from SEQ, its answer streamed in two deltas, then its record
unless CUT, then its turn's end."
  (let* ((id (format "msg_%d" n))
         (stream (lambda (seq event)
                   (romacs-agent-tail-tests--line
                    seq "out" (romacs-mcp--object "api_message_id" id "event" event
                                                  "parent_tool_use_id" :null "session_id" "s" "type" "stream_event"
                                                  "uuid" "u"))))
         (delta (lambda (seq text)
                  (funcall stream seq (romacs-mcp--object "delta" (romacs-mcp--object "text" text "type" "text_delta")
                                                          "index" 0 "type" "content_block_delta")))))
    (concat (romacs-agent-tail-tests--line
             seq "in" (romacs-mcp--object "message" (romacs-mcp--object "content" (format "question %d" n) "role" "user")
                                          "romacsRequest" n "type" "user"))
            (funcall stream (+ seq 1) (romacs-mcp--object "message" (romacs-mcp--object "id" id) "type" "message_start"))
            (funcall delta (+ seq 2) "streamed ")
            (funcall delta (+ seq 3) (format "answer %d" n))
            (if cut ""
              (romacs-agent-tail-tests--line
               (+ seq 4) "out" (romacs-mcp--object
                                "message" (romacs-mcp--object
                                           "content" (vector (romacs-mcp--object "text" (format "streamed answer %d" n)
                                                                                 "type" "text"))
                                           "id" id)
                                "parent_tool_use_id" :null "type" "assistant" "uuid" "u")))
            (romacs-agent-tail-tests--line
             (+ seq 5) "out" (romacs-mcp--object "result" "ok" "type" "result")))))

(ert-deftest romacs-agent-journal-tail-bytes-past-odd-lines ()
  ;; A line ending in a carriage return, one with a byte that is no
  ;; UTF-8: the tail's byte is still the prompt's.
  (romacs-agent-tail-tests--with-session
   3 0
   (lambda (session journal)
     (let ((coding-system-for-write 'no-conversion))
       (write-region (concat "{\"note\":{\"type\":\"x\"},\"seq\":90,\"t\":1}\r\n" (unibyte-string #xff) "\n")
                     nil journal t 'silent))
     (let ((coding-system-for-write 'utf-8-unix))
       (write-region (mapconcat (lambda (n) (romacs-agent-tail-tests--turn n (+ 100 (* 3 n)))) '(4 5) "")
                     nil journal t 'silent))
     (should (equal (romacs-agent--journal-tail session 2)
                    (cons (romacs-agent-tail-tests--byte-of journal "\"question 4\"") 2))))))

;;; romacs-agent-tail-tests.el ends here
