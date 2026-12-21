;;; romacs-agent-queue-tests.el --- Messages waiting for a turn's end -*- lexical-binding: t; -*-
(require 'ert)
(require 'romacs-mcp)

;; Loading romacs-agent installs romacs-agent-tools: the endpoint's
;; registrations are left as they were.
(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent))
(require 'romacs-agent-test-attached)
(require 'romacs-agent-test-stored)

;; These tests start no supervisor or harness: the build's own (beside the
;; binary) are not needed to make a session.
(advice-add 'romacs-agent--check-companions :override #'ignore)

;; Codex's app-server driver is persistent: a per-turn harness is a test
;; harness's.
(romacs-agent-define-harness 'perturn :lifetime 'per-turn :config-variable "PERTURN_HOME"
                             :config-default "~/.perturn")

;; A test session's write: caught by stubbing `romacs-agent--line'.
(defmacro romacs-agent-queue-tests--writing (sent &rest body)
  "BODY with each message line written pushed onto SENT."
  (declare (indent 1))
  `(cl-letf (((symbol-function 'romacs-agent--line) (lambda (_ object &optional _journal) (push object ,sent)))
             ((symbol-function 'romacs-agent--fold-now) #'ignore))
     ,@body))

(ert-deftest romacs-agent-queued-message-stays-until-sent ()
  ;; A write that fails (the harness gone between the check and the
  ;; write) keeps the message first, counted, for the next chance; sent,
  ;; each goes off the queue in order, one turn at a time.
  (let ((session (romacs-agent-test-attach
                  (romacs-agent--make :id "55555555-6666-4777-8888-999999999999" :harness 'claude :state 'running)
                  t)))
    (romacs-agent-send-later session "first")
    (romacs-agent-send-later session "second")
    (romacs-agent-send-later session "ahead" t)
    (should (= (romacs-agent-queue-length session) 3))
    (setf (romacs-agent-state session) 'idle)
    (cl-letf (((symbol-function 'romacs-agent--line) (lambda (&rest _) (error "Gone"))))
      (should-error (romacs-agent--dispatch session)))
    (should (equal (mapcar #'car (romacs-agent-queue session)) '("ahead" "first" "second")))
    (should (= (romacs-agent-queue-length session) 3))
    (should-not (romacs-agent-dispatch session))
    (let ((sent nil))
      (romacs-agent-queue-tests--writing sent
        (romacs-agent--dispatch session)
        ;; Each at a turn's end: the first's turn runs till then.
        (should (eq (romacs-agent-state session) 'running))
        (setf (romacs-agent-state session) 'idle)
        (romacs-agent--dispatch session))
      (should (= (length sent) 2))
      (should (equal (mapcar #'car (romacs-agent-queue session)) '("second")))
      (should (= (romacs-agent-queue-length session) 1)))))

(ert-deftest romacs-agent-queue-grouping-does-not-call-validity ()
  (let* ((message '(:id "message"))
         (valid (lambda () (ert-fail "Validity belongs to dispatch")))
         (item (romacs-agent-item "message" :kind 'next :messages (list message) :valid valid))
         (barrier (romacs-agent-item "user input" :kind 'next)))
    (should (romacs-agent--queue-group-follower-p nil item nil))
    (should-not (romacs-agent--queue-group-follower-p nil item t))
    (should-not (romacs-agent--queue-group-follower-p nil barrier nil))))

(ert-deftest romacs-agent-queued-messages-go-in-one-turn ()
  ;; romacs#405: messages from other sessions waiting for a turn's end go
  ;; in the next turn together, in order, each delivered; one no longer
  ;; wanted is dropped; a message of another kind (the user's, a task's
  ;; results) is separate. A result can follow into the opened turn.
  (let ((session (romacs-agent-test-attach
                  (romacs-agent--make :id "77777777-8888-4999-8aaa-bbbbbbbbbbbb" :harness 'claude :state 'waiting-approval)
                  t))
        (message (lambda (id) (romacs-agent-make-message id "parent" (list :session "p" :name "lead"))))
        (delivered nil) (sent nil))
    (dolist (id '("m-1" "m-2" "m-3"))
      (romacs-agent--admit session (romacs-agent-item (concat "text " id) :kind 'next
                                                      :messages (list (funcall message id))
                                                      :valid (lambda () (not (equal id "m-2")))
                                                      :delivered (lambda () (push id delivered)))))
    (romacs-agent--admit session (romacs-agent-item "results" :kind 'next :valid #'always
                                                    :messages (list (append (funcall message "m-4")
                                                                            (list :wake (list :state "done" :chars 1))))))
    (romacs-agent-send-later session "the user's")
    (setf (romacs-agent-state session) 'idle)
    (let ((records nil))
      (cl-letf (((symbol-function 'romacs-agent--line)
                 (lambda (_ object &optional journal) (push object sent) (push journal records)))
                ((symbol-function 'romacs-agent--fold-now) #'ignore))
        (romacs-agent--dispatch session))
      ;; The journal keeps each message with its own text: a replay, the
      ;; chat and a brief read them one by one.
      (should (equal (mapcar (lambda (m) (list (gethash "id" m) (gethash "text" m)))
                             (gethash "romacsMessages" (cadr records)))
                     '(("m-1" "text m-1") ("m-3" "text m-3")))))
    (should (= (length sent) 2))
    (should (string-prefix-p "results" (gethash "content" (gethash "message" (car sent)))))
    (let ((content (gethash "content" (gethash "message" (cadr sent)))))
      (should (string-match-p "m-1[^z-a]*text m-1[^z-a]*m-3[^z-a]*text m-3" content))
      (should-not (string-match-p "m-2\\|m-4\\|the user's" content)))
    (should (equal delivered '("m-3" "m-1")))
    ;; Its end answers its parent's last.
    (should (equal (romacs-agent-answering session) "m-3"))
    (should (equal (mapcar #'car (romacs-agent-queue session)) '("the user's")))
    (should (= (romacs-agent-queue-length session) 1))))

(ert-deftest romacs-agent-queue-grouping-honors-a-reorder-during-validation ()
  (let* ((session (romacs-agent-test-attach
                   (romacs-agent--make :id "79797979-8888-4999-8aaa-bbbbbbbbbbbb" :harness 'claude :state 'running)
                   t))
         (message (list (romacs-agent-make-message "m-1" "parent" '(:session "p"))))
         (user-item nil)
         (sent nil))
    (romacs-agent-send-later session "head" nil nil #'always message)
    (romacs-agent-send-later session "follower" nil nil
                             (lambda () (romacs-agent-queue-move session user-item -1)) message)
    (romacs-agent-send-later session "later" nil nil #'always message)
    (romacs-agent-send-later session "user input" nil nil nil nil t)
    (setq user-item (car (last (romacs-agent-queue session))))
    (setf (romacs-agent-state session) 'idle)
    (romacs-agent-queue-tests--writing sent
      (romacs-agent--dispatch session))
    (should (= (length sent) 1))
    (should (equal (mapcar #'romacs-agent-item-text (romacs-agent-queue session))
                   '("user input" "later")))))

(ert-deftest romacs-agent-results-waiting-go-in-one-turn ()
  ;; Two deliveries of tasks' results waiting go in one turn, their texts
  ;; in order; a message of another kind waits behind them.
  (let ((session (romacs-agent-test-attach
                  (romacs-agent--make :id "79797979-8888-4999-8aaa-bbbbbbbbbbbb" :harness 'claude :state 'waiting-approval)
                  t))
        (sent nil))
    (dolist (id '("m-1" "m-2"))
      (romacs-agent--admit session (romacs-agent-item (concat "result " id) :kind 'next :valid #'always
                                                      :messages (list (append (romacs-agent-make-message id "child" '(:session "c"))
                                                                              (list :wake (list :state "completed" :chars 1)))))))
    (romacs-agent--admit session (romacs-agent-item "hi" :kind 'next :valid #'always
                                                    :messages (list (romacs-agent-make-message "m-3" "parent" '(:session "p")))))
    (setf (romacs-agent-state session) 'idle)
    (romacs-agent-queue-tests--writing sent
      (romacs-agent--dispatch session))
    (should (= (length sent) 1))
    (should (string-match-p "\\`result m-1\n\nresult m-2\n\n" (gethash "content" (gethash "message" (car sent)))))
    (should (equal (mapcar #'car (romacs-agent-queue session)) '("hi")))))

(ert-deftest romacs-agent-a-listener-s-error-is-no-failed-write ()
  ;; Written, a message is off the queue whatever a listener of its turn's
  ;; start does, an error or a quit: never sent a second time.
  (dolist (failure '(error quit))
    (ert-info ((symbol-name failure) :prefix "listener: ")
      (let ((session (romacs-agent-test-attach
                      (romacs-agent--make :id "7a7a7a7a-8888-4999-8aaa-bbbbbbbbbbbb" :harness 'claude :state 'idle)
                      t))
            ;; Failing once the turn its write began is under way.
            (romacs-agent-event-functions (list (lambda (s _event) (when (eq (romacs-agent-state s) 'running)
                                                                     (signal failure (list "Listener"))))))
            (sent nil))
        (romacs-agent-queue-tests--writing sent
          (romacs-agent-send-later session "one" nil nil #'always
                                   (list (romacs-agent-make-message "m-1" "parent" '(:session "p")))))
        (should (= (length sent) 1))
        (should (null (romacs-agent-queue session)))))))

(ert-deftest romacs-agent-a-turn-answers-its-parent-s-message ()
  ;; A turn taking a sibling's message and then its parent's answers the
  ;; parent's: its end goes to its parent.
  (let ((message (lambda (id kind) (romacs-agent-make-message id kind '(:session "x")))))
    (should (equal (romacs-agent--answered (list (funcall message "s" "sibling") (funcall message "p1" "parent")
                                                 (funcall message "p2" "parent") (funcall message "c" "child")))
                   "p2"))
    (should (equal (romacs-agent--answered (list (funcall message "s" "sibling") (funcall message "c" "child"))) "s"))
    (should-not (romacs-agent--answered nil))))

(ert-deftest romacs-agent-a-limit-s-continuation-answers-what-its-turn-did ()
  ;; The turn going on from one stopped at a usage limit answers that
  ;; turn's message, at its write and as its record is folded (a replay too).
  (let ((parent (list (romacs-agent-make-message "m-2" "parent" '(:session "p")))))
    (should (equal (romacs-agent--turn-answers romacs-agent--limit-continue nil "m-1") "m-1"))
    (should (equal (romacs-agent--turn-answers nil parent "m-1") "m-2"))
    (should-not (romacs-agent--turn-answers nil nil "m-1"))
    (should (equal (plist-get (romacs-agent--input-transition (list :own romacs-agent--limit-continue :seq 5)
                                                              4 4 nil nil "m-1")
                              :answering)
                   "m-1"))
    (should-not (plist-get (romacs-agent--input-transition (list :own "renew-note" :seq 5) 4 4 nil nil "m-1")
                           :answering))
    ;; Work: its end goes to its parent, and a full context renews at it.
    (should (romacs-agent--work-turn-p romacs-agent--limit-continue))
    (should (romacs-agent--work-turn-p nil))
    (should-not (romacs-agent--work-turn-p "renew-note"))
    (let ((session (romacs-agent--make :id "c" :harness 'claude :state 'idle :done-seq 4 :input-seq 4
                                       :completed-seq 4 :answering "m-1" :options '(:parent "p"))))
      (romacs-agent--apply-input-event session (list :type 'input :own romacs-agent--limit-continue :seq 5))
      (should (equal (romacs-agent-answering session) "m-1"))
      ;; Its end goes to the parent, saying what it answers.
      (romacs-agent--apply-completed-turn session (list :seq 6 :turns 1 :reply "done"))
      (should (equal (nth 3 (car (romacs-agent-ends session))) "m-1")))))

(ert-deftest romacs-agent-messages-in-one-turn-are-each-told ()
  ;; One message's delivery failing, or quit, leaves the others' told:
  ;; each was written, none waits to go again.
  (let ((session (romacs-agent-test-attach
                  (romacs-agent--make :id "78787878-8888-4999-8aaa-bbbbbbbbbbbb" :harness 'claude :state 'running)
                  t))
        (told nil) (sent nil))
    (dolist (id '("m-1" "m-2"))
      (romacs-agent--admit session (romacs-agent-item id :kind 'next :valid #'always
                                                      :messages (list (romacs-agent-make-message id "parent" '(:session "p")))
                                                      :delivered (lambda () (push id told)
                                                                   (when (equal id "m-1") (signal 'quit nil))))))
    (setf (romacs-agent-state session) 'idle)
    (romacs-agent-queue-tests--writing sent
      ;; The quit goes on once the others are told.
      (should (eq (condition-case nil (progn (romacs-agent--dispatch session) 'none) (quit 'quit)) 'quit)))
    (should (= (length sent) 1))
    (should (equal told '("m-2" "m-1")))
    (should (null (romacs-agent-queue session)))
    (should (= (romacs-agent-queue-length session) 0))))

(ert-deftest romacs-agent-queue-dispatch-is-one-at-a-time ()
  ;; A per-turn harness's run that ends before it is attached ends the turn
  ;; while its message is being sent: the next is sent after, once each.
  (let ((session (romacs-agent--make :id "66666666-7777-4888-8999-aaaaaaaaaaaa" :harness 'perturn
                                     :state 'running))
        (turns nil))
    (romacs-agent-send-later session "first")
    (romacs-agent-send-later session "second")
    (setf (romacs-agent-state session) 'idle)
    (cl-letf (((symbol-function 'romacs-agent--turn)
               (lambda (s text &rest _)
                 (push text turns)
                 ;; The run ends at once: the run's end asks for the next.
                 (romacs-agent--dispatch s))))
      (romacs-agent--dispatch session))
    (should (equal (reverse turns) '("first" "second")))
    (should (null (romacs-agent-queue session)))
    (should (= (romacs-agent-queue-length session) 0))
    (should (null (romacs-agent-dispatch session)))))

(ert-deftest romacs-agent-resume-sends-what-waits ()
  ;; What waits for a resumed harness goes once it is attached, caught up
  ;; and ready, not before.
  (let ((session (romacs-agent--make :id "77777777-8888-4999-8aaa-bbbbbbbbbbbb" :harness 'claude :state 'starting))
        (sent nil))
    (romacs-agent-send-later session "waited")
    (romacs-agent-queue-tests--writing sent
      (romacs-agent--dispatch session)
      (should (null sent))
      (romacs-agent-test-attach session)
      (romacs-agent--dispatch session)
      (should (null sent))
      (romacs-agent-test-attach session t)
      (romacs-agent--dispatch session))
    (should (= (length sent) 1))
    (should (= (romacs-agent-queue-length session) 0))))

(ert-deftest romacs-agent-resume-sends-only-when-no-turn-was-cut ()
  ;; How the last run ended decides, from the journal's own records: a
  ;; harness that ended in the middle of a turn takes it up again when
  ;; resumed, and what waits goes at that turn's end; one that ended
  ;; between turns gets it once ready.
  (dolist (cut '(nil t))
    (let* ((session (romacs-agent-test-attach
                     (romacs-agent--make :id "88888888-9999-4aaa-8bbb-cccccccccccc" :harness 'claude
                                         :provider "claude")
                     t))
           (romacs-agent-event-functions nil)
           (sent nil))
      (romacs-agent--raise session (list :type 'input :text "a turn" :seq 1))
      (unless cut (romacs-agent--raise session (list :type 'done :text "ok" :seq 2)))
      (setf (romacs-agent-state session) 'running)
      (romacs-agent-send-later session "waited")
      (romacs-agent--raise session (list :type 'exit :status 0 :seq 3))
      ;; Its supervisor gone with it.
      (delete-process (romacs-agent-connection session))
      (should (eq (romacs-agent-interrupted session) cut))
      (cl-letf (((symbol-function 'romacs-agent--check-config-dir) #'ignore)
                ((symbol-function 'romacs-agent--claude-argv) (lambda (&rest _) nil))
                ((symbol-function 'romacs-agent--launch) #'ignore)
                ((symbol-function 'romacs-agent--attach) #'ignore))
        (romacs-agent-resume session))
      (should (= (romacs-agent-queue-length session) 1))
      (romacs-agent-queue-tests--writing sent
        ;; Attached to the resumed harness, its startup answered.
        (romacs-agent-test-attach session t)
        (romacs-agent--dispatch session)
        (should (eq (null sent) cut))
        (when cut
          ;; The resumed turn's end sends it.
          (romacs-agent--raise session (list :type 'done :text "resumed" :seq 4))
          (setf (romacs-agent-state session) 'idle)
          (romacs-agent--dispatch session)))
      (should (= (length sent) 1))
      (should (= (romacs-agent-queue-length session) 0)))))

;;; One gate (romacs#308)

(defun romacs-agent-queue-tests--ack (session)
  "SESSION's attachment acknowledged, as its supervisor says it: its
replay over."
  (let ((connection (romacs-agent-connection session)))
    (process-put connection 'romacs-agent session)
    (romacs-agent--filter connection (list (json-serialize (romacs-mcp--object "attached" 1))))))

(defun romacs-agent-queue-tests--settle ()
  "Run what the editor runs once idle (a deferred dispatch or settle)."
  (accept-process-output nil 0.05))

(defconst romacs-agent-queue-tests--gates
  `(;; Paths 1-4: kept state says ready, the attachment replays still;
    ;; a replayed turn's end does not open it, the acknowledgement does.
    (replaying ,(lambda (s) (setf (romacs-agent-caught-up s) nil))
               ,(lambda (s) (romacs-agent--raise s (list :type 'done :seq 2)) (romacs-agent--settle s))
               romacs-agent-queue-tests--ack)
    ;; Paths 5-6: a turn its records leave under way; its end opens it
    ;; for a turn of its own (a steer goes into it).
    (turn-under-way ,(lambda (s) (setf (romacs-agent-state s) 'running (romacs-agent-input-seq s) 3))
                    ,(lambda (s) (romacs-agent--step s) (romacs-agent--dispatch s))
                    ,(lambda (s) (romacs-agent--raise s (list :type 'done :seq 4))
                       (romacs-agent-queue-tests--settle))
                    romacs-agent-send-later)
    ;; A rollback's or a renewal's relaunch, its old run still stopping:
    ;; its exit, then the resume, opens it.
    (relaunching ,(lambda (s) (cl-letf (((symbol-function 'romacs-agent--stop-then) #'ignore))
                                (romacs-agent--relaunch s)))
                 ,(lambda (s) (romacs-agent-queue-tests--settle) (romacs-agent--dispatch s))
                 nil)
    ;; Path 7: stopped, its harness going: the resumed one takes it.
    (stopped ,(lambda (s) (romacs-agent--set-stopped s t))
             ,(lambda (s) (romacs-agent--dispatch s))
             ,(lambda (s) (romacs-agent--set-stopped s nil) (setf (romacs-agent-caught-up s) nil)
                (romacs-agent-queue-tests--ack s)))
    (selecting ,(lambda (s) (setf (romacs-agent-pending-selection s) (list :state 'resuming)))
               ,(lambda (s) (romacs-agent--dispatch s))
               romacs-agent--settle)
    (rolling-back ,(lambda (s) (romacs-agent-rollback--hold s 'token))
                  ,(lambda (s) (romacs-agent--dispatch s))
                  ,(lambda (s) (romacs-agent-rollback--release s 'token)))
    (renewing ,(lambda (s) (romacs-agent-renew--hold s 'token))
              ,(lambda (s) (romacs-agent--dispatch s))
              ,(lambda (s) (romacs-agent-renew--release s 'token)))
    ;; A line written not yet journaled back: its echo opens it.
    (unechoed ,(lambda (s) (setf (romacs-agent-startup-pending s) "r1"))
              ,(lambda (s) (romacs-agent--dispatch s))
              ,(lambda (s) (romacs-agent--record s (romacs-mcp--object "seq" 5 "in" (romacs-mcp--object
                                                                                    "type" "control_request" "request_id" "r1"
                                                                                    "request" (romacs-mcp--object "subtype" "interrupt"))))
                 (romacs-agent-queue-tests--settle))))
  "Each gate a message to a persistent harness waits at: (NAME CLOSE
EVENTS OPEN SEND), CLOSE shutting it on a session, EVENTS what must not
open it, OPEN its event, nil for one only a resume opens; SEND how the
message is sent, `romacs-agent-send' by default.")

(ert-deftest romacs-agent-send-waits-at-each-gate ()
  ;; romacs#308: whatever shuts it, a message waits, never written early;
  ;; the event that opens it writes it once, its DELIVERED called then.
  (require 'romacs-agent-rollback)
  (require 'romacs-agent-renew)
  (pcase-dolist (`(,name ,close ,events ,open ,send) romacs-agent-queue-tests--gates)
    (ert-info ((symbol-name name) :prefix "gate: ")
      (let* ((romacs-agent--sessions (make-hash-table :test #'equal))
             (romacs-agent-event-functions nil)
             (dir (make-temp-file "romacs-gate-" t))
             (session (romacs-agent--make :id "abababab-0000-4000-8000-000000000000" :harness 'claude
                                          :provider "claude" :state 'idle :dir dir :title "gate"))
             (sent nil) (delivered 0))
        (unwind-protect
            (progn
              (puthash (romacs-agent-id session) session romacs-agent--sessions)
              ;; Started up: nothing of its startup left to write.
              (setf (romacs-agent-driver-state (romacs-agent-test-attach session)) (list :initialized t :ready t))
              (romacs-agent-queue-tests--writing sent
                (cl-letf (((symbol-function 'romacs-agent--keep-soon) #'ignore)
                          ((symbol-function 'romacs-agent--changed) #'ignore))
                  (funcall close session)
                  (if send
                      (progn (funcall send session "hello")
                             (setf (romacs-agent-item-delivered (car (romacs-agent-queue session)))
                                   (lambda () (cl-incf delivered))))
                    (romacs-agent-send session "hello" (lambda () (cl-incf delivered))))
                  (funcall events session)
                  (should-not sent)
                  (should (= delivered 0))
                  (should (= (romacs-agent-queue-length session) 1))
                  (when open
                    (funcall open session)
                    (should (= (length sent) 1))
                    (should (= delivered 1))
                    (should (= (romacs-agent-queue-length session) 0))))))
          (delete-process (romacs-agent-connection session))
          (ignore-errors (romacs-agent-store--release-owner))
          (delete-directory dir t))))))

(ert-deftest romacs-agent-dispatch-releases-a-failed-write-for-retry ()
  (let* ((session (romacs-agent-test-attach
                   (romacs-agent--make :id "write-retry" :harness 'claude :state 'idle) t))
         (romacs-agent-event-functions nil)
         (delivered 0)
         (attempts 0)
         (item (romacs-agent-item "retry" :delivered (lambda () (cl-incf delivered)))))
    (unwind-protect
        (cl-letf (((symbol-function 'romacs-agent--write)
                   (lambda (state next &optional _joined)
                     (should (eq next item))
                     (should (eq (romacs-agent-item-held item) 'sending))
                     (romacs-agent--dispatch state)
                     (when (= (cl-incf attempts) 1) (error "write interrupted")))))
          (romacs-agent--enqueue session item)
          (should-error (romacs-agent--dispatch session))
          (should (eq (car (romacs-agent-queue session)) item))
          (should-not (romacs-agent-item-held item))
          (should-not (romacs-agent-dispatch session))
          (should (zerop delivered))
          (romacs-agent--dispatch session)
          (should (= attempts 2))
          (should (= delivered 1))
          (should-not (romacs-agent-queue session)))
      (delete-process (romacs-agent-connection session)))))

(ert-deftest romacs-agent-a-refused-send-keeps-nothing ()
  ;; Its harness ended, or its write failing: the sender is told and keeps
  ;; its message; the queue keeps no copy to send again.
  (let ((ended (romacs-agent--make :id "acacacac-0000-4000-8000-000000000000" :harness 'claude :state 'ended
                                   :title "ended"))
        (failing (romacs-agent-test-attach
                  (romacs-agent--make :id "adadadad-0000-4000-8000-000000000000" :harness 'claude :state 'idle
                                      :title "failing")
                  t)))
    (should-error (romacs-agent-send ended "hello") :type 'user-error)
    (should-not (romacs-agent-queue ended))
    (should (= (romacs-agent-queue-length ended) 0))
    ;; Its exit read, its supervisor still attached (path 6).
    (romacs-agent-test-attach ended t)
    (should-error (romacs-agent-send ended "hello") :type 'user-error)
    (should (= (romacs-agent-queue-length ended) 0))
    ;; Ended as its kept state says, attached to a supervisor still
    ;; replaying: what ran since decides, so it waits.
    (setf (romacs-agent-caught-up ended) nil)
    (romacs-agent-send ended "hello")
    (should (= (romacs-agent-queue-length ended) 1))
    (cl-letf (((symbol-function 'romacs-agent--line) (lambda (&rest _) (error "Gone")))
              ((symbol-function 'romacs-agent--fold-now) #'ignore))
      (should-error (romacs-agent-send failing "hello")))
    (should-not (romacs-agent-queue failing))
    (should (= (romacs-agent-queue-length failing) 0))))

(ert-deftest romacs-agent-a-failing-head-fails-no-later-sender ()
  ;; A message whose write failed waits first for the next chance; a
  ;; message sent after it is not refused for that failure: it waits
  ;; behind it, the failure said on the session, and both go once writes do.
  (let* ((session (romacs-agent-test-attach
                   (romacs-agent--make :id "afafafaf-0000-4000-8000-000000000000" :harness 'claude :state 'running)
                   t))
         (errors nil) (sent nil) (failing t)
         (romacs-agent-event-functions
          (list (lambda (_ event) (when (eq (plist-get event :type) 'error) (push (plist-get event :text) errors))))))
    (unwind-protect
        (cl-letf (((symbol-function 'romacs-agent--line)
                   (lambda (_ object &optional _journal)
                     (if (and failing (string-search "stuck" (json-serialize object))) (error "Gone") (push object sent))))
                  ((symbol-function 'romacs-agent--fold-now) #'ignore))
          (romacs-agent-send-later session "stuck")
          (setf (romacs-agent-state session) 'idle)
          (should-error (romacs-agent--dispatch session))
          (romacs-agent-send session "the next message")
          (should (= (romacs-agent-queue-length session) 2))
          (should (equal errors '("Gone")))
          (setq failing nil)
          (romacs-agent--dispatch session)
          (setf (romacs-agent-state session) 'idle)
          (romacs-agent--dispatch session)
          (should (= (length sent) 2))
          (should-not (romacs-agent-queue session))
          (should (= (romacs-agent-queue-length session) 0)))
      (delete-process (romacs-agent-connection session)))))

;; Who failed, as a dispatch fails: each test below fails a sender for
;; another's failure, or spins, without its fix.

(defmacro romacs-agent-queue-tests--failing (&rest body)
  "BODY with `session' attached, ready and idle, `errors' the text of each
error event raised on a session, newest first, and `sent' each line written."
  (declare (indent 0))
  `(let* ((session (romacs-agent-test-attach
                    (romacs-agent--make :id "a0a0a0a0-0000-4000-8000-000000000000" :harness 'claude :state 'idle)
                    t))
          (errors nil) (sent nil)
          (romacs-agent-event-functions
           (list (lambda (_ event) (when (eq (plist-get event :type) 'error) (push (plist-get event :text) errors))))))
     (unwind-protect
         (romacs-agent-queue-tests--writing sent ,@body)
       (delete-process (romacs-agent-connection session)))))

(ert-deftest romacs-agent-another-sessions-failed-write-is-no-senders ()
  ;; Another session's write failing within this one's dispatch is not
  ;; this one's: a later failure of the sender's own is still its own,
  ;; and no failure is left recorded after.
  (romacs-agent-queue-tests--failing
    (let ((other (romacs-agent-test-attach
                  (romacs-agent--make :id "a1a1a1a1-0000-4000-8000-000000000000" :harness 'claude :state 'running)
                  t)))
      (unwind-protect
          (cl-letf (((symbol-function 'romacs-agent--line)
                     (lambda (target object &optional _journal)
                       (if (eq target other) (error "Other gone") (push object sent)))))
            (romacs-agent-send-later other "to the other")
            (setf (romacs-agent-state other) 'idle)
            (should-error (romacs-agent--dispatch other))
            (should-not romacs-agent--failed)
            (let ((romacs-agent-hold-functions
                   (list (lambda (held)
                           (when (eq held session)
                             (ignore-errors (romacs-agent--dispatch other))
                             (error "Hold broke"))))))
              (should (equal (cadr (should-error (romacs-agent-send session "mine"))) "Hold broke")))
            (should-not (romacs-agent-queue session))
            (should-not sent))
        (delete-process (romacs-agent-connection other))))))

(ert-deftest romacs-agent-an-unencodable-renewal-does-not-spin ()
  ;; A renewal's prompt no harness takes is let go once per dispatch: it
  ;; is in no queue, so letting it go is no progress to go on from.
  (romacs-agent-queue-tests--failing
    (let ((romacs-agent--sessions (make-hash-table :test #'equal)))
      (puthash (romacs-agent-id session) session romacs-agent--sessions)
      (setf (romacs-agent-brief session) "brief"
            (romacs-agent-driver-state session)
            (list :ready t :renew-continuation (string-to-multibyte (unibyte-string ?g ?o #o351))))
      (let ((romacs-agent-event-functions
             (cons (lambda (_session _event) (when (> (length errors) 5) (throw 'spun t))) romacs-agent-event-functions)))
        (should-not (catch 'spun (romacs-agent--dispatch session) nil)))
      (should (= (length errors) 1))
      (should-not sent))))

(ert-deftest romacs-agent-a-failing-validator-fails-no-later-sender ()
  ;; A message whose VALID signals cannot say it is wanted: it is let go,
  ;; its failure said on the session, and the message sent after it goes.
  (romacs-agent-queue-tests--failing
    (setf (romacs-agent-state session) 'running)
    (romacs-agent-send-later session "broken" nil nil (lambda () (error "No such generation")))
    (setf (romacs-agent-state session) 'idle)
    (romacs-agent-send session "mine")
    (should (= (length sent) 1))
    (should-not (romacs-agent-queue session))
    (should (equal errors '("A message was not sent: No such generation")))))

(ert-deftest romacs-agent-a-steer-is-its-turns-alone ()
  ;; Sent into a running turn, a message steers it at once; sent while
  ;; none runs (its harness starting), each waits for a turn of its own;
  ;; one whose turn ended before it could go waits for a turn of its own.
  (require 'romacs-agent-rollback)
  (let ((session (romacs-agent-test-attach
                  (romacs-agent--make :id "aeaeaeae-0000-4000-8000-000000000000" :harness 'claude :state 'idle)))
        (sent nil))
    (romacs-agent-queue-tests--writing sent
      (cl-letf (((symbol-function 'romacs-agent--changed) #'ignore))
        ;; Starting: not ready.
        (romacs-agent-send session "one")
        (romacs-agent-send session "two")
        (should-not sent)
        (setf (romacs-agent-driver-state session) (list :initialized t :ready t))
        (romacs-agent--dispatch session)
        (should (= (length sent) 1))
        (should (= (romacs-agent-queue-length session) 1))
        ;; Into the turn "one" began: at once.
        (romacs-agent-send session "steer")
        (should (= (length sent) 2))
        (should (equal (mapcar #'car (romacs-agent-queue session)) '("two")))
        ;; A steer held (a rollback) past its turn's end: a turn of its own.
        (romacs-agent-rollback--hold session 'token)
        (romacs-agent-send session "late")
        (romacs-agent--raise session (list :type 'done :seq 5))
        (romacs-agent-rollback--release session 'token)
        (should (= (length sent) 3))
        (should (equal (gethash "content" (gethash "message" (car sent))) "two"))
        (should (equal (mapcar #'car (romacs-agent-queue session)) '("late")))))))

(ert-deftest romacs-agent-a-delivery-to-an-ended-harness-waits ()
  ;; A tool's delivery has no sender to keep it: refused, it waits for the
  ;; resume, the refusal said on the session.
  (require 'romacs-agent-tools)
  (let* ((session (romacs-agent-test-attach
                   (romacs-agent--make :id "afafafaf-0000-4000-8000-000000000000" :harness 'claude :state 'ended
                                       :title "parent")
                   t))
         (said nil)
         (romacs-agent-event-functions (list (lambda (_ event) (when (eq (plist-get event :type) 'error)
                                                                (push (plist-get event :text) said))))))
    (romacs-agent-tools--deliver session "a wake" #'ignore nil nil 'next)
    (should (equal (mapcar #'car (romacs-agent-queue session)) '("a wake")))
    (should (string-match-p "has ended" (car said)))))

(ert-deftest romacs-agent-a-relaunch-that-does-not-stop-stays-held ()
  ;; Its old run never going, or its stop never started: nothing reaches
  ;; the conversation it left, and the session says how to go on.
  (let* ((session (romacs-agent-test-attach
                   (romacs-agent--make :id "a0a0a0a0-0000-4000-8000-000000000000" :harness 'claude :state 'idle)
                   t))
         (said nil) (resumed nil)
         (romacs-agent-event-functions (list (lambda (_ event) (when (eq (plist-get event :type) 'error)
                                                                (push (plist-get event :text) said))))))
    ;; Its stop answered, the old attachment there past its wait.
    (cl-letf (((symbol-function 'romacs-agent--stop-then) #'ignore)
              ((symbol-function 'romacs-agent-resume) (lambda (_) (setq resumed t))))
      (romacs-agent--relaunch session)
      (romacs-agent--resume-when-gone session 0))
    (should-not resumed)
    (should (romacs-agent--held-p session))
    (should (string-match-p "did not stop" (car said)))
    (setf (romacs-agent-driver-state session) (list :ready t) said nil)
    (cl-letf (((symbol-function 'romacs-agent--stop-then) (lambda (&rest _) (error "No systemctl"))))
      (should-error (romacs-agent--relaunch session)))
    (should (romacs-agent--held-p session))
    (should (string-match-p "did not stop" (car said)))))

(ert-deftest romacs-agent-queued-messages-outlive-a-restart ()
  ;; romacs#287: what waits in a session's queue, all data, is kept in the
  ;; store, its session marked; a session made again (a restart) takes it
  ;; back in order, a steer as a turn of its own; written, dropped or
  ;; cleared, it is let go, the mark with its last.  One with a function
  ;; (a tool's delivery) is not kept.
  (romacs-agent-test-with-store
    (make-directory (file-name-directory (romacs-agent-store--file)) t)
    (let* ((id "b0b0b0b0-0000-4000-8000-000000000000")
           (mark (expand-file-name (format "%s.queued" id) (romacs-agent--marks-dir)))
           (session (romacs-agent-test-attach
                     (romacs-agent--make :id id :harness 'claude :state 'running :title "kept")
                     t))
           (sent nil))
      (romacs-agent-send-later session "a")
      (romacs-agent-send-later session "b")
      (romacs-agent-send-later session "first" t)
      (romacs-agent-send session "steer")
      (romacs-agent-send-later session "checked" nil nil #'always)
      (should (file-exists-p mark))
      (should (equal (mapcar #'car (romacs-agent-store-queued id)) '("first" "a" "b")))
      ;; Its steer went at once: never kept past its write.  Made again,
      ;; one sent to it as it loads goes after what was kept.
      (let ((again (romacs-agent--make :id id :harness 'claude :state 'running :title "kept")))
        (romacs-agent-test-attach again t)
        (romacs-agent-send-later again "meanwhile")
        ;; Put first as it loads: ahead of what was kept too.
        (romacs-agent-send-later again "urgent" t)
        (setf (romacs-agent-state again) 'idle)
        ;; Its harness ready: the first goes at once, let go.
        (romacs-agent-queue-tests--writing sent (romacs-agent--restore-queue again nil))
        (should (equal (gethash "content" (gethash "message" (car sent))) "urgent"))
        (should (equal (mapcar #'car (romacs-agent-queue again)) '("first" "a" "b" "meanwhile")))
        (should (cl-every (lambda (item) (eq (romacs-agent-item-kind item) 'next)) (romacs-agent-queue again)))
        ;; Their places kept for a restart after.
        (should (equal (mapcar #'car (romacs-agent-store-queued id)) '("first" "a" "b" "meanwhile")))
        ;; Cleared (a task cancelled): its kept ones too, loaded or not.
        (let ((other (romacs-agent--make :id id :harness 'claude :state 'idle :title "kept")))
          (romacs-agent--clear-queue other)))
      (should-not (romacs-agent-store-queued id))
      (should-not (file-exists-p mark)))))

(ert-deftest romacs-agent-a-kept-message-keeps-its-body ()
  ;; A task's message queued behind a running turn, as romacs_task_send
  ;; queues it: its text is its item's, its message naming none.  Kept
  ;; across a restart, it reaches its harness with that text in its
  ;; envelope, never an empty one.
  (require 'romacs-agent-tools)
  (romacs-agent-test-with-store
    (make-directory (file-name-directory (romacs-agent-store--file)) t)
    (let* ((id "b2b2b2b2-0000-4000-8000-000000000000")
           (parent (romacs-agent--make :id "b3b3b3b3-0000-4000-8000-000000000000" :harness 'claude
                                       :state 'idle :title "lead"))
           (session (romacs-agent-test-attach
                     (romacs-agent--make :id id :harness 'claude :state 'running :title "kept")
                     t))
           (message (romacs-agent-tools--message "parent" parent))
           (sent nil))
      (romacs-agent-send-later session "the ruling" nil nil nil (list message))
      (let ((again (romacs-agent--make :id id :harness 'claude :state 'idle :title "kept")))
        (romacs-agent-test-attach again t)
        (romacs-agent-queue-tests--writing sent (romacs-agent--restore-queue again nil))
        (should (= (length sent) 1))
        (should (string-match-p (format "<romacs-message id=\"%s\"[^>]*>\nthe ruling\n</romacs-message>"
                                        (plist-get message :id))
                                (gethash "content" (gethash "message" (car sent)))))))))

(ert-deftest romacs-agent-a-message-json-cannot-carry-is-kept-by-no-store ()
  ;; A raw byte (a Lisp caller's string): its row is JSON too, so it is
  ;; not kept, the call is not refused by the store, and it is let go at
  ;; its turn, its failure said on the session, what is behind it written.
  (romacs-agent-test-with-store
    (make-directory (file-name-directory (romacs-agent-store--file)) t)
    (let* ((id "b1b1b1b1-0000-4000-8000-000000000000")
           (session (romacs-agent-test-attach
                     (romacs-agent--make :id id :harness 'claude :state 'running :title "kept")
                     t))
           (errors nil) (sent nil)
           (romacs-agent-event-functions
            (list (lambda (_ event) (when (eq (plist-get event :type) 'error) (push event errors))))))
      (unwind-protect
          (progn
            (romacs-agent-send-later session (string-to-multibyte (unibyte-string ?b ?a ?d #o351)) nil nil nil nil t)
            (romacs-agent-send-later session "good" nil nil nil nil t)
            (should (equal (mapcar #'car (romacs-agent-store-queued id)) '("good")))
            (setf (romacs-agent-state session) 'idle)
            (romacs-agent-queue-tests--writing sent (romacs-agent--dispatch session))
            (should (= (length sent) 1))
            (should (equal (gethash "content" (gethash "message" (car sent))) "good"))
            (should-not (romacs-agent-queue session))
            (should (= (length errors) 1)))
        (delete-process (romacs-agent-connection session))))))

(ert-deftest romacs-agent-a-limit-continuation-is-made-once ()
  ;; Sol S2: a stop after its row was kept, before the selection's manifest
  ;; write, applies the move again as the session loads, ahead of the kept
  ;; rows: the one continuation (named by its limit), not two.  The limit's
  ;; end is answered at once (no wake sends it meanwhile), with the ends
  ;; there then, and kept answered only once that row is: a stop before
  ;; leaves it to the parent.  A store of its own, as
  ;; `romacs-agent-test-with-store' makes one.
  (let* ((store-root (file-name-as-directory (make-temp-file "romacs-store-" t)))
         (process-environment (cons (concat "XDG_STATE_HOME=" store-root) process-environment))
         (romacs-agent-store--db nil))
    (unwind-protect
     (let* ((id "c1c1c1c1-0000-4000-8000-000000000000")
           (dir (expand-file-name id (romacs-agent--state-root)))
           (make (lambda () (romacs-agent--make :id id :harness 'claude :state 'ended :dir dir :done-seq 84
                                                :limited '(:provider "claude"))))
           (told nil)
           (romacs-agent-moved-functions (list (lambda (_s from to _l &optional _k) (push (cons from to) told)))))
      (make-directory (file-name-directory (romacs-agent-store--file)) t)
      (make-directory dir t)
      (write-region "" nil (expand-file-name "journal.jsonl" dir) nil 'silent)
      (cl-letf (((symbol-function 'run-at-time) #'ignore))
        (romacs-agent--moved (funcall make) "claude" "claude2" '(:provider "claude"))
        (should (= (length (romacs-agent-store-queued id)) 1))
        (let ((again (funcall make)))
          (romacs-agent--moved again "claude" "claude2" '(:provider "claude"))
          (romacs-agent--restore-queue again nil)
          (should (equal (mapcar #'romacs-agent-item-id (romacs-agent-queue again)) '("limit-continue-84")))
          (should (= (length (romacs-agent-store-queued id)) 1)))
        (should (equal told '(("claude" . "claude2") ("claude" . "claude2"))))
        (let* ((written nil) (other (expand-file-name "other" store-root))
               (session (romacs-agent--make :id "d1d1d1d1-0000-4000-8000-000000000000" :harness 'claude :dir other
                                            :state 'ended :done-seq 9 :limited '(:provider "claude")
                                            :ends (list (list 9 "limit" t "m-1"))))
               (romacs-agent-tools--answered (make-hash-table :test #'equal))
               (romacs-agent-moved-functions (list #'romacs-agent-tools--moved))
               (answered (lambda () (and (file-exists-p (expand-file-name "answered" other))
                                         (with-temp-buffer (insert-file-contents (expand-file-name "answered" other))
                                                           (buffer-string))))))
          (make-directory other t)
          (cl-letf (((symbol-function 'romacs-agent-store-queued-put) (lambda (_id _item done) (setq written done))))
            (romacs-agent--moved session "claude" "claude2" '(:provider "claude"))
            (should-not (romacs-agent-tools--wanted-p session 9))
            (should-not (funcall answered))
            ;; Its going on's own end, come before the row is kept: not answered.
            (push (list 11 "continued" nil "m-1") (romacs-agent-ends session))
            (funcall written '(ok t))
            (should (equal (funcall answered) "9\n"))
            (should (romacs-agent-tools--wanted-p session 11))
            ;; A row the writer could not keep: the end not kept answered.
            (setf (romacs-agent-queue session) nil (romacs-agent-done-seq session) 12
                  (romacs-agent-ends session) (list (list 12 "limit" t "m-2")))
            (romacs-agent--moved session "claude" "claude2" '(:provider "claude"))
            (funcall written '(error (error "Disk full")))
            (should (equal (funcall answered) "9\n"))))))
      (when (cdr romacs-agent-store--db) (ignore-errors (sqlite-close (cdr romacs-agent-store--db))))
      (ignore-errors (romacs-agent-store--release-owner))
      (delete-directory store-root t))))

(ert-deftest romacs-agent-kept-messages-start-their-harness ()
  ;; Sol S2: restored with a move's continuation kept, its harness stopped
  ;; for the move (a stop after its commit, before its new run), its queue
  ;; never ran and its end was answered: neither.  That continuation starts
  ;; its harness.  An ordinary kept prompt never does: a task its user
  ;; stopped stays stopped, and a settled one too.
  (let* ((romacs-agent--sessions (make-hash-table :test #'equal))
         (opened 0)
         (load (lambda (item &optional settled)
                 (let ((session (romacs-agent--make :id "k" :harness 'claude :state 'ended)))
                   (puthash "k" session romacs-agent--sessions)
                   (cl-letf (((symbol-function 'romacs-agent-store-queued) (lambda (_) (list item)))
                             ((symbol-function 'romacs-agent-settled-p) (lambda (_) settled)))
                     (romacs-agent--restore-queue session nil))
                   (mapcar #'car (romacs-agent-queue session))))))
    (cl-letf (((symbol-function 'romacs-agent--sent-queued) (lambda (&rest _) '(nil)))
              ((symbol-function 'romacs-agent--open) (lambda (_) (cl-incf opened))))
      (should (equal (funcall load (romacs-agent-item "kept" :id "q" :position 1.0 :kept t)) '("kept")))
      (should (= opened 0))
      (let ((continuation (romacs-agent--limit-continuation "claude" "claude2" 84)))
        (setf (romacs-agent-item-position continuation) 1.0 (romacs-agent-item-kept continuation) t)
        (should (= (length (funcall load continuation)) 1))
        (should (= opened 1))
        (setf (romacs-agent-item-kept continuation) t)
        (funcall load continuation t)
        (should (= opened 1))))))

(ert-deftest romacs-agent-a-kept-message-written-is-never-sent-twice ()
  ;; Written to its harness, its id in the journal's input record, then
  ;; the editor ends before its kept row is let go: the session made
  ;; again sends it no second time, and its row goes.  Its records in
  ;; their journal, or moved to SQLite, or an old chat's resumed: its
  ;; input in the journal past SQLite's records.
  (dolist (where '(journal store resumed))
    (romacs-agent-test-with-store
      (make-directory (file-name-directory (romacs-agent-store--file)) t)
      (let* ((id (pcase where ('journal "b1b1b1b1-0000-4000-8000-000000000000") ('store "b2b2b2b2-0000-4000-8000-000000000000")
                   (_ "b4b4b4b4-0000-4000-8000-000000000000")))
             (dir (expand-file-name id (romacs-agent--state-root)))
             (session (progn (make-directory dir t)
                             (romacs-agent-test-attach
                              (romacs-agent--make :id id :harness 'claude :state 'running :title "once" :dir dir)
                              t)))
             (journaled nil) (sent nil))
        (romacs-agent-send-later session "once")
        (setf (romacs-agent-state session) 'idle)
        ;; Its write journals what the supervisor would; its row's delete
        ;; never commits (the editor ends first).
        (cl-letf (((symbol-function 'romacs-agent--line)
                   (lambda (_ object &optional journal) (setq journaled (or journal object))))
                  ((symbol-function 'romacs-agent--fold-now) #'ignore)
                  ((symbol-function 'romacs-agent-store-queued-delete) #'ignore))
          (romacs-agent--dispatch session))
        (should (gethash "romacsQueued" journaled))
        (when (eq where 'resumed)
          (write-region (concat (json-serialize (romacs-mcp--object "note" (romacs-mcp--object "type" "run") "seq" 1 "t" 1.0)) "\n")
                        nil (expand-file-name "journal.jsonl" dir) nil 'silent)
          (should (romacs-agent-test-import session)))
        (write-region (concat (json-serialize (romacs-mcp--object "seq" (if (eq where 'resumed) 2 1) "t" 1.0 "in" journaled)) "\n")
                      nil (expand-file-name "journal.jsonl" dir) nil 'silent)
        (should (equal (mapcar #'car (romacs-agent-store-queued id)) '("once")))
        (let ((again (romacs-agent-test-attach
                      (romacs-agent--make :id id :harness 'claude :state 'idle :title "once" :dir dir) t)))
          (when (eq where 'store)
            (should (romacs-agent-test-import again t)))
          (unless (eq where 'journal) (should (romacs-agent-events-p again)))
          (romacs-agent-queue-tests--writing sent (romacs-agent--restore-queue again nil))
          (should-not sent)
          (should-not (romacs-agent-queue again)))
        (should-not (romacs-agent-store-queued id))))))

(ert-deftest romacs-agent-queue-restores-joined-inputs-in-one-write ()
  ;; The harness accepted a group just before a restart.  Publish the
  ;; recovered queue once, without an intermediate copy for each item.
  (romacs-agent-test-with-store
    (let* ((id "8a716a0b-0000-4000-8000-000000000000")
           (dir (expand-file-name id (romacs-agent--state-root)))
           (session (romacs-agent--make :id id :dir dir :harness 'claude :state 'idle))
           (file (romacs-agent-store--queued-file id))
           (write-queue (symbol-function 'romacs-agent-store--queued-write-file))
           (writes 0))
      (romacs-agent-store--queued-write-file
       file (cl-loop for name in '("first" "second" "third") for n from 1
                     collect (romacs-agent-item name :position n :id name)))
      (write-region "{\"seq\":1,\"in\":{\"romacsQueued\":\"first\",\"romacsJoined\":[\"second\",\"third\"]}}\n"
                    nil (expand-file-name "journal.jsonl" dir) nil 'silent)
      (cl-letf (((symbol-function 'romacs-agent-store--queued-write-file)
                 (lambda (path items)
                   (cl-incf writes)
                   (funcall write-queue path items))))
        (romacs-agent--restore-queue session nil))
      (should-not (romacs-agent-queue session))
      (should-not (romacs-agent-store-queued id))
      (should (= writes 1)))))

(ert-deftest romacs-agent-queue-failed-recovery-keeps-the-mark ()
  (romacs-agent-test-with-store
    (let* ((id "8a716a0b-0000-4000-8000-000000000001")
           (dir (expand-file-name id (romacs-agent--state-root)))
           (session (romacs-agent--make :id id :dir dir :state 'idle :harness 'claude))
           (mark (expand-file-name (concat id ".queued") (romacs-agent--marks-dir))))
      (romacs-agent-mark id 'queued t)
      (romacs-agent-store--queued-write-file
       (romacs-agent-store--queued-file id) (list (romacs-agent-item "sent" :position 1 :id "sent")))
      (write-region "{\"seq\":1,\"in\":{\"romacsQueued\":\"sent\"}}\n"
                    nil (expand-file-name "journal.jsonl" dir) nil 'silent)
      (cl-letf (((symbol-function 'romacs-agent-store--queued-write-file)
                 (lambda (_path _items) (error "Disk full"))))
        (romacs-agent--restore-queue session nil))
      (should (file-exists-p mark))
      (should-not (romacs-agent-queue session))
      (should (romacs-agent-store-queued id))
      (romacs-agent--restore-queue session nil)
      (should-not (file-exists-p mark))
      (should-not (romacs-agent-store-queued id)))))

(ert-deftest romacs-agent-queue-ring-fails-before-a-write ()
  ;; A failed reservation never sends the message.  If the connection
  ;; refuses a write, make its queued item eligible for another try.
  (romacs-agent-test-with-store
    (let* ((id "f031eb3d-0000-4000-8000-000000000001")
           (dir (expand-file-name id (romacs-agent--state-root)))
           (session (romacs-agent-test-attach
                     (romacs-agent--make :id id :dir dir :title "ring" :harness 'claude :state 'running) t))
           (sent nil))
      (make-directory dir t)
      (process-put (romacs-agent-connection session) 'ring-host t)
      (romacs-agent-send-later session "retry")
      (setf (romacs-agent-state session) 'idle)
      (cl-letf (((symbol-function 'romacs-agent-store--queued-write-file)
                 (lambda (_path _items) (error "Disk full"))))
        (romacs-agent-queue-tests--writing sent
          (should-error (romacs-agent--dispatch session) :type 'user-error)))
      (should-not sent)
      (cl-letf (((symbol-function 'romacs-agent--line) (lambda (&rest _) (error "Gone"))))
        (should-error (romacs-agent--dispatch session)))
      (should (equal (mapcar #'car (romacs-agent-store-queued id)) '("retry")))
      (let ((again (romacs-agent-test-attach
                    (romacs-agent--make :id id :dir dir :title "ring" :harness 'claude :state 'idle) t)))
        (process-put (romacs-agent-connection again) 'ring-host t)
        (romacs-agent-queue-tests--writing sent (romacs-agent--restore-queue again nil)))
      (should (= (length sent) 1))
      (should-not (romacs-agent-store-queued id)))))

(ert-deftest romacs-agent-delivery-uses-only-direct-input-ids ()
  ;; Output and quoted metadata can include the exact ID of a pending
  ;; message.  They must not make it disappear from the restored queue.
  (romacs-agent-test-with-store
    (let* ((id "83780000-0000-4000-8000-000000000001")
           (dir (expand-file-name id (romacs-agent--state-root)))
           (session (romacs-agent--make :id id :dir dir))
           (journal (expand-file-name "journal.jsonl" dir))
           (ids '("old" "new" "joined" "nested" "quoted" "echo" "waiting")))
      (make-directory dir t)
      (romacs-agent-test-old-records
       session '("{\"seq\":1,\"in\":{\"romacsQueued\": \"old\"}}"
                 "{\"seq\":2,\"in\":{\"meta\":{\"romacsQueued\":\"nested\"}}}"))
      (write-region (concat "{\"seq\":3,\"out\":{\"romacsQueued\":\"echo\"}}\n"
                            "{\"seq\":4,\"in\":{\"meta\":{\"romacsJoined\":[\"quoted\"]}}}\n"
                            "{\"seq\":5,\"in\":{\"romacsQueued\": \"new\",\"romacsJoined\":[\"j\\u006fined\"]}}\n")
                    nil journal nil 'silent)
      (let ((found (romacs-agent--sent-queued session ids)))
        (should (equal (sort (car found) #'string<) '("joined" "new" "old")))
        (should-not (cdr found))))))

(ert-deftest romacs-agent-delivery-keeps-evidence-across-a-broken-record ()
  (romacs-agent-test-with-store
    (let* ((id "83780000-0000-4000-8000-000000000002")
           (dir (expand-file-name id (romacs-agent--state-root)))
           (session (romacs-agent--make :id id :dir dir))
           (journal (expand-file-name "journal.jsonl" dir))
           (ids '("old" "new" "waiting")))
      (make-directory dir t)
      (romacs-agent-test-old-records session '("{\"seq\":1,\"in\":{\"romacsQueued\":\"old\"}}"))
      (write-region "torn\n{\"seq\":3,\"in\":{\"romacsQueued\":\"new\"}}\n" nil journal nil 'silent)
      (let ((found (romacs-agent--sent-queued session ids)))
        (should (equal (sort (car found) #'string<) '("new" "old")))
        (should (equal (cdr found) '("waiting"))))
      (write-region "{\"seq\":3,\"in\":{\"romacsQueued\":\"new\"}}\n" nil journal nil 'silent)
      (romacs-agent-test--store-write
       (lambda (db)
         (sqlite-execute db "insert into events values (?, 2, 1, 'in', 'torn')" (list id))))
      (let ((found (romacs-agent--sent-queued session ids)))
        (should (equal (sort (car found) #'string<) '("new" "old")))
        (should (equal (cdr found) '("waiting")))))))

(ert-deftest romacs-agent-a-kept-message-unsure-waits ()
  ;; Its lookup failed (its journal path is a directory): not sent now,
  ;; its row kept for the next load, and said as an error (its parent's
  ;; to be told).
  (romacs-agent-test-with-store
    (make-directory (file-name-directory (romacs-agent-store--file)) t)
    (let* ((id "b3b3b3b3-0000-4000-8000-000000000000")
           (dir (expand-file-name id (romacs-agent--state-root)))
           (session (progn (make-directory dir t)
                           (make-directory (expand-file-name "journal.jsonl" dir))
                           (romacs-agent-test-attach
                            (romacs-agent--make :id id :harness 'claude :state 'running :title "unsure" :dir dir)
                            t)))
           (sent nil))
      (romacs-agent-send-later session "maybe")
      (let ((again (romacs-agent-test-attach
                    (romacs-agent--make :id id :harness 'claude :state 'idle :title "unsure" :dir dir) t)))
        (let* ((said nil)
               (romacs-agent-event-functions (list (lambda (_s event) (when (plist-get event :unsure) (push event said))))))
          (romacs-agent-queue-tests--writing sent (romacs-agent--restore-queue again nil))
          (should (equal (mapcar (lambda (e) (plist-get e :type)) said) '(error)))
          (should (string-match-p (format "task %s (unsure) may not have reached it.*\"maybe\".*none is sent twice" id)
                                  (plist-get (car said) :text))))
        (should-not sent)
        (should-not (romacs-agent-queue again)))
      (should (equal (mapcar #'car (romacs-agent-store-queued id)) '("maybe"))))))

(ert-deftest romacs-agent-cut-turn-stays-cut-across-runs ()
  ;; A cut turn, resumed, cut again (its resumption journals no prompt):
  ;; still cut, until a real done; a journal replayed anew says the same.
  (let ((records (list (list :type 'input :text "a turn" :seq 1)
                       (list :type 'exit :status 1 :seq 2)
                       (list :type 'session :seq 3)
                       (list :type 'exit :status 1 :seq 4))))
    (dolist (_ '(live replayed))
      (let ((session (romacs-agent--make :id "99999999-aaaa-4bbb-8ccc-dddddddddddd" :harness 'claude))
            (romacs-agent-event-functions nil))
        (dolist (event records) (romacs-agent--raise session event))
        (should (romacs-agent-interrupted session))
        (romacs-agent--raise session (list :type 'done :text "at last" :seq 5))
        (romacs-agent--raise session (list :type 'exit :status 0 :seq 6))
        (should-not (romacs-agent-interrupted session))))))

;;; romacs#357: a queue's rows are lost to no failure

(ert-deftest romacs-agent-queue-a-store-that-will-not-open-is-unread ()
  ;; An unreadable `queued.json': unread, never empty, at startup and at unmark.
  (romacs-agent-test-with-store
    (make-directory (romacs-agent--state-root) t)
    (let* ((id "d4d4d4d4-0000-4000-8000-000000000000")
           (mark (expand-file-name (format "%s.queued" id) (romacs-agent--marks-dir)))
           (session (romacs-agent-test-attach (romacs-agent--make :id id :harness 'claude :state 'running :title "o") t)))
      (romacs-agent-send-later session "one")
      (romacs-agent-send-later session "two")
      (cl-letf (((symbol-function 'insert-file-contents) (lambda (&rest _) (signal 'file-error '("Permission denied")))))
        (should-error (romacs-agent-store-queued id) :type 'romacs-agent-store-unread)
        (should (funcall (cdr (assq 'queued romacs-agent-mark-kinds)) (expand-file-name id (romacs-agent--state-root)) nil))
        (setf (romacs-agent-item-kept (cadr (romacs-agent-queue session))) nil)
        (romacs-agent--unkeep-items session (list (car (romacs-agent-queue session)))))
      (should (file-exists-p mark)))))

(ert-deftest romacs-agent-queue-an-unread-store-is-no-empty-one ()
  ;; A corrupt/unreadable `queued.json' signals; a restore meeting it touches
  ;; nothing: the file, and the session's mark, wait for the next load.
  (romacs-agent-test-with-store
    (make-directory (romacs-agent--state-root) t)
    (let* ((id "d1d1d1d1-0000-4000-8000-000000000000")
           (mark (expand-file-name (format "%s.queued" id) (romacs-agent--marks-dir)))
           (first (romacs-agent-test-attach (romacs-agent--make :id id :harness 'claude :state 'running :title "u") t)))
      (romacs-agent-send-later first "kept")
      (should (file-exists-p mark))
      (let ((again (romacs-agent-test-attach (romacs-agent--make :id id :harness 'claude :state 'idle :title "u") t)))
        (cl-letf (((symbol-function 'json-parse-buffer) (lambda (&rest _) (error "disk I/O error"))))
          (should-error (romacs-agent-store-queued id) :type 'romacs-agent-store-unread)
          (romacs-agent--restore-queue again nil))
        (should-not (romacs-agent-queue again))
        (should (equal (mapcar #'car (romacs-agent-store-queued id)) '("kept")))
        (should (file-exists-p mark))))))

(ert-deftest romacs-agent-queue-a-failed-open-is-unread ()
  ;; A stat or read failure on `queued.json' is unread, at startup too.
  (romacs-agent-test-with-store
    (make-directory (romacs-agent--state-root) t)
    (cl-letf (((symbol-function 'file-attributes) (lambda (&rest _) (signal 'file-error '("Input/output error")))))
      (should-error (romacs-agent-store-queued "x") :type 'romacs-agent-store-unread)
      (should (funcall (cdr (assq 'queued romacs-agent-mark-kinds)) (expand-file-name "x" (romacs-agent--state-root)) nil)))))

(ert-deftest romacs-agent-queue-a-stale-mark-goes-at-the-next-restore ()
  ;; A removal that read the store before an earlier delete landed keeps
  ;; the mark; the next restore, finding nothing, takes it away.
  (romacs-agent-test-with-store
    (make-directory (file-name-directory (romacs-agent-store--file)) t)
    (let* ((id "d5d5d5d5-0000-4000-8000-000000000000")
           (mark (expand-file-name (format "%s.queued" id) (romacs-agent--marks-dir)))
           (session (romacs-agent-test-attach (romacs-agent--make :id id :harness 'claude :state 'running :title "s") t)))
      (romacs-agent-send-later session "a")
      (romacs-agent-send-later session "b")
      (let ((a (car (romacs-agent-queue session))) (b (cadr (romacs-agent-queue session))))
        ;; A's delete deferred: B goes while A's row is still there.
        (cl-letf (((symbol-function 'romacs-agent-store-queued-delete) #'ignore))
          (romacs-agent--dequeue session a))
        (romacs-agent--dequeue session b)
        (should (file-exists-p mark))
        ;; A's delete lands.
        (romacs-agent-store-queued-delete id (romacs-agent-item-id a)))
      (should-not (romacs-agent-store-queued id))
      (let ((again (romacs-agent-test-attach (romacs-agent--make :id id :harness 'claude :state 'idle :title "s") t)))
        (romacs-agent--restore-queue again nil))
      (should-not (file-exists-p mark)))))

(ert-deftest romacs-agent-queue-a-mark-stays-while-the-store-keeps-rows ()
  ;; A row left for the next load (its sending unsure) keeps the session's
  ;; mark when the last message in memory goes.
  (romacs-agent-test-with-store
    (make-directory (file-name-directory (romacs-agent-store--file)) t)
    (let* ((id "d2d2d2d2-0000-4000-8000-000000000000")
           (mark (expand-file-name (format "%s.queued" id) (romacs-agent--marks-dir)))
           (session (romacs-agent-test-attach (romacs-agent--make :id id :harness 'claude :state 'running :title "m") t))
           (left (romacs-agent-item "left" :kind 'next :id "left-1" :position 1.0 :kept t)))
      (romacs-agent-store-queued-put id left)
      (romacs-agent-send-later session "mine")
      (romacs-agent--dequeue session (car (romacs-agent-queue session)))
      (should (equal (mapcar #'car (romacs-agent-store-queued id)) '("left")))
      (should (file-exists-p mark)))))

(ert-deftest romacs-agent-queued-prompt-commits-synchronously ()
  ;; SP-01: queued prompts commit synchronously to `DIR/queued.json' without
  ;; SQLite, so exit and warm restart never discard them.
  (let* ((root (make-temp-file "romacs-sync-queue-" t))
         (process-environment (cons (concat "XDG_STATE_HOME=" root) process-environment))
         (romacs-agent-store--db nil)
         (romacs-agent--sessions (make-hash-table :test #'equal))
         (id "d4d4d4d4-0000-4000-8000-000000000000")
         (dir (expand-file-name id (romacs-agent--state-root)))
         (manifest (expand-file-name "manifest.json" dir))
         (journal (expand-file-name "journal.jsonl" dir)))
    (unwind-protect
        (cl-letf (((symbol-function 'sqlite-open) (lambda (&rest _) (error "SQLite must not be opened")))
                  ((symbol-function 'sqlite-select) (lambda (&rest _) (error "SQLite must not be queried"))))
          (make-directory dir t)
          (romacs-agent--write-json manifest
                                    (romacs-mcp--object "id" id "harness" "claude" "provider" "claude"
                                                        "cwd" dir "title" "sync queue"
                                                        "options" (romacs-mcp--object)))
          (write-region "{\"seq\":1,\"in\":{\"prompt\":\"already\",\"romacsRequest\":\"r1\"}}\n" nil journal)
          (let ((session (romacs-agent-get id)))
            (setf (romacs-agent-state session) 'running)
            (cl-letf (((symbol-function 'romacs-agent--open) #'ignore)
                      ((symbol-function 'romacs-agent--dispatch) #'ignore))
              (romacs-agent-send-later session "pending-only-user-prompt"))
            (should (romacs-agent-item-kept (car (romacs-agent-queue session))))
            (should (file-exists-p (expand-file-name "queued.json" dir)))
            (should (equal (mapcar #'romacs-agent-item-text (romacs-agent-store-queued id))
                           '("pending-only-user-prompt")))
            ;; Reloaded, it is still kept.
            (remhash id romacs-agent--sessions)
            (let ((reloaded (romacs-agent-get id)))
              (should (equal (mapcar #'romacs-agent-item-text (romacs-agent-queue reloaded))
                             '("pending-only-user-prompt"))))))
      (ignore-errors (romacs-agent-store--release-owner))
      (delete-directory root t))))

(ert-deftest romacs-agent-queue-migrates-legacy-sqlite-once-without-resurrection ()
  ;; One-time migration from legacy SQLite `queued' table into `DIR/queued.json':
  ;; moves drafts on first open, leaves SQLite untouched, and never resurrects
  ;; them after send or clear.
  (skip-unless (and (fboundp 'sqlite-available-p) (sqlite-available-p)))
  (romacs-agent-test-with-store
    (let* ((id "d5d5d5d5-1111-4000-8000-000000000000")
           (dir (expand-file-name id (romacs-agent--state-root)))
           (qfile (expand-file-name "queued.json" dir))
           (db-file (romacs-agent-store--file)))
      (make-directory dir t)
      (let ((db (sqlite-open db-file)))
        (unwind-protect
            (progn
              (sqlite-execute db "create table queued (session text not null, id text not null, position real not null, item text not null, primary key (session, id))")
              (sqlite-execute db "insert into queued values (?, ?, ?, ?)"
                              (list id "q-2" 2.0 (json-serialize (romacs-mcp--object "text" "second draft" "images" [] "messages" [] "own" :null "user" t))))
              (sqlite-execute db "insert into queued values (?, ?, ?, ?)"
                              (list id "q-1" 1.0 (json-serialize (romacs-mcp--object "text" "first draft" "images" [] "messages" [] "own" :null "user" t)))))
          (sqlite-close db)))
      (should-not (file-exists-p qfile))
      ;; First read moves rows into `DIR/queued.json' in position order.
      (let ((moved (romacs-agent-store-queued id)))
        (should (equal (mapcar #'romacs-agent-item-text moved) '("first draft" "second draft")))
        (should (file-exists-p qfile)))
      ;; Second read never touches SQLite again.
      (cl-letf (((symbol-function 'sqlite-open) (lambda (&rest _) (error "SQLite must not be re-opened")))
                ((symbol-function 'sqlite-select) (lambda (&rest _) (error "SQLite must not be re-queried"))))
        (should (equal (mapcar #'romacs-agent-item-text (romacs-agent-store-queued id))
                       '("first draft" "second draft")))
        ;; Clearing writes empty `[]' to `queued.json' so untouched SQLite rows never resurrect.
        (romacs-agent-store-queued-clear id)
        (should (file-exists-p qfile))
        (should-not (romacs-agent-store-queued id)))
      ;; Legacy SQLite `queued' table was left untouched.
      (let ((db (sqlite-open db-file t)))
        (unwind-protect
            (should (= (caar (sqlite-select db "select count(*) from queued where session = ?" (list id))) 2))
          (sqlite-close db))))))

(ert-deftest romacs-agent-queue-drop-failure-preserves-draft ()
  ;; S5B-02: if durable delete fails during `romacs-agent-queue-drop', the
  ;; drop fails visibly (returns nil) and the draft remains queued in memory
  ;; and on disk.
  (romacs-agent-test-with-store
    (let* ((id "d6d6d6d6-0000-4000-8000-000000000000")
           (dir (expand-file-name id (romacs-agent--state-root)))
           (session (progn (make-directory dir t)
                           (romacs-agent-test-attach
                            (romacs-agent--make :id id :harness 'claude :state 'running :title "drop") t))))
      (romacs-agent-send-later session "keep me" nil nil nil nil t)
      (let ((item (car (romacs-agent-queue session))))
        (should (romacs-agent-queue-own-p item))
        (cl-letf (((symbol-function 'romacs-agent--write-json) (lambda (&rest _) (error "disk full"))))
          (should-not (romacs-agent-queue-drop session item)))
        (should (equal (mapcar #'romacs-agent-item-text (romacs-agent-queue session)) '("keep me")))
        (should (romacs-agent-item-kept (car (romacs-agent-queue session))))
        (should (equal (mapcar #'romacs-agent-item-text (romacs-agent-store-queued id)) '("keep me")))))))

(ert-deftest romacs-agent-queue-malformed-object-is-unread ()
  ;; S5B-06: malformed draft entries like `[{}]' signal `romacs-agent-store-unread'
  ;; instead of fabricating bogus empty drafts.
  (romacs-agent-test-with-store
    (let* ((id "d7d7d7d7-0000-4000-8000-000000000000")
           (dir (expand-file-name id (romacs-agent--state-root)))
           (qfile (expand-file-name "queued.json" dir)))
      (make-directory dir t)
      (dolist (bad '("[{}]"
                     "[{\"id\":\"q1\",\"position\":1.0}]"
                     "[{\"id\":\"q1\",\"position\":\"bad\",\"text\":\"hi\",\"user\":true}]"
                     "[{\"id\":\"q1\",\"position\":1.0,\"text\":\"hi\"}]"))
        (write-region bad nil qfile nil 'silent)
        (should-error (romacs-agent-store-queued id) :type 'romacs-agent-store-unread)))))

(ert-deftest romacs-agent-queue-owner-lock-excludes-second-writer ()
  ;; S5B-01/S5B-04: while another process holds `STATE-ROOT/owner.lock',
  ;; writes fail clearly while reads still work.
  (romacs-agent-test-with-store
    (let* ((root (romacs-agent--state-root))
           (id "d8d8d8d8-0000-4000-8000-000000000000")
           (dir (expand-file-name id root))
           (item (romacs-agent-item "hello" :id "q1" :position 1.0 :kept t)))
      (make-directory dir t)
      (romacs-agent-store-queued-put id item)
      (romacs-agent-store--release-owner)
      (let* ((lock-file (expand-file-name "owner.lock" root))
             (ready (make-temp-file "romacs-lock-ready-"))
             ;; Windows has no fcntl: msvcrt.locking takes a byte-range lock
             ;; that conflicts with the store's File::try_lock.
             (holder (if (eq system-type 'windows-nt)
                         (concat "import msvcrt, sys, time\n"
                                 "f = open(sys.argv[1], 'a+b')\nf.seek(0)\n"
                                 "msvcrt.locking(f.fileno(), msvcrt.LK_NBLCK, 1)\n"
                                 "open(sys.argv[2], 'w').write('ok')\ntime.sleep(30)\n")
                       "import fcntl, sys, time\nf = open(sys.argv[1], 'a+')\nfcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)\nopen(sys.argv[2], 'w').write('ok')\ntime.sleep(30)\n"))
             (proc (start-process "lock-holder" nil "python3" "-c" holder lock-file ready)))
        (unwind-protect
            (progn
              (let ((deadline (+ (float-time) 5.0)))
                (while (and (< (float-time) deadline)
                            (not (equal (ignore-errors (with-temp-buffer (insert-file-contents ready) (buffer-string))) "ok")))
                  (sleep-for 0.02)))
              ;; Reads still work while another process holds owner.lock.
              (should (equal (mapcar #'romacs-agent-item-text (romacs-agent-store-queued id)) '("hello")))
              ;; Writes fail with a clear owner-lock error.
              (let ((result nil))
                (romacs-agent-store-queued-put id (romacs-agent-item "second" :id "q2" :position 2.0)
                                               (lambda (r) (setq result r)))
                (should (eq (car result) 'error))
                (should (string-match-p "owner\\.lock" (error-message-string (cadr result)))))
              ;; Service start also refuses cleanly while another process holds owner.lock.
              (require 'romacs-agent-service)
              (let ((err (should-error (romacs-agent-service-start))))
                (should (string-match-p "owner\\.lock" (error-message-string err)))))
          (when (process-live-p proc) (kill-process proc))
          (ignore-errors (delete-file ready)))
        ;; After holder exits/SIGKILLs, lock is automatically freed by the OS and writes resume.
        (let ((deadline (+ (float-time) 5.0)))
          (while (and (< (float-time) deadline) (process-live-p proc)) (sleep-for 0.02)))
        (should (equal (romacs-agent-store-queued-put id (romacs-agent-item "after-kill" :id "q2" :position 2.0)) '(ok t)))
        (should (equal (mapcar #'romacs-agent-item-text (romacs-agent-store-queued id)) '("hello" "after-kill")))))))

(ert-deftest romacs-agent-queue-submit-refuses-when-keep-fails ()
  ;; S5B-07: submitting a user draft when durable keep fails (e.g. non-owner)
  ;; refuses with owner-unavailable and leaves nothing unkept in memory.
  (romacs-agent-test-with-store
    (let* ((root (romacs-agent--state-root))
           (id "d9d9d9d9-0000-4000-8000-000000000000")
           (dir (expand-file-name id root))
           (romacs-agent--sessions (make-hash-table :test #'equal))
           (romacs-agent--submit-drafts (make-hash-table :test #'equal))
           (session (progn (make-directory dir t)
                           (romacs-agent-test-attach
                            (romacs-agent--make :id id :harness 'claude :state 'running :title "s5b07" :dir dir) t)))
           (answer nil))
      (puthash id session romacs-agent--sessions)
      (cl-letf (((symbol-function 'romacs-agent-store--ensure-owner) (lambda () nil)))
        (romacs-agent-submit id (list :draft-id "aaaaaaaa-2222-4222-8222-000000000001" :kind 'queue :text "blocked")
                             (lambda (v) (setq answer v)))
        (let ((end (+ (float-time) 5.0)))
          (while (and (not answer) (< (float-time) end)) (accept-process-output nil 0.01))))
      (should (eq (plist-get answer :status) 'refused))
      (should (eq (plist-get answer :reason) 'owner-unavailable))
      (should (string-match-p "owner\\.lock" (plist-get answer :message)))
      (should-not (romacs-agent-queue session))
      (should-not (romacs-agent-store-queued id)))))

(ert-deftest romacs-agent-a-message-brings-a-settled-session-back ()
  ;; The user's message, or another session's, makes a settled session
  ;; active again; Romacs's own prompt leaves it settled.
  (let (sent)
   (romacs-agent-queue-tests--writing sent
    (let ((session (romacs-agent-test-attach
                    (romacs-agent--make :id "77777777-6666-4777-8888-999999999999" :harness 'claude :state 'running)
                    t)))
      (romacs-agent-settle session)
      (romacs-agent--admit session (romacs-agent-item "own" :own "renew-note" :kind 'next))
      (should (romacs-agent-settled-p session))
      (romacs-agent-send-later session "from the user" nil nil nil nil t)
      (should-not (romacs-agent-settled-p session))
      (romacs-agent-settle session)
      (romacs-agent-send-later session "from a child" nil nil #'always '((:from "child")))
      (should-not (romacs-agent-settled-p session))))))

;; romacs#313: a session stopped here with messages waiting resumes for
;; them, as its attachment ends and as a restore brings them back; one
;; ended otherwise is not resumed (its chat says they wait).

(defmacro romacs-agent-queue-tests--resuming (resumed &rest body)
  "BODY with each session the resume rule resumes pushed onto RESUMED."
  (declare (indent 1))
  `(let ((romacs-agent--resume-function (lambda (session) (push session ,resumed))))
     (cl-letf (((symbol-function 'romacs-agent-relay-detached) #'ignore)
               ((symbol-function 'romacs-agent--held-host) #'ignore))
       ,@body)))

(ert-deftest romacs-agent-a-stopped-session-resumes-for-its-queue-as-it-detaches ()
  (let ((session (romacs-agent-test-attach
                  (romacs-agent--make :id "b4b4b4b4-0000-4000-8000-000000000000" :harness 'claude
                                      :state 'running :title "s" :dir (make-temp-file "s-" t))
                  t))
        (resumed nil))
    (unwind-protect
        (romacs-agent-queue-tests--resuming resumed
          (romacs-agent--set-stopped session t)
          (romacs-agent--connection-closed session)
          ;; Nothing waits: no resume.
          (should-not resumed)
          (romacs-agent-test-attach session t)
          (romacs-agent--enqueue session (romacs-agent-item "after" :kind 'next))
          (romacs-agent--connection-closed session)
          (should (equal resumed (list session)))
          ;; Not stopped, ended: never resumed by a message.
          (setq resumed nil)
          (romacs-agent--set-stopped session nil)
          (romacs-agent-test-attach session t)
          (romacs-agent--raise session '(:type exit :status 0 :seq 4))
          (romacs-agent--connection-closed session)
          (should-not resumed))
      (delete-directory (romacs-agent-dir session) t))))

(ert-deftest romacs-agent-a-restore-resumes-a-stopped-session-for-its-kept-queue ()
  ;; Kept across a restart, which lost the resume its stop promised them.
  (romacs-agent-test-with-store
    (make-directory (file-name-directory (romacs-agent-store--file)) t)
    (let* ((id "b5b5b5b5-0000-4000-8000-000000000000")
           (dir (make-temp-file "s-" t))
           (session (romacs-agent-test-attach
                     (romacs-agent--make :id id :harness 'claude :state 'running :title "s" :dir dir)
                     t))
           (resumed nil) (later nil))
      (unwind-protect
          (progn
            (romacs-agent-send-later session "kept")
            (should (romacs-agent-store-queued id))
            (dolist (stopped '(t nil))
              (let ((again (romacs-agent--make :id id :harness 'claude :state 'ended :title "s" :dir dir))
                    (romacs-agent--sessions (make-hash-table :test #'equal)))
                (puthash id again romacs-agent--sessions)
                (romacs-agent--set-stopped again stopped)
                (romacs-agent-queue-tests--resuming resumed
                  (cl-letf (((symbol-function 'run-at-time)
                             (lambda (_time _repeat function &rest args) (push (cons function args) later))))
                    (romacs-agent--restore-queue again nil))
                  (should (equal (mapcar #'car (romacs-agent-queue again)) '("kept")))
                  (dolist (call later) (apply (car call) (cdr call)))
                  (setq later nil)
                  (should (equal resumed (and stopped (list again))))
                  (setq resumed nil)))))
        (delete-directory dir t)))))

(ert-deftest romacs-agent-a-wake-goes-into-a-parked-turn ()
  ;; A turn parked on background workers takes a waiting message, and a
  ;; delegated task's result: such a turn (Antigravity's) ends only once its
  ;; workers do, or a message comes, so its parent's wake would wait as
  ;; long as a build runs.
  (let ((session (romacs-agent--make :id "queue-parked" :harness 'agy)))
    (cl-letf (((symbol-function 'romacs-agent--per-turn-p) #'ignore)
              ((symbol-function 'romacs-agent--turn-under-way-p) (lambda (_) t))
              ((symbol-function 'romacs-agent--background-waiting-p) (lambda (_) t))
              ((symbol-function 'romacs-agent--steerable-p) (lambda (_) t))
              ((symbol-function 'romacs-agent--cwd-gone-p) #'ignore))
      (should (romacs-agent--goes-p session (romacs-agent-item "Build watch ended" :kind 'next)))
      (should (romacs-agent--goes-p session (romacs-agent-item "A done" :kind 'next
                                                               :messages '((:id "m" :wake (:state "sent"))))))
      ;; Not parked, under way: a result waits for the turn's end.
      (cl-letf (((symbol-function 'romacs-agent--background-waiting-p) #'ignore))
        (should-not (romacs-agent--goes-p session (romacs-agent-item "A done" :kind 'next
                                                                     :messages '((:id "m" :wake (:state "sent"))))))))))

(provide 'romacs-agent-queue-tests)
;;; romacs-agent-queue-tests.el ends here
