;;; romacs-agent-kept-tests.el --- Session loading, restore, and idle unloading -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
(require 'ert)
(require 'cl-lib)
(require 'romacs-mcp)
(require 'romacs-test-socket)

;; What `romacs-startup-progress' keeps: bound here around each restore.
(defvar romacs-progress-state)

(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent)
  (require 'romacs-agent-claude)
  (require 'romacs-agent-codex))

(defconst romacs-agent-kept-tests--id "c0ffee00-1111-4222-8333-444455556666")

(defun romacs-agent-kept-tests--record (seq key value)
  "Record SEQ of a journal, its keys in the supervisor's order (sorted)."
  (romacs-mcp--object key value "seq" seq "t" (+ 1794600000.25 seq)))

(defun romacs-agent-kept-tests--claude ()
  "A short recorded Claude Code run."
  (let ((seq 0))
    (cl-flet ((out (object) (romacs-agent-kept-tests--record (cl-incf seq) "out" object))
              (in (object) (romacs-agent-kept-tests--record (cl-incf seq) "in" object))
              (o (&rest fields) (apply #'romacs-mcp--object fields)))
      (list
       (romacs-agent-kept-tests--record (cl-incf seq) "note" (o "type" "run"))
       (out (o "type" "system" "subtype" "init" "session_id" romacs-agent-kept-tests--id
               "model" "claude-opus-5-5" "permissionMode" "default"))
       (in (o "type" "user" "romacsRequest" 1 "message" (o "role" "user" "content" "first")))
       (out (o "type" "assistant" "parent_tool_use_id" :null
               "message" (o "id" "m1" "content" (vector (o "type" "text" "text" "hello")))))
       (out (o "type" "result" "result" "hello" "total_cost_usd" 0.5 "duration_ms" 1500))
       (romacs-agent-kept-tests--record (cl-incf seq) "exit" 0)))))

(defun romacs-agent-kept-tests--write (dir records &optional append)
  (let ((coding-system-for-write 'utf-8-unix))
    (write-region (mapconcat (lambda (record) (concat (romacs-agent--json record) "\n")) records "")
                  nil (expand-file-name "journal.jsonl" dir) append 'silent)))

(defmacro romacs-agent-kept-tests--with (&rest body)
  "BODY with private state and runtime roots and a seeded session DIR."
  (declare (indent 0))
  `(let* ((root (make-temp-file "romacs-kept-" t))
          (run (romacs-test-socket-directory "kept-"))
          (process-environment (append (list (concat "XDG_STATE_HOME=" root "/state")
                                             (concat "XDG_RUNTIME_DIR=" run))
                                       process-environment))
          (romacs-agent--sessions (make-hash-table :test #'equal))
          (dir (expand-file-name romacs-agent-kept-tests--id (romacs-agent--state-root))))
     (make-directory dir t)
     (romacs-agent--write-json
      (expand-file-name "manifest.json" dir)
      (romacs-mcp--object "id" romacs-agent-kept-tests--id "harness" "claude" "provider" "claude"
                          "cwd" root "title" "kept" "titleAuto" :false "argv" [] "options" (romacs-mcp--object)
                          "seenSeq" 0))
     (cl-letf (((symbol-function 'romacs-agent--keep-models) #'ignore))
       (unwind-protect (progn ,@body)
         (ignore-errors (romacs-agent-store--release-owner))
         (delete-directory root t)
         (delete-directory run t)))))

(defvar romacs-agent-kept-tests--due nil)

(defmacro romacs-agent-kept-tests--stepping (&rest body)
  "Run BODY capturing `run-at-time' callbacks in `romacs-agent-kept-tests--due'."
  (declare (indent 0))
  `(let ((romacs-agent-kept-tests--due nil))
     (cl-letf (((symbol-function 'run-at-time)
                (lambda (_time _repeat function &rest args)
                  (setq romacs-agent-kept-tests--due (append romacs-agent-kept-tests--due (list (cons function args))))
                  nil)))
       ,@body)))

(defun romacs-agent-kept-tests--step-all ()
  "Run every captured timer callback in order."
  (while romacs-agent-kept-tests--due
    (let ((timer (pop romacs-agent-kept-tests--due))) (apply (car timer) (cdr timer)))))

(ert-deftest romacs-agent-kept-journal-after-either-key-order ()
  (romacs-agent-kept-tests--with
    (let ((session (romacs-agent--make :dir dir))
          (lines '("{\"out\":{\"seq\":7,\"t\":1},\"seq\":1,\"t\":1.5}"
                   "{\"seq\":2,\"t\":2.5,\"out\":{\"x\":\"\\\"seq\\\":2,\"}}"
                   "{\"note\":{\"type\":\"run\"},\"seq\":3,\"t\":3e2}")))
      (with-temp-file (expand-file-name "journal.jsonl" dir)
        (set-buffer-multibyte nil)
        (insert (mapconcat #'identity lines "\n") "\n"))
      (should (= (romacs-agent--journal-after session 1) (1+ (length (nth 0 lines)))))
      (should (= (romacs-agent--journal-after session 2) (+ 2 (length (nth 0 lines)) (length (nth 1 lines)))))
      (should (= (romacs-agent--journal-after session 3)
                 (file-attribute-size (file-attributes (expand-file-name "journal.jsonl" dir)))))
      (should-not (romacs-agent--journal-after session 7))
      (should-not (romacs-agent--journal-after session 4)))))

(ert-deftest romacs-agent-kept-a-dead-socket-is-removed ()
  (romacs-agent-kept-tests--with
    (let ((session-dir (expand-file-name romacs-agent-kept-tests--id (romacs-agent--state-root))))
      (romacs-agent-kept-tests--write session-dir (romacs-agent-kept-tests--claude))
      (let ((socket (romacs-agent--host-socket romacs-agent-kept-tests--id)))
        (make-directory (file-name-directory socket) t)
        (delete-process (make-network-process :name "romacs-kept-dead" :family 'local :service socket :server t))
        (should (file-exists-p socket))
        (let ((session (cl-letf (((symbol-function 'romacs-agent--attach)
                                  (lambda (&rest _) (ert-fail "attached where nothing answers"))))
                         (romacs-agent--load session-dir))))
          (should (eq (romacs-agent-state session) 'ended))
          (should-not (file-exists-p socket)))))))

(ert-deftest romacs-agent-kept-a-live-socket-is-left-and-attached ()
  (romacs-agent-kept-tests--with
    (let* ((socket (romacs-agent--host-socket romacs-agent-kept-tests--id))
           (server (progn (make-directory (file-name-directory socket) t)
                          (make-network-process :name "romacs-kept-live" :family 'local :service socket
                                                :server t :noquery t))))
      (unwind-protect
          (progn (should (romacs-agent--supervisor-listens-p (romacs-agent--make :id romacs-agent-kept-tests--id
                                                                                 :host-socket socket)))
                 (should (file-exists-p socket)))
        (delete-process server)))))

(ert-deftest romacs-agent-kept-restore-soon-loads-every-session-in-turns ()
  (romacs-agent-kept-tests--with
    (romacs-agent-kept-tests--write dir (romacs-agent-kept-tests--claude))
    (clrhash romacs-agent--sessions)
    (let* ((romacs-agent--restore-pending nil) (restored 0) (romacs-progress-state nil)
           (romacs-agent-listed-p nil)
           (romacs-agent-restored-hook (list (lambda () (cl-incf restored)))))
      (cl-letf (((symbol-function 'romacs-agent--endpoint) #'ignore)
                ((symbol-function 'romacs-agent--sweep) #'ignore))
        (should (romacs-agent-load-session romacs-agent-kept-tests--id))
        (should (= restored 0))
        (clrhash romacs-agent--sessions)
        (romacs-agent-kept-tests--stepping
          (romacs-agent-restore-soon)
          (should romacs-agent--restore-pending)
          (should-not (gethash romacs-agent-kept-tests--id romacs-agent--sessions))
          (romacs-agent-kept-tests--step-all))
        (should-not romacs-agent--restore-pending)
        (should (romacs-agent-get romacs-agent-kept-tests--id))
        (should (= restored 1))
        (let ((agents (alist-get 'agents romacs-progress-state)))
          (should (eq (plist-get agents :status) 'done))
          (should (equal (plist-get agents :label) "Agent sessions 1/1")))))))

(ert-deftest romacs-agent-kept-a-session-asked-for-mid-restore-loads-at-once ()
  (romacs-agent-kept-tests--with
    (romacs-agent-kept-tests--write dir (romacs-agent-kept-tests--claude))
    (clrhash romacs-agent--sessions)
    (let ((romacs-agent--restore-pending (list dir)))
      (should (romacs-agent-get romacs-agent-kept-tests--id))
      (should-not (romacs-agent-get "../escape")))
    (clrhash romacs-agent--sessions)
    (let ((romacs-agent--restore-pending nil))
      (should-not (romacs-agent-loaded romacs-agent-kept-tests--id))
      (should (romacs-agent-get romacs-agent-kept-tests--id)))))

(ert-deftest romacs-agent-kept-an-end-for-a-busy-parent-survives-a-restart ()
  ;; A child's turn end handed to a parent at work waits for the parent's
  ;; turn: across an editor restart, reopening delivers it again.
  (romacs-agent-kept-tests--with
    (let ((parent-id "a0a0a0a0-0000-4000-8000-000000000000"))
      (romacs-agent--manifest-put (romacs-agent--make :dir dir) "options" (romacs-mcp--object "parent" parent-id))
      (romacs-agent-kept-tests--write dir (cl-subseq (romacs-agent-kept-tests--claude) 0 5))
      (cl-flet ((restart (then)
                  (let ((romacs-agent--sessions (make-hash-table :test #'equal))
                        (romacs-agent-tools--handed (make-hash-table :test #'eq :weakness 'key))
                        (romacs-agent-tools--pending (make-hash-table :test #'equal))
                        (romacs-agent-tools--waking (make-hash-table :test #'equal)))
                    (let ((child (romacs-agent--load dir))
                          (parent (romacs-agent--make :id parent-id :harness 'claude :state 'running :dir root)))
                      (puthash parent-id parent romacs-agent--sessions)
                      (puthash parent-id t romacs-agent-tools--waking)
                      (romacs-agent-tools--hand-on child)
                      (funcall then child parent-id)))))
        (restart (lambda (_child parent-id)
                   (should (equal (mapcar #'cadr (gethash parent-id romacs-agent-tools--pending)) '(5)))))
        (restart (lambda (child parent-id)
                   (should (equal (mapcar #'cadr (gethash parent-id romacs-agent-tools--pending)) '(5)))
                   (should (equal (mapcar #'car (romacs-agent-ends child)) '(5)))))))))

(ert-deftest romacs-agent-kept-ends-prefer-live-results-and-preserve-ties ()
  (let* ((live '((7 "live") (1 "old") (7 "later")))
         (found (list '(2 "paid") '(7 "replay") '(4 "a") '(9 "new") '(4 "b")))
         (before (copy-sequence found))
         (session (romacs-agent--make :ends live))
         (romacs-agent-tools--handed (make-hash-table :test #'eq)))
    (puthash session 7 romacs-agent-tools--handed)
    (romacs-agent--merge-ends session 2 found)
    (should (equal (romacs-agent-ends session)
                   '((9 "new") (7 "live") (7 "later") (4 "a") (4 "b") (1 "old"))))
    (should (eq (cadr (romacs-agent-ends session)) (car live)))
    (should (equal (romacs-agent-tools--unhanded session) '((9 "new"))))
    (should (equal found before))))

(ert-deftest romacs-agent-kept-uncertain-messages-stay-on-disk-in-queue-order ()
  (romacs-agent-kept-tests--with
    (let* ((id romacs-agent-kept-tests--id)
           (file (romacs-agent-store--queued-file id))
           (items (list (romacs-agent-item "first\nbody" :id "a" :position 1)
                        (romacs-agent-item "sent" :id "b" :position 2)
                        (romacs-agent-item "in flight" :id "c" :position 3 :held 'sending)
                        (romacs-agent-item "last\ntail" :id "d" :position 4)))
           (warnings nil) (before nil)
           (romacs-agent-event-functions
            (list (lambda (_ event)
                    (when (plist-get event :unsure)
                      (push event warnings)
                      (setq before (mapcar #'romacs-agent-item-id (romacs-agent-store-queued id))))))))
      (romacs-agent-store--queued-write-file file items)
      (romacs-agent-mark id 'queued t)
      (with-temp-file (expand-file-name "journal.jsonl" (file-name-directory file))
        (insert "torn\n{\"seq\":2,\"in\":{\"romacsQueued\":\"b\",\"romacsJoined\":[\"c\"]}}\n"))
      (let ((session (romacs-agent-load-session id)))
        (should session)
        (should-not (romacs-agent-queue session)))
      (should (length= warnings 1))
      (should (eq (plist-get (car warnings) :type) 'error))
      (should (string-search "\"first\", \"in flight\", \"last\"." (plist-get (car warnings) :text)))
      (should (equal before '("a" "b" "c" "d")))
      (should (equal (mapcar #'romacs-agent-item-id (romacs-agent-store-queued id)) '("a" "c" "d")))
      (should (file-exists-p (expand-file-name (concat id ".queued") (romacs-agent--marks-dir)))))))

(ert-deftest romacs-agent-kept-a-failed-load-leaves-it-unknown ()
  (romacs-agent-kept-tests--with
    (romacs-agent-kept-tests--write dir (romacs-agent-kept-tests--claude))
    (clrhash romacs-agent--sessions)
    (cl-letf (((symbol-function 'romacs-agent--load-rest) (lambda (&rest _) (error "Store busy"))))
      (should-error (romacs-agent-get romacs-agent-kept-tests--id)))
    (should-not (romacs-agent-loaded romacs-agent-kept-tests--id))
    (should (romacs-agent-get romacs-agent-kept-tests--id))))

(ert-deftest romacs-agent-kept-unload-idle ()
  (let* ((romacs-agent--sessions (make-hash-table :test #'equal))
         (romacs-agent--summaries (make-hash-table :test #'equal))
         (romacs-agent--children (make-hash-table :test #'equal))
         (buffer (generate-new-buffer " unload"))
         (make (lambda (id &rest slots)
                 (let ((session (apply #'romacs-agent--make :id id :dir (concat "/r/" id) :state 'idle slots)))
                   (puthash id session romacs-agent--sessions)
                   (puthash id '(stamp nil . summary) romacs-agent--summaries)
                   session))))
    (unwind-protect
        (progn
          (funcall make "idle")
          (funcall make "ended" :state 'ended)
          (funcall make "chat" :buffer buffer)
          (funcall make "marked")
          (cl-letf (((symbol-function 'romacs-agent--to-load)
                     (lambda (dirs) (seq-filter (lambda (dir) (string-suffix-p "marked" dir)) dirs))))
            (should (= (romacs-agent-unload-idle) 2)))
          (should (equal (sort (hash-table-keys romacs-agent--sessions) #'string<) '("chat" "marked")))
          (should-not (gethash "idle" romacs-agent--summaries)))
      (kill-buffer buffer))))

(provide 'romacs-agent-kept-tests)
;;; romacs-agent-kept-tests.el ends here
