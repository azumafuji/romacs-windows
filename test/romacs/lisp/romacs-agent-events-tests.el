;;; romacs-agent-events-tests.el --- A session's records in SQLite -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
(require 'ert)
(require 'cl-lib)
(require 'romacs-mcp)
(require 'romacs-test-socket)
(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent)
  (require 'romacs-agent-events))

(require 'romacs-agent-claude)
(require 'romacs-test-notes)
(require 'romacs-agent-test-stored)

(defun romacs-agent-events-tests--line (seq key value)
  "Record SEQ's line as the supervisor writes it: keys sorted."
  (concat (json-serialize (romacs-mcp--object key value "seq" seq "t" (+ 1794600000.25 seq))) "\n"))

(defun romacs-agent-events-tests--turn (n seq)
  "Turn N's lines from SEQ: its prompt, its answer, its result."
  (concat (romacs-agent-events-tests--line
           seq "in" (romacs-mcp--object "message" (romacs-mcp--object "content" (format "question %d" n) "role" "user")
                                        "romacsRequest" n "type" "user"))
          (romacs-agent-events-tests--line
           (+ seq 1) "out" (romacs-mcp--object
                            "message" (romacs-mcp--object
                                       "content" (vector (romacs-mcp--object "text" (format "answer %d" n) "type" "text"))
                                       "id" (format "m%d" n))
                            "parent_tool_use_id" :null "type" "assistant"))
          (romacs-agent-events-tests--line
           (+ seq 2) "out" (romacs-mcp--object "result" (format "answer %d" n) "type" "result"))))

(defun romacs-agent-events-tests--count (needle text)
  "How many times NEEDLE is in TEXT."
  (let ((n 0) (at 0))
    (while (setq at (string-search needle text at)) (setq n (1+ n) at (1+ at)))
    n))

(defun romacs-agent-events-tests--with-session (turns body)
  "Call BODY with a session whose journal holds a run note and TURNS
turns, and its journal's file; a state root of its own."
  (let* ((root (romacs-test-socket-directory "romacs-events-"))
         (process-environment (append (list (concat "XDG_STATE_HOME=" root "/state")
                                            (concat "XDG_RUNTIME_DIR=" root "/run"))
                                      process-environment))
         (romacs-agent--sessions (make-hash-table :test #'equal))
         (romacs-agent--launched (make-hash-table :test #'equal))
         (romacs-agent--held-notes (make-hash-table :test #'equal))
         (id "e7e70000-2222-4333-8444-555566667777")
         (dir (expand-file-name id (romacs-agent--state-root)))
         (journal (expand-file-name "journal.jsonl" dir)))
    (unwind-protect
        (progn
          (make-directory dir t)
          (romacs-agent--write-json (expand-file-name "manifest.json" dir)
                                    (romacs-mcp--object "id" id "harness" "claude" "provider" "claude" "cwd" root
                                                        "title" "events" "titleAuto" :false "argv" []
                                                        "options" (romacs-mcp--object)))
          (let ((coding-system-for-write 'utf-8-unix))
            (write-region (concat (romacs-agent-events-tests--line 1 "note" (romacs-mcp--object "type" "run"))
                                  (mapconcat (lambda (n) (romacs-agent-events-tests--turn n (+ 2 (* 3 (1- n)))))
                                             (number-sequence 1 turns) ""))
                          nil journal nil 'silent))
          (romacs-agent--load dir)
          (funcall body (romacs-agent-get id) journal))
      (when (cdr romacs-agent-store--db) (ignore-errors (sqlite-close (cdr romacs-agent-store--db))))
      (delete-directory root t))))

(defun romacs-agent-events-tests--seqs (session &optional from end)
  "The seqs of SESSION's records, as `romacs-agent--read-journal' reads them."
  (let ((seqs nil))
    (romacs-agent--read-journal session (lambda (record) (push (gethash "seq" record) seqs)) from end)
    (nreverse seqs)))

(defun romacs-agent-events-tests--at (session place)
  "The seq of the record SESSION's records hold at PLACE."
  (car (romacs-agent-events-tests--seqs session place)))

(ert-deftest romacs-agent-events-read-as-the-journal-was ()
  ;; Imported by an earlier build: the same records, the same tail,
  ;; notes and places, read from SQLite; a host run for it, a harness's
  ;; or one for notes alone, numbers on past them and writes none there.
  (skip-unless (and (fboundp 'sqlite-available-p) (sqlite-available-p)))
  (let ((romacs-agent-store--db nil))
    (romacs-agent-events-tests--with-session
     12
     (lambda (session journal)
       (let* ((seqs (romacs-agent-events-tests--seqs session))
              (tail (romacs-agent--journal-tail session 3))
              (tail-seq (romacs-agent-events-tests--at session (car tail)))
              (after (romacs-agent-events-tests--seqs session (romacs-agent--journal-after session 20)))
              (notes (length (romacs-agent--journal-notes session "run")))
              (recorded (romacs-agent--recorded-p session))
              (last (gethash "seq" (romacs-agent--journal-last session '("romacsRequest") #'romacs-agent--record-request))))
         (should (romacs-agent-test-import session))
         (should (romacs-agent-events-p session))
         (should-not (file-exists-p journal))
         (should (equal (romacs-agent-events-tests--seqs session) seqs))
         (let ((tail2 (romacs-agent--journal-tail session 3)))
           (should (equal (cdr tail2) (cdr tail)))
           (should (equal (romacs-agent-events-tests--at session (car tail2)) tail-seq)))
         (should (equal (romacs-agent-events-tests--seqs session (romacs-agent--journal-after session 20)) after))
         (should-not (romacs-agent--journal-after session 999))
         (should (= (length (romacs-agent--journal-notes session "run")) notes))
         (should (eq (romacs-agent--recorded-p session) recorded))
         ;; Read from their ends as the journal's were.
         (should (= (gethash "seq" (romacs-agent--journal-last session '("romacsRequest") #'romacs-agent--record-request)) last))
         ;; Its hosts number on past them, never given the store.
         (let ((floor (list "--seq-floor" (number-to-string (car (last seqs)))))
               (command (romacs-agent--host-command session '("claude") nil nil)))
           (should (cl-search floor command :test #'equal))
           (should-not (member "--store" command))
           (cl-letf (((symbol-function 'make-process)
                      (lambda (&rest args) (setq command (plist-get args :command)) nil))
                     ;; Windows starts the notes-only host with call-process.
                     ((symbol-function 'call-process)
                      (lambda (program _infile _destination _display &rest args)
                        (setq command (cons program args)) 0))
                     ((symbol-function 'romacs-agent--notes-connect) #'ignore))
             (romacs-agent--launch-notes session))
           (should (cl-search floor command :test #'equal))
           (should-not (member "--ring" command)))
         (remhash (romacs-agent-id session) romacs-agent--note-hosts)
         ;; With no supervisor, Romacs's own note goes to its journal, past
         ;; SQLite's records, and is read back after them.
         (romacs-agent--note session (romacs-mcp--object "type" "selection"))
         (should (equal (romacs-agent-events-tests--seqs session) (append seqs (list (1+ (car (last seqs)))))))
         (should (= (length (romacs-agent--journal-notes session "selection")) 1))
         (should (romacs-agent--note-p (romacs-agent--journal-last session '("selection") #'always) "selection"))
         (should (romacs-agent--note-p (car (last (romacs-agent--journal-records session))) "selection")))))))

;; Its journal kept beside its import or gone, an old chat SQLite went on
;; past: a note since, journaled past SQLite's records, hides none of them
;; from its state or its chat.
(ert-deftest romacs-agent-events-a-note-past-an-old-chat-hides-none-of-it ()
  (skip-unless (and (fboundp 'sqlite-available-p) (sqlite-available-p)))
  (require 'romacs-agent-log)
  (dolist (kept '(nil t))
    (let ((romacs-agent-store--db nil)
          (romacs-agent-log--chats (make-hash-table :test #'equal)))
      (romacs-agent-events-tests--with-session
       3
       (lambda (session journal)
         (should (romacs-agent-test-import session kept))
         (dolist (line (split-string (concat (romacs-agent-events-tests--turn 4 11) (romacs-agent-events-tests--turn 5 14))
                                     "\n" t))
           (romacs-agent-test-append session (json-parse-string line)))
         (setf (romacs-agent-seq session) 16)
         ;; All its journal holds, if it is kept, SQLite holds: none of it is read.
         (should (equal (romacs-agent-events-seam session) '(17)))
         (let ((kept-bytes (or (file-attribute-size (file-attributes journal)) 0)))
           (romacs-agent--note session (romacs-mcp--object "type" "selection"))
           (should (string-search "\"seq\":17" (with-temp-buffer (insert-file-contents journal) (buffer-string))))
           ;; Read from the note on: the copy kept before it is not read.
           (should (equal (romacs-agent-events-seam session) (cons 17 kept-bytes))))
         (let ((dir (romacs-agent-dir session)) (id (romacs-agent-id session)))
           (clrhash romacs-agent--sessions)
           (romacs-agent--load dir)
           (let* ((loaded (romacs-agent-get id))
                  (chat (romacs-agent-log-show loaded)))
             (unwind-protect
                 (let ((text (with-current-buffer chat
                               (buffer-substring-no-properties (point-min) romacs-agent-log--end))))
                   (should (equal (list kept (romacs-agent-reply loaded)) (list kept "answer 5")))
                   (dolist (n '(1 2 3 4 5))
                     (should (equal (list kept n (romacs-agent-events-tests--count (format "question %d" n) text))
                                    (list kept n 1)))))
               (kill-buffer chat)))))))))

(ert-deftest romacs-agent-events-earlier-draws-each-turn-once ()
  ;; An old chat resumed, its journal kept by its import, paged back with
  ;; Earlier: each prompt once, in order, whether SQLite went on past the
  ;; copy kept (turns 4 and 5) or not.
  (skip-unless (and (fboundp 'sqlite-available-p) (sqlite-available-p)))
  (require 'romacs-agent-log)
  (dolist (in-sqlite '(nil (4 5)))
    (let ((romacs-agent-store--db nil)
          (romacs-agent-log--chats (make-hash-table :test #'equal)))
      (romacs-agent-events-tests--with-session
       3
       (lambda (session journal)
         (should (romacs-agent-test-import session t))
         (dolist (n in-sqlite)
           (dolist (line (split-string (romacs-agent-events-tests--turn n (+ 2 (* 3 (1- n)))) "\n" t))
             (romacs-agent-test-append session (json-parse-string line))))
         (dolist (n (number-sequence (if in-sqlite 6 4) 20))
           (write-region (romacs-agent-events-tests--turn n (+ 2 (* 3 (1- n)))) nil journal t 'silent))
         (let ((dir (romacs-agent-dir session)))
           (clrhash romacs-agent--sessions)
           (let ((chat (romacs-agent-log-show (romacs-agent--load dir))))
             (unwind-protect
                 (with-current-buffer chat
                   (let ((pages 0) (prompts nil))
                     (while (and romacs-agent-log--from (< pages 30))
                       (setq pages (1+ pages))
                       (romacs-agent-log-earlier))
                     (goto-char (point-min))
                     (while (re-search-forward "question \\([0-9]+\\)" romacs-agent-log--end t)
                       (push (string-to-number (match-string 1)) prompts))
                     (should (equal (list in-sqlite (nreverse prompts)) (list in-sqlite (number-sequence 1 20))))))
               (kill-buffer chat)))))))))

(ert-deftest romacs-agent-events-turns-count-both-parts ()
  ;; An old chat resumed, loaded from its tail: its turns are SQLite's
  ;; and its journal's past them.
  (skip-unless (and (fboundp 'sqlite-available-p) (sqlite-available-p)))
  (require 'romacs-agent-tools)
  (let ((romacs-agent-store--db nil))
    (romacs-agent-events-tests--with-session
     3
     (lambda (session journal)
       (should (romacs-agent-test-import session))
       (write-region (romacs-agent-events-tests--turn 4 11) nil journal nil 'silent)
       (let ((dir (romacs-agent-dir session)))
         (clrhash romacs-agent--sessions)
         (let ((loaded (romacs-agent--load dir)))
           (puthash loaded t romacs-agent--turns-partial)
           (romacs-agent-tools--count-turns loaded)
           (should (= (romacs-agent-turns loaded) 4))))))))

;; An old chat resumed, its journal begun anew or kept by its import:
;; its last turns and the place after a record are found in its journal
;; past SQLite's, and only before it in SQLite.
(ert-deftest romacs-agent-events-tail-and-after-read-both-parts ()
  (skip-unless (and (fboundp 'sqlite-available-p) (sqlite-available-p)))
  (dolist (kept '(nil t))
    (let ((romacs-agent-store--db nil))
      (romacs-agent-events-tests--with-session
       3
       (lambda (session journal)
         (should (romacs-agent-test-import session kept))
         (dolist (n (number-sequence 4 8))
           (write-region (romacs-agent-events-tests--turn n (+ 2 (* 3 (1- n)))) nil journal t 'silent))
         ;; Prompts at seqs 2 5 8 in SQLite, 11 14 17 20 23 past it.
         (should (equal (list kept (romacs-agent--journal-tail session 2)) (list kept '(20 . 2))))
         ;; A journal begun anew is never cut at its first prompt: SQLite's
         ;; last turn is drawn too.  One kept holds what came before it.
         (should (equal (list kept (romacs-agent--journal-tail session 5)) (list kept (if kept '(11 . 5) '(8 . 6)))))
         (should (equal (list kept (romacs-agent--journal-tail session 7)) (list kept '(5 . 7))))
         (should (equal (list kept (romacs-agent--journal-tail session 8)) (list kept '(nil . 8))))
         (should (equal (list kept (romacs-agent-tail-start session 1 1000 17)) (list kept 14)))
         ;; Ended past the seam, wanting turns from before it.
         (should (equal (list kept (romacs-agent--journal-tail session 3 17)) (list kept '(8 . 3))))
         ;; No more records than asked for, the journal's counted too.
         (should (equal (list kept (romacs-agent-tail-start session 7 4)) (list kept 22)))
         (should (equal (list kept (mapcar (lambda (seq) (romacs-agent--journal-after session seq)) '(5 15 25 99)))
                        (list kept '(6 16 26 nil)))))))))

;; An old chat resumed, a turn past its seam longer than a journal's
;; tail is looked for in: its last turns asked for still all come, from
;; its journal and SQLite.
(ert-deftest romacs-agent-events-tail-past-the-scan-budget ()
  (skip-unless (and (fboundp 'sqlite-available-p) (sqlite-available-p)))
  (dolist (kept '(nil t))
    (let ((romacs-agent-store--db nil)
          (romacs-agent-journal-tail-bytes 4096))
      (romacs-agent-events-tests--with-session
       3
       (lambda (session journal)
         (should (romacs-agent-test-import session kept))
         ;; Turn 4's prompt at 11, a long record of it at 12, its end at 14.
         (let ((prompt (split-string (romacs-agent-events-tests--turn 4 11) "\n" t))
               (end (split-string (romacs-agent-events-tests--turn 4 12) "\n" t)))
           (write-region (concat (car prompt) "\n"
                                 (romacs-agent-events-tests--line
                                  12 "out" (romacs-mcp--object "type" "system" "text" (make-string 20000 ?x)))
                                 (mapconcat (lambda (line) (concat line "\n")) (cdr end) "")
                                 (romacs-agent-events-tests--turn 5 15))
                         nil journal t 'silent))
         (should (equal (list kept (romacs-agent--journal-tail session 3)) (list kept '(8 . 3))))
         (should (equal (list kept (romacs-agent-tail-start session 3 1000)) (list kept 8))))))))

(ert-deftest romacs-agent-events-past-finds-the-seam-by-halves ()
  ;; A journal's first record from a seq on, and the one before it, found
  ;; by halves: each seq's, lines longer than a read among them, a note's
  ;; seq at its line's start.
  (let ((journal (make-temp-file "romacs-events-past-")) (offsets nil))
    (unwind-protect
        (progn
          (with-temp-file journal
            (dolist (seq '(1 2 3 7 8 9 12))
              (push (cons seq (1- (point))) offsets)
              (insert (if (= seq 8)
                          (romacs-agent-events-tests--line seq "note" (romacs-mcp--object "type" "run"))
                        (concat (json-serialize (romacs-mcp--object "out" (make-string (if (memq seq '(3 9)) 40000 10) ?x)
                                                                    "seq" seq "t" 1.0))
                                "\n")))))
          (dolist (end '(1 2 4 7 8 10 12 13))
            (let ((at (cl-find-if (lambda (cell) (>= (car cell) end)) (reverse offsets)))
                  (before (cl-find-if (lambda (cell) (< (car cell) end)) offsets)))
              (should (equal (list end (romacs-agent-events--past journal end))
                             (list end (cons (cdr at) (car before))))))))
      (delete-file journal))))

(ert-deftest romacs-agent-events-a-store-not-read-is-an-error ()
  ;; Its store there but not readable: an old chat's load and its host's
  ;; numbering say so, never an empty session numbered from 1.
  (skip-unless (and (fboundp 'sqlite-available-p) (sqlite-available-p)))
  ;; Windows has no mode 0: a file stays readable by its owner.
  (skip-unless (not (eq system-type 'windows-nt)))
  (let ((romacs-agent-store--db nil) (romacs-agent-store--id-sets nil))
    (romacs-agent-events-tests--with-session
     3
     (lambda (session _journal)
       (should (romacs-agent-test-import session))
       (when (cdr romacs-agent-store--db) (sqlite-close (cdr romacs-agent-store--db)))
       (setq romacs-agent-store--db nil)
       (setq romacs-agent-store--id-sets nil)
       (clrhash romacs-agent--sessions)
       (let ((file (romacs-agent-store--file)))
         (unwind-protect
             (progn
               (set-file-modes file 0)
               (should-error (romacs-agent--load (romacs-agent-dir session)) :type 'romacs-agent-store-unread)
               (should-error (romacs-agent--seq-floor session) :type 'romacs-agent-store-unread))
           (set-file-modes file #o600)))))))

(ert-deftest romacs-agent-events-long-session-loads-from-its-last-prompt ()
  ;; An ended session SQLite holds is read from its last prompt on, not
  ;; from its first record; its turns are counted when asked.
  (skip-unless (and (fboundp 'sqlite-available-p) (sqlite-available-p)))
  (let ((romacs-agent-store--db nil))
    (romacs-agent-events-tests--with-session
     200
     (lambda (session _journal)
       (should (romacs-agent-test-import session))
       (let ((dir (romacs-agent-dir session)) (id (romacs-agent-id session)) (read 0))
         (clrhash romacs-agent--sessions)
         (cl-letf* ((record (symbol-function 'romacs-agent--record))
                    ((symbol-function 'romacs-agent--record)
                     (lambda (&rest args) (cl-incf read) (apply record args))))
           (romacs-agent--load dir))
         (let ((loaded (romacs-agent-get id)))
           (should (<= read 3))
           (should (= (romacs-agent-turns loaded) 1))
           (should (equal (romacs-agent-reply loaded) "answer 200"))
           (should (gethash loaded romacs-agent--turns-partial))
           (should (= (romacs-agent-events-turns loaded) 200))))))))

(defun romacs-agent-events-tests--sent-turn (n seq message)
  "Turn N's lines from SEQ, as `romacs-agent-events-tests--turn's, its
prompt MESSAGE (a journal's romacsMessages entry), or none when nil, and
its answer long, so a few turns fill a tail."
  (let ((in (romacs-mcp--object "message" (romacs-mcp--object "content" (format "question %d" n) "role" "user")
                                "romacsRequest" n "type" "user")))
    (when message (puthash "romacsMessages" (vector message) in))
    (concat (romacs-agent-events-tests--line seq "in" in)
            (romacs-agent-events-tests--line (+ seq 1) "out" (romacs-mcp--object "result" (make-string 6000 ?x)
                                                                                 "type" "result")))))

(ert-deftest romacs-agent-events-tail-replay-stamps-a-message-s-whole-turn ()
  ;; A long journal loaded from its tail (romacs#408): the message its last
  ;; turn took says that turn's number in full once its turns are counted,
  ;; as `turns' does, not its place in the tail.
  (require 'romacs-agent-tools)
  (let ((romacs-agent-store--db nil)
        (caller "pppppppp-0000-4000-8000-000000000000"))
    (romacs-agent-events-tests--with-session
     0
     (lambda (session journal)
       (dolist (n (number-sequence 1 60))
         (write-region (romacs-agent-events-tests--sent-turn
                        n (+ 2 (* 2 (1- n)))
                        (and (= n 60) (romacs-mcp--object "id" "m-sent" "kind" "message" "inReplyTo" :null
                                                          "from" (romacs-mcp--object "session" caller "name" "lead")
                                                          "text" "question 60" "t" :null)))
                       nil journal t 'silent))
       (let ((dir (romacs-agent-dir session)) (id (romacs-agent-id session)))
         (clrhash romacs-agent--sessions)
         (romacs-agent--load dir)
         (should (gethash (romacs-agent-get id) romacs-agent--turns-partial))
         (should (< (romacs-agent-turns (romacs-agent-get id)) 60))
         (cl-letf (((symbol-function 'romacs-agent-tools--caller) (lambda () caller)))
           (let ((task (romacs-agent-tools--status-of (romacs-mcp--object "taskId" id))))
             (should (= (gethash "turns" task) 60))
             (should (equal (mapcar (lambda (row) (list (gethash "messageId" row) (gethash "turn" row)))
                                    (gethash "sentMessages" task))
                            '(("m-sent" 60)))))))))))

(ert-deftest romacs-agent-events-pager-reads-one-snapshot ()
  ;; A pager reads its pages from one snapshot: a record added meanwhile
  ;; is not read.
  (skip-unless (and (fboundp 'sqlite-available-p) (sqlite-available-p)))
  (let ((romacs-agent-store--db nil)
        (romacs-agent-events--page 4))
    (romacs-agent-events-tests--with-session
     5
     (lambda (session _journal)
       (romacs-agent-test-import session)
       (let ((pager (romacs-agent-events-pager session)) (seqs nil) (at 0))
         (while at
           (pcase (funcall (car pager) at)
             (`(,lines . ,next)
              (when (eql at 0)
                (romacs-agent-test-append session (romacs-mcp--object "seq" 999 "t" 1.0 "note" (romacs-mcp--object "type" "late"))))
              (setq seqs (append seqs (mapcar (lambda (line) (gethash "seq" (json-parse-string line))) lines))
                    at next))
             (_ (setq at nil))))
         (funcall (cdr pager))
         (should seqs)
         (should-not (memq 999 seqs))
         (should (memq 999 (romacs-agent-events-tests--seqs session))))))))

(ert-deftest romacs-agent-events-replay-a-page-of-seqs-at-a-time ()
  ;; A whole replay from SQLite (a renewal's worker's) reads a page of seqs
  ;; at a time, each a short read, and gives what its journal gave.
  (skip-unless (and (fboundp 'sqlite-available-p) (sqlite-available-p)))
  (let ((romacs-agent-store--db nil))
    (romacs-agent-events-tests--with-session
     5
     (lambda (session _journal)
       (let ((from-journal (romacs-agent-events session)) (reads 0))
         (romacs-agent-test-import session)
         (should (romacs-agent-events-p session))
         (cl-letf* ((romacs-agent--events-page 3)
                    (read (symbol-function 'romacs-agent-events-read))
                    ((symbol-function 'romacs-agent-events-read) (lambda (&rest args) (cl-incf reads) (apply read args))))
           (should (equal (romacs-agent-events session) from-journal)))
         (should (> reads 1)))))))

(ert-deftest romacs-agent-events-two-records-of-one-seq-are-kept ()
  ;; A journal holding two records of one seq (a note written beside its
  ;; supervisor's record): both imported, read in their order, a page's
  ;; end never between them.
  (skip-unless (and (fboundp 'sqlite-available-p) (sqlite-available-p)))
  (let ((romacs-agent-store--db nil)
        (romacs-agent-events--page 2))
    (romacs-agent-events-tests--with-session
     1
     (lambda (session journal)
       (write-region (romacs-agent-events-tests--line 4 "note" (romacs-mcp--object "type" "selection")) nil journal t 'silent)
       (write-region (romacs-agent-events-tests--line 4 "note" (romacs-mcp--object "type" "beside")) nil journal t 'silent)
       (should (romacs-agent-test-import session))
       (should (equal (romacs-agent-events-tests--seqs session) '(1 2 3 4 4 4)))
       (let ((pager (romacs-agent-events-pager session)) (seen nil) (at 0))
         (while at
           (pcase (funcall (car pager) at)
             (`(,lines . ,next) (setq seen (append seen lines) at next))
             (_ (setq at nil))))
         (funcall (cdr pager))
         (should (= (length seen) 6)))))))

(ert-deftest romacs-agent-events-replay-starts-before-the-first-historical-prompt ()
  (romacs-agent-events-tests--with-session
   0
   (lambda (session journal)
     (setf (romacs-agent-input-seq session) 30
           (romacs-agent-done-seq session) 20
           (romacs-agent-completed-seq session) 20)
     (let ((prompts (cl-loop for text in '("/compact" "continue") for seq from 2
                             collect (romacs-agent-events-tests--line
                                      seq "in" (romacs-mcp--object "type" "user" "romacsRequest" seq "message"
                                                                   (romacs-mcp--object "role" "user" "content" text))))))
       (write-region (string-join prompts "") nil journal t 'silent)
       (should (equal (cl-loop for event in (romacs-agent-events session)
                               when (eq (plist-get event :type) 'input)
                               collect (plist-get event :steer))
                      '(nil t)))
       (let ((copy (romacs-agent-replay-copy session 0))
             (romacs-agent-event-functions nil))
         (dolist (line prompts)
           (romacs-agent-replay-record copy (json-parse-string line)))
         (should (plist-get (romacs-agent-driver-state copy) :compact-turn))))
     (should (= (romacs-agent-input-seq session) 30)))))

(ert-deftest romacs-agent-events-a-replayed-limit-does-not-read-current-account-room ()
  (let* ((session (romacs-agent--make :id "c" :provider "claude" :harness 'claude))
         (copy (romacs-agent-replay-copy session 0))
         (seen nil)
         (romacs-agent-event-functions (list (lambda (_ event) (push event seen)))))
    (cl-letf (((symbol-function 'romacs-agent-room-of)
               (lambda (&rest _) (ert-fail "A replay read the current account"))))
      (romacs-agent--raise copy '(:type done :seq 1 :error t :limit t)))
    (should (equal (plist-get (car seen) :type) 'done))
    (should (= (romacs-agent-done-seq copy) 1))))

;;; romacs-agent-events-tests.el ends here

