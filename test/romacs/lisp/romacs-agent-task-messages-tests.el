;;; romacs-agent-task-messages-tests.el --- A parent's messages to its tasks -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; What a parent's messages to a task carry and say: each numbered
;; (romacs#169), and which of them a result's turn had; those waiting go
;; as one turn, and its record shows them (romacs#171).

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'romacs-mcp)

;; Loading romacs-agent installs romacs-agent-tools: the endpoint's
;; registrations are left as they were.
(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent)
  (require 'romacs-agent-tools))
;; By their path beside this file: a lint loads it alone, off the tests' load-path.
(dolist (helper '(romacs-agent-test-attached romacs-agent-test-stored))
  (require helper (expand-file-name (symbol-name helper) (file-name-directory (or (macroexp-file-name) buffer-file-name)))))

(defvar romacs-agent-task-messages-tests--written nil
  "What reached a task's harness, newest first: (TASK . MESSAGES).")

(defvar romacs-agent-task-messages-tests--woken nil
  "The wakes the parent was given, newest first.")

(defvar romacs-agent-task-messages-tests--lines nil
  "The lines written to a harness, newest first: (TASK OBJECT JOURNAL).")

(defconst romacs-agent-task-messages-tests--parent "pppppppp-0000-4000-8000-000000000000"
  "The parent's id.")

(defun romacs-agent-task-messages-tests--task (root name n)
  "Task N of the parent, NAME, running with a ready harness, recorded under ROOT."
  (let ((task (romacs-agent--make :id (format "%08d-0000-4000-8000-000000000000" n) :harness 'claude
                                  :title name :state 'running :dir (make-temp-file (expand-file-name name root) t)
                                  :options (list :parent romacs-agent-task-messages-tests--parent))))
    (puthash (romacs-agent-id task) task romacs-agent--sessions)
    (romacs-agent--index task)
    (romacs-agent-test-attach task t)))

(defun romacs-agent-task-messages-tests--write (task _text &optional _images messages &rest _)
  "TASK's harness takes a text and its MESSAGES, its turn under way from its write."
  (unless (romacs-agent--turn-under-way-p task) (setf (romacs-agent-state task) 'running))
  (push (cons task messages) romacs-agent-task-messages-tests--written))

(defun romacs-agent-task-messages-tests--line (task object &optional journal)
  "Keep OBJECT, a line to TASK's harness, and JOURNAL, its journal's record."
  (push (list task object journal) romacs-agent-task-messages-tests--lines))

(defun romacs-agent-task-messages-tests--with (body &optional lines)
  "Call BODY with the parent, idle, and its tasks A and B, running, the
parent the caller of each tool; nothing outside the test is touched.
LINES: each message is written whole, as its harness reads it, and its
line kept (`romacs-agent-task-messages-tests--lines'), not taken at
`romacs-agent--input'."
  (let* ((romacs-agent--sessions (make-hash-table :test #'equal))
         (romacs-agent--children (make-hash-table :test #'equal))
         (romacs-agent-tools--pending (make-hash-table :test #'equal))
         (romacs-agent-tools--waking (make-hash-table :test #'equal))
         (romacs-agent-tools--answered (make-hash-table :test #'equal))
         (romacs-agent-tools--copies (make-hash-table :test #'equal))
         (romacs-agent-task-messages-tests--written nil)
         (romacs-agent-task-messages-tests--woken nil)
         (romacs-agent-task-messages-tests--lines nil)
         (root (make-temp-file "romacs-task-messages-" t))
         (parent (romacs-agent--make :id romacs-agent-task-messages-tests--parent :harness 'claude
                                     :state 'idle :dir (make-temp-file (expand-file-name "p-" root) t))))
    (puthash (romacs-agent-id parent) parent romacs-agent--sessions)
    (romacs-agent-test-attach parent)
    (cl-letf (((symbol-function 'romacs-agent-tools--deliver)
               (lambda (_session text done &rest _) (push text romacs-agent-task-messages-tests--woken) (funcall done)))
              ((symbol-function 'run-at-time) #'ignore)
              ((symbol-function 'romacs-agent--marks-dir) (lambda () (expand-file-name "marks" root)))
              ((symbol-function 'romacs-agent-tools--caller) (lambda () romacs-agent-task-messages-tests--parent))
              ((symbol-function 'romacs-agent--input)
               (if lines (symbol-function 'romacs-agent--input) #'romacs-agent-task-messages-tests--write))
              ((symbol-function 'romacs-agent--line)
               (if lines #'romacs-agent-task-messages-tests--line (symbol-function 'romacs-agent--line)))
              ((symbol-function 'romacs-agent--continue) #'ignore))
      (unwind-protect
          (funcall body parent (romacs-agent-task-messages-tests--task root "a" 1)
                   (romacs-agent-task-messages-tests--task root "b" 2))
        (ignore-errors (romacs-agent-store--release-owner))
        (delete-directory root t)))))

(defun romacs-agent-task-messages-tests--send (task text &optional mode)
  "Send TEXT to TASK by MODE (default queue), as romacs_task_send does."
  (romacs-agent-tools--send (romacs-mcp--object "taskId" (romacs-agent-id task) "message" text "mode" (or mode "queue"))))

(defun romacs-agent-task-messages-tests--take (task seq)
  "TASK's turn ended: what waits for it goes, and its harness's journal
then says, at SEQ, it took what was written last."
  (setf (romacs-agent-state task) 'idle (romacs-agent-completed-seq task) (romacs-agent-done-seq task))
  (romacs-agent--dispatch task)
  (romacs-agent--raise task (list :type 'input :text "taken" :seq seq
                                  :messages (cdar romacs-agent-task-messages-tests--written))))

(defun romacs-agent-task-messages-tests--end (task parent seq result)
  "TASK's turn ends at SEQ with RESULT, its wake given to PARENT."
  (setf (romacs-agent-state task) 'idle (romacs-agent-turns task) (1+ (romacs-agent-turns task))
        (romacs-agent-done-seq task) seq)
  (romacs-agent--summary-stale (romacs-agent-id task))
  (push (list seq result nil) (romacs-agent-ends task))
  (romacs-agent-tools--wake task)
  (setf (romacs-agent-state parent) 'idle)
  (romacs-agent-tools--flush parent))

(defun romacs-agent-task-messages-tests--read (task)
  "What romacs_task_status says TASK's last result had of its parent's
messages: (LAST-READ UNREAD)."
  (let ((record (romacs-agent-tools--status-of (romacs-mcp--object "taskId" (romacs-agent-id task)))))
    (list (gethash "lastMessageRead" record) (gethash "unreadMessages" record))))

(defun romacs-agent-task-messages-tests--note ()
  "The note on its parent's messages the latest wake's result ends with."
  (let ((result (plist-get (car (romacs-agent-tools--wakes-parse (car romacs-agent-task-messages-tests--woken)))
                           :result)))
    (and (string-match "\\[Its turn had [^]]*\\]\\'" result) (match-string 0 result))))

(ert-deftest romacs-agent-task-messages-a-result-names-the-messages-it-had ()
  ;; Message 1 starts a turn; message 2 waits behind it.  That turn's
  ;; result and wake name 1 as had and 2 as unread; 2 taken by the next
  ;; turn, the result still predates it until that turn ends.
  (romacs-agent-task-messages-tests--with
   (lambda (parent a _b)
     (setf (romacs-agent-state a) 'idle)
     (should (eql (gethash "messageNumber" (romacs-agent-task-messages-tests--send a "one")) 1))
     (let ((one (cadr (car romacs-agent-task-messages-tests--written))))
       (should (eql (plist-get one :number) 1))
       (should (string-match-p "<romacs-message [^>]* number=\"1\" sent=\"[-0-9]+ [:0-9]+\">"
                               (romacs-agent--message-envelope one "one" a)))
       (romacs-agent--raise a (list :type 'input :text "one" :seq 40 :messages (list one))))
     (should (eql (gethash "messageNumber" (romacs-agent-task-messages-tests--send a "two")) 2))
     (should (equal (romacs-agent-task-messages-tests--read a) '(:null [1 2])))
     (romacs-agent-task-messages-tests--end a parent 50 "first result")
     (should (equal (romacs-agent-task-messages-tests--read a) '(1 [2])))
     (should (equal (romacs-agent-task-messages-tests--note)
                    "[Its turn had your messages up to 1; this result predates your message 2.]"))
     (romacs-agent-task-messages-tests--take a 60)
     (should (eql (plist-get (cadr (car romacs-agent-task-messages-tests--written)) :number) 2))
     (should (equal (romacs-agent-task-messages-tests--read a) '(1 [2])))
     (romacs-agent-task-messages-tests--end a parent 70 "second result")
     (should (equal (romacs-agent-task-messages-tests--read a) '(2 [])))
     (should (equal (romacs-agent-task-messages-tests--note) "[Its turn had your messages up to 2.]")))))

(ert-deftest romacs-agent-task-messages-a-new-parent-is-not-credited-with-previous-messages ()
  (romacs-agent-task-messages-tests--with
   (lambda (_parent child adopter)
     (romacs-agent-task-messages-tests--send child "first")
     (romacs-agent-task-messages-tests--take child 40)
     (romacs-agent-task-messages-tests--send child "second")
     (romacs-agent-adopt-session (romacs-agent-id child) (romacs-agent-id adopter) "end" t)
     (cl-letf (((symbol-function 'romacs-agent-tools--caller) (lambda () (romacs-agent-id adopter))))
       (romacs-agent-task-messages-tests--end child adopter 50 "old work")
       (should (equal (romacs-agent-task-messages-tests--read child) '(nil nil)))
       (should romacs-agent-task-messages-tests--woken)
       (should-not (romacs-agent-task-messages-tests--note))
       (setf (romacs-agent-state child) 'running)
       (should (eql (gethash "messageNumber" (romacs-agent-task-messages-tests--send child "third")) 3))
       (should (equal (romacs-agent-task-messages-tests--read child) '(:null [3])))
       (romacs-agent-task-messages-tests--take child 60)
       (romacs-agent-task-messages-tests--end child adopter 70 "new work")
       (should (equal (romacs-agent-task-messages-tests--read child) '(3 [])))
       (should (equal (romacs-agent-task-messages-tests--note) "[Its turn had your messages up to 3.]"))))))

(ert-deftest romacs-agent-task-messages-parked-delivery-keeps-the-new-prompt ()
  (dolist (mode '("queue" "interrupt"))
    (romacs-agent-task-messages-tests--with
     (lambda (_parent child _other)
       (setf (romacs-agent-harness child) 'agy
             (romacs-agent-harness-session child) "parked"
             (romacs-agent-driver-state child) (list :ready t :waiting-bg t :prompt "session/prompt:1"
                                                     :bg-tools '("command")))
       (should (romacs-agent--background-waiting-p child))
       (let ((ack (romacs-agent-task-messages-tests--send child "replacement" mode)))
         (should (equal (mapcar (lambda (line) (gethash "method" (nth 1 line)))
                                romacs-agent-task-messages-tests--lines)
                        '("session/prompt")))
         (should-not (romacs-agent-queue child))
         (should (equal (gethash "delivery" ack) "sent"))))
     t)))

(ert-deftest romacs-agent-task-messages-send-waits-behind-a-draft-under-edit ()
  (romacs-agent-task-messages-tests--with
   (lambda (_parent child _other)
     (let ((draft (romacs-agent-send-later child "draft" nil nil nil nil t)))
       (romacs-agent-queue-hold child draft t)
       (setf (romacs-agent-state child) 'idle)
       (should (equal (gethash "delivery" (romacs-agent-task-messages-tests--send child "later")) "queued"))
       (should (equal (gethash "delivery" (romacs-agent-task-messages-tests--send child "fresh" "replace")) "queued"))
       (should-not romacs-agent-task-messages-tests--written)
       (should (equal (mapcar #'romacs-agent-item-text (romacs-agent-queue child)) '("draft" "fresh")))))))

(ert-deftest romacs-agent-task-messages-edit-holds-an-all-wake-until-delivery ()
  (romacs-agent-task-messages-tests--with
   (lambda (parent child _other)
     (setf (romacs-agent-options child) (plist-put (romacs-agent-options child) :wake "all"))
     (let ((item (romacs-agent-send-later child "draft" nil nil nil nil t)))
       (romacs-agent-queue-hold child item t)
       (romacs-agent-task-messages-tests--end child parent 10 "first")
       (romacs-agent--dispatch child)
       (should-not romacs-agent-task-messages-tests--woken)
       (should-not romacs-agent-task-messages-tests--written)
       (romacs-agent-queue-edit child item "edited")
       (romacs-agent--dispatch child)
       (should (= (length romacs-agent-task-messages-tests--written) 1))
       (romacs-agent-task-messages-tests--end child parent 20 "last")
       (romacs-agent-tools--flush parent)
       (should (= (length romacs-agent-task-messages-tests--woken) 1))
       (let ((wake (car romacs-agent-task-messages-tests--woken)))
         (should (string-match-p "first" wake))
         (should (string-match-p "last" wake)))))))

(ert-deftest romacs-agent-task-messages-numbers-never-go-back ()
  ;; A replaced message keeps its number, and so does one dropped: the
  ;; next is numbered past them, by a restarted Romacs too, as the task's
  ;; directory keeps the last.  Neither counts as unread.
  (romacs-agent-task-messages-tests--with
   (lambda (_parent a _b)
     (romacs-agent-task-messages-tests--send a "one")
     (should (eql (gethash "messageNumber" (romacs-agent-task-messages-tests--send a "two" "replace")) 2))
     (should (equal (romacs-agent-task-messages-tests--read a) '(:null [2])))
     (cl-letf (((symbol-function 'romacs-agent-store-queued-clear) #'ignore))
       (romacs-agent--clear-queue a))
     (should (eql (gethash "messageNumber" (romacs-agent-task-messages-tests--send a "three")) 3))
     (should (equal (romacs-agent-task-messages-tests--read a) '(:null [3])))
     (let ((restarted (romacs-agent--make :id (romacs-agent-id a) :harness 'claude :dir (romacs-agent-dir a)
                                          :options (romacs-agent-options a))))
       (should (eql (plist-get (romacs-agent-sent-numbered restarted (romacs-agent-make-message "m-4" "parent" nil))
                               :number)
                    4))))))

(ert-deftest romacs-agent-task-messages-an-unknown-start-claims-nothing ()
  ;; A restart reading a long journal's tail, or more messages than are
  ;; kept, leaves the earliest unknown: a turn that had none of those known
  ;; is not said to have had none, only what its result predates.
  (let ((late (list (list :number 7 :state 'queued) (list :number 6 :state 'delivered :at 90))))
    (should (equal (romacs-agent-sent-read late 80) '(nil 6 7)))
    (should (equal (romacs-agent-sent-read-note late 80) "\n[This result predates your messages 6, 7.]"))
    (should (equal (romacs-agent-sent-read-note late 95)
                   "\n[Its turn had your messages up to 6; this result predates your message 7.]")))
  ;; Message 1 known: none had is said.
  (should (equal (romacs-agent-sent-read-note (list (list :number 1 :state 'queued)) 10)
                 "\n[Its turn had none of your messages; this result predates your message 1.]")))

(ert-deftest romacs-agent-task-messages-the-journal-keeps-a-number ()
  ;; A journal record and a kept queue keep a message's number and time.
  (let* ((message (list :id "m-5" :kind "parent" :from '(:session "p" :name "lead") :number 5 :sent 1000.5))
         (back (romacs-agent--message-of (romacs-agent--message-json message))))
    (should (equal (list (plist-get back :number) (plist-get back :sent)) '(5 1000.5)))))

(ert-deftest romacs-agent-task-messages-a-broken-count-goes-on ()
  ;; A lost or broken `numbered' file: numbering goes on past what the
  ;; task's queue and turns have, and is written whole.
  (romacs-agent-task-messages-tests--with
   (lambda (_parent a _b)
     (let ((file (romacs-agent-sent--number-file a)))
       (romacs-agent-task-messages-tests--send a "one")
       (pcase-dolist (`(,number . ,break) `((2 . ,(lambda () (write-region "" nil file)))
                                            (3 . ,(lambda () (write-region "3x{" nil file)))
                                            (4 . ,(lambda () (delete-file file)))))
         (funcall break)
         (remhash a romacs-agent-sent--numbers)
         (should (eql (gethash "messageNumber" (romacs-agent-task-messages-tests--send a "next")) number))
         (should (equal (with-temp-buffer (insert-file-contents file) (buffer-string)) (number-to-string number))))
       (should (equal (directory-files (romacs-agent-dir a) nil "\\`numbered") '("numbered")))))))

(ert-deftest romacs-agent-task-messages-others-never-hide-the-last-read ()
  ;; However many others' messages come after, the last of its parent's a
  ;; turn had stays known.
  (romacs-agent-task-messages-tests--with
   (lambda (parent a _b)
     (setf (romacs-agent-state a) 'idle)
     (romacs-agent-task-messages-tests--send a "one")
     (romacs-agent--raise a (list :type 'input :text "one" :seq 40
                                  :messages (cdar romacs-agent-task-messages-tests--written)))
     (romacs-agent-task-messages-tests--end a parent 50 "first result")
     (should (equal (romacs-agent-task-messages-tests--read a) '(1 [])))
     (dotimes (i 65)
       (romacs-agent--raise a (list :type 'input :text "theirs" :seq (+ 60 i)
                                    :messages (list (romacs-agent-make-message (format "s-%d" i) "sibling" nil)))))
     (romacs-agent-task-messages-tests--end a parent 200 "second result")
     (should (equal (romacs-agent-task-messages-tests--read a) '(1 []))))))

(ert-deftest romacs-agent-task-messages-only-a-parent-s-are-numbered ()
  ;; A sibling's message is no parent's: no number, nothing said of it.
  (romacs-agent-task-messages-tests--with
   (lambda (_parent a b)
     (let ((theirs (cl-letf (((symbol-function 'romacs-agent-tools--caller) (lambda () (romacs-agent-id b))))
                     (romacs-agent-task-messages-tests--send a "from b"))))
       (should-not (gethash "messageNumber" theirs))
       (should (equal (romacs-agent-task-messages-tests--read a) '(nil nil)))
       (should (eql (gethash "messageNumber" (romacs-agent-task-messages-tests--send a "from the parent")) 1))))))

(defun romacs-agent-task-messages-tests--queued (task)
  "What romacs_task_status says waits for TASK: each (FIRST-LINE NUMBER
SENT-AT-IS-A-NUMBER)."
  (mapcar (lambda (row) (list (gethash "firstLine" row) (gethash "messageNumber" row) (numberp (gethash "sentAt" row))))
          (gethash "queued" (romacs-agent-tools--status-of (romacs-mcp--object "taskId" (romacs-agent-id task))))))

(defun romacs-agent-task-messages-tests--kept (task)
  "The texts kept across a restart for TASK (`DIR/queued.json')."
  (mapcar #'romacs-agent-item-text (romacs-agent-store-queued (romacs-agent-id task))))

(defun romacs-agent-task-messages-tests--three (a)
  "Send A three messages behind its running turn; check they wait, shown
and kept."
  (dolist (text '("Use the red one.\nIt is in the shed." "Check the blue one." "No: use the blue one."))
    (should (equal (gethash "delivery" (romacs-agent-task-messages-tests--send a text)) "queued")))
  (should (equal (romacs-agent-task-messages-tests--queued a)
                 '(("Use the red one." 1 t) ("Check the blue one." 2 t) ("No: use the blue one." 3 t))))
  (should (equal (romacs-agent-task-messages-tests--kept a)
                 '("Use the red one.\nIt is in the shed." "Check the blue one." "No: use the blue one."))))

(ert-deftest romacs-agent-task-messages-waiting-go-as-one-turn ()
  ;; Three messages sent behind a running turn wait, shown in its record
  ;; (queued) and kept across a restart; at its end they go as one turn,
  ;; oldest first, each numbered and timed, the newest superseding the
  ;; rest where they conflict.  Its journal record names every kept row,
  ;; each let go once it is written; queued clears.
  (romacs-agent-test-with-store
    (make-directory (file-name-directory (romacs-agent-store--file)) t)
    (romacs-agent-task-messages-tests--with
     (lambda (parent a _b)
       (romacs-agent-task-messages-tests--three a)
       (let ((ids (mapcar #'romacs-agent-item-id (romacs-agent-queue a))))
         (setf (romacs-agent-state a) 'idle)
         (romacs-agent--dispatch a)
         (should (= (length romacs-agent-task-messages-tests--lines) 1))
         (pcase-let* ((`(,_ ,object ,journal) (car romacs-agent-task-messages-tests--lines))
                      (content (gethash "content" (gethash "message" object))))
           (should (string-match-p (concat "number=\"1\" sent=\"[^\"]+\">\nUse the red one\\.\nIt is in the shed\\.[^z-a]*"
                                           "number=\"2\" sent=\"[^\"]+\">\nCheck the blue one\\.[^z-a]*"
                                           "number=\"3\" sent=\"[^\"]+\" supersedes=\"1, 2 where they conflict\">\n"
                                           "No: use the blue one\\.")
                                   content))
           (should (equal (gethash "romacsQueued" journal) (car ids)))
           (should (equal (gethash "romacsJoined" journal) (vconcat (cdr ids))))
           (should (equal (mapcar (lambda (m) (gethash "number" m)) (gethash "romacsMessages" journal)) '(1 2 3)))
           (should-not (romacs-agent-queue a))
           (should-not (romacs-agent-task-messages-tests--queued a))
           (should-not (romacs-agent-task-messages-tests--kept a))
           ;; Written, not yet journaled back: no result has had them.
           (should (equal (romacs-agent-task-messages-tests--read a) '(:null [1 2 3])))
           ;; Its record journaled back, as the supervisor writes it, then
           ;; its turn's end: that result had all three.
           (romacs-agent--record a (json-parse-string (json-serialize (romacs-mcp--object "seq" 80 "t" 1.0 "in" journal))))
           (should (equal (mapcar (lambda (m) (list (plist-get m :number) (plist-get m :at))) (romacs-agent-received a))
                          '((3 80) (2 80) (1 80))))
           (romacs-agent-task-messages-tests--end a parent 90 "done")
           (should (equal (romacs-agent-task-messages-tests--read a) '(3 [])))
           (should (equal (romacs-agent-task-messages-tests--note) "[Its turn had your messages up to 3.]")))))
     t)))

(ert-deftest romacs-agent-task-messages-a-failed-joined-write-keeps-them-all ()
  ;; The joined write fails before it is written: every message waits
  ;; again, kept, and goes, joined, at the next chance.
  (romacs-agent-test-with-store
    (make-directory (file-name-directory (romacs-agent-store--file)) t)
    (romacs-agent-task-messages-tests--with
     (lambda (_parent a _b)
       (romacs-agent-task-messages-tests--three a)
       (setf (romacs-agent-state a) 'idle)
       (cl-letf (((symbol-function 'romacs-agent--line) (lambda (&rest _) (error "Gone"))))
         (should-error (romacs-agent--dispatch a)))
       (should (= (romacs-agent-queue-length a) 3))
       (should (= (length (romacs-agent-task-messages-tests--kept a)) 3))
       (romacs-agent--dispatch a)
       (should (= (length romacs-agent-task-messages-tests--lines) 1))
       (should-not (romacs-agent-task-messages-tests--kept a)))
     t)))

(ert-deftest romacs-agent-task-messages-kept-until-written ()
  ;; Every message joined in a turn is still kept as its line goes: an
  ;; editor ending before then loses none.
  (romacs-agent-test-with-store
    (make-directory (file-name-directory (romacs-agent-store--file)) t)
    (romacs-agent-task-messages-tests--with
     (lambda (_parent a _b)
       (romacs-agent-task-messages-tests--three a)
       (setf (romacs-agent-state a) 'idle)
       (let ((kept-then nil) (writes nil)
             (write-file (symbol-function 'romacs-agent-store--queued-write-file)))
         (cl-letf (((symbol-function 'romacs-agent--line)
                    (lambda (&rest _) (setq kept-then (length (romacs-agent-task-messages-tests--kept a)))))
                   ((symbol-function 'romacs-agent-store--queued-write-file)
                    (lambda (path rows)
                      (push (length rows) writes)
                      (funcall write-file path rows))))
           (romacs-agent--dispatch a))
         (should (eql kept-then 3))
         (should (equal writes '(0))))
       (should-not (romacs-agent-task-messages-tests--kept a)))
     t)))

(ert-deftest romacs-agent-task-messages-kept-rows-written-go-once ()
  ;; Written, its rows could not be let go: a restart finds each named by
  ;; the journaled record, the first's and those joined with it, and sends
  ;; none again.
  (romacs-agent-test-with-store
    (make-directory (file-name-directory (romacs-agent-store--file)) t)
    (romacs-agent-task-messages-tests--with
     (lambda (_parent a _b)
       (romacs-agent-task-messages-tests--three a)
       (setf (romacs-agent-state a) 'idle)
       (cl-letf (((symbol-function 'romacs-agent-store-queued-delete)
                  (lambda (_id _item-id &optional done) (when done (funcall done '(error "Locked"))))))
         (romacs-agent--dispatch a))
       (should (= (length romacs-agent-task-messages-tests--lines) 1))
       (should (= (length (romacs-agent-task-messages-tests--kept a)) 3))
       (let ((journal (nth 2 (car romacs-agent-task-messages-tests--lines)))
             (restarted (romacs-agent--make :id (romacs-agent-id a) :harness 'claude :dir (romacs-agent-dir a)
                                            :options (romacs-agent-options a))))
         (with-temp-file (expand-file-name "journal.jsonl" (romacs-agent-dir a))
           (insert (json-serialize (romacs-mcp--object "seq" 80 "t" 1.0 "in" journal)) "\n"))
         (romacs-agent--restore-queue restarted nil)
         (should-not (romacs-agent-queue restarted))
         (should-not (romacs-agent-task-messages-tests--kept a))))
     t)))

(ert-deftest romacs-agent-task-messages-per-turn-kept-go-alone ()
  ;; A per-turn harness's record names no kept row: a kept message to one
  ;; joins no other.
  (let ((item (romacs-agent-item "x" :kind 'next :messages (list (romacs-agent-make-message "m-1" "parent" nil)))))
    (cl-letf (((symbol-function 'romacs-agent--per-turn-p) (lambda (_) t)))
      (should-not (romacs-agent--joinable-p nil item)))
    (cl-letf (((symbol-function 'romacs-agent--per-turn-p) #'ignore))
      (should (romacs-agent--joinable-p nil item)))))

(ert-deftest romacs-agent-task-messages-an-interrupt-stays-first ()
  ;; A kept interrupt is one still after a restart: it goes first, alone.
  (let* ((item (romacs-agent-item "Stop." :kind 'next :id "i-1" :position 1.0 :front t
                                  :messages (list (romacs-agent-make-message "m-1" "parent" nil))))
         (object (json-parse-string (json-serialize (romacs-agent-store--item-object item))
                                    :null-object :null :false-object :false))
         (back (romacs-agent-store--item-from-object "i-1" 1.0 object)))
    (should (romacs-agent-item-front back))
    (remhash "front" object)
    (should-not (romacs-agent-item-front (romacs-agent-store--item-from-object "i-1" 1.0 object)))))

(ert-deftest romacs-agent-task-messages-only-a-parent-supersedes ()
  ;; The newest of a turn's messages supersedes the rest only when all
  ;; are its parent's: with a sibling's among them, none does.
  (let ((one (list :id "1" :number 1)) (two (list :id "2" :number 2)) (theirs (list :id "s")))
    (should (equal (mapcar (lambda (m) (plist-get m :supersedes)) (romacs-agent--superseding (list one two)))
                   '(nil (1))))
    (should-not (cl-some (lambda (m) (plist-get m :supersedes)) (romacs-agent--superseding (list one theirs two))))))

(provide 'romacs-agent-task-messages-tests)
;;; romacs-agent-task-messages-tests.el ends here
