;;; romacs-agent-task-status-tests.el --- A task's status names what it waits on -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
(require 'ert)
(require 'cl-lib)
(require 'romacs-mcp)

;; Loading romacs-agent installs romacs-agent-tools: the endpoint's
;; registrations are left as they were.
(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent)
  (require 'romacs-agent-tools)
  (require 'romacs-agent-ui))

(defmacro romacs-agent-task-status-tests--with (&rest body)
  "BODY with `child', an idle task of `lead' whose one turn ended well, in
a private directory, and `surfaces', a function of no arguments: what
its status reads on every surface, (STATUS TASK ROW KEY CARD), its
romacs_task_status record TASK, its romacs_task_list ROW, its state
KEY on the board and its row's on its parent's CARD."
  (declare (indent 0))
  `(let* ((root (make-temp-file "romacs-task-status-" t))
          (romacs-agent--sessions (make-hash-table :test #'equal))
          (romacs-agent--children (make-hash-table :test #'equal))
          (romacs-agent-watch--watches (make-hash-table :test #'equal))
          (romacs-agent-tools--resumes (make-hash-table :test #'eq :weakness 'key))
          (lead (romacs-agent--make :id "lead" :harness 'claude :state 'idle :dir root))
          (child (romacs-agent--make :id "child" :harness 'claude :provider "claude" :state 'idle :title "lane"
                                     :turns 1 :done-seq 3 :reply "done" :dir (expand-file-name "child" root)
                                     :options '(:parent "lead")))
          (surfaces (lambda ()
                      (romacs-agent--summary-stale "child")
                      (let ((summary (romacs-agent-summary-held child)))
                        (list (romacs-agent-tools--status summary) (romacs-agent-tools--task summary)
                              (romacs-agent-tools--row summary) (romacs-agent-summary-state-key summary)
                              (plist-get (romacs-agent-ui--child-row child) :key))))))
     (make-directory (romacs-agent-dir child))
     (dolist (s (list lead child)) (puthash (romacs-agent-id s) s romacs-agent--sessions))
     (romacs-agent--index child)
     (cl-letf (((symbol-function 'romacs-agent--marks-dir) (lambda () (expand-file-name "marks" root))))
       (unwind-protect (progn ,@body) (delete-directory root t)))))

(defun romacs-agent-task-status-tests--end (session event room)
  "SESSION's turn ends with EVENT, its account's ROOM then, as a live end
completes it (`romacs-agent--completed-turn'), its parent not told."
  (cl-letf (((symbol-function 'romacs-agent--note-end) #'ignore))
    (romacs-agent--apply-completed-turn
     session (romacs-agent--completed-turn
              (list :turns (romacs-agent-turns session) :provider (romacs-agent-provider session)
                    :limited (romacs-agent-limited session))
              event room))))

(ert-deftest romacs-agent-task-status-nothing-left-is-completed ()
  (romacs-agent-task-status-tests--with
    (pcase-let ((`(,status ,task ,row ,key ,card) (funcall surfaces)))
      (should (equal status "completed"))
      (should (equal (gethash "status" task) "completed"))
      (should (eq (gethash "waitingOn" task) :null))
      (should (eq (gethash "limit" task) :null))
      (should (equal (gethash "status" row) "completed"))
      (should (eq key 'completed))
      ;; Its completion went to its parent: no news on the parent's card.
      (should (eq card 'idle)))))

(ert-deftest romacs-agent-task-status-a-watch-is-waited-on ()
  ;; Its turn ended on a job it watches, and a file's section: not done.
  (romacs-agent-task-status-tests--with
    (puthash "child" (list (list :unit "romacs-dev-check-1.service") (list :file "/q/queue.org" :section "To decide")
                           (list :interval "overseer" :every 60))
             romacs-agent-watch--watches)
    (pcase-let ((`(,status ,task ,row ,key ,card) (funcall surfaces)))
      (should (equal status "waiting"))
      (should (equal (gethash "status" task) "waiting"))
      (should (equal (gethash "units" (gethash "waitingOn" task)) ["romacs-dev-check-1.service"]))
      (should (equal (gethash "files" (gethash "waitingOn" task)) ["/q/queue.org"]))
      (should-not (gethash "queuedMessages" (gethash "waitingOn" task)))
      ;; Its end wakes its parent when the job ends: no one waits on it now.
      (should (eq (gethash "next" task) :null))
      (should (equal (gethash "status" row) "waiting"))
      (should (eq key 'watching))
      (should (eq card 'watching)))
    ;; A file alone is waited on too.
    (puthash "child" (list (list :file "/q/queue.org")) romacs-agent-watch--watches)
    (pcase-let ((`(,status ,task ,_ ,key ,_) (funcall surfaces)))
      (should (equal status "waiting"))
      (should-not (gethash "units" (gethash "waitingOn" task)))
      (should (eq key 'watching)))
    ;; Stopped by its user, its watches are over.
    (write-region "" nil (expand-file-name "stopped" (romacs-agent-dir child)) nil 'silent)
    (should (equal (car (funcall surfaces)) "completed"))))

(ert-deftest romacs-agent-task-status-queued-messages-are-waited-on ()
  ;; Idle with messages queued: they go by themselves, so a caller ends
  ;; its turn, and a wait waits on.
  (romacs-agent-task-status-tests--with
    (setf (romacs-agent-queue-length child) 2)
    (pcase-let ((`(,status ,task ,row ,_ ,_) (funcall surfaces)))
      (should (equal status "waiting"))
      (should (equal (gethash "queuedMessages" (gethash "waitingOn" task)) 2))
      (should (string-match-p "end your turn" (gethash "next" task)))
      (should (equal (gethash "status" row) "waiting"))
      (should (romacs-agent-tools--goes-by-itself-p (romacs-agent-summary-held child) status)))
    ;; Its queue runs before a watch of its fires: it goes by itself still.
    (puthash "child" (list (list :file "/q/queue.org")) romacs-agent-watch--watches)
    (pcase-let ((`(,status ,task ,_ ,_ ,_) (funcall surfaces)))
      (should (equal (gethash "files" (gethash "waitingOn" task)) ["/q/queue.org"]))
      (should (romacs-agent-tools--goes-by-itself-p (romacs-agent-summary-held child) status)))
    ;; Running, they wait behind its turn: running still.
    (setf (romacs-agent-state child) 'running)
    (should (equal (car (funcall surfaces)) "running"))))

(ert-deftest romacs-agent-task-status-a-queued-edit-needs-its-user ()
  (romacs-agent-task-status-tests--with
    (let ((item (romacs-agent-item "waiting" :user t :kind 'next)))
      (setf (romacs-agent-options child) '(:parent "lead" :wake "all"))
      (romacs-agent--enqueue child item)
      (romacs-agent-queue-hold child item t)
      (pcase-let ((`(,status ,task ,_ ,_ ,_) (funcall surfaces)))
        (should (equal status "waiting"))
        (should (equal (gethash "user" (gethash "waitingOn" task)) "queue-edit"))
        (let ((ack (car (funcall (cadr (romacs-agent-tools--wait child 600000 (float-time)))))))
          (should (equal (gethash "user" (gethash "waitingOn" ack)) "queue-edit")))
        (should (eq (gethash "next" task) :null))
        (should (romacs-agent-tools--all-pending-p lead)))
      (setf (romacs-agent-state child) 'running)
      (should (equal (car (funcall surfaces)) "running"))
      (setf (romacs-agent-state child) 'idle)
      (cl-letf (((symbol-function 'romacs-agent--dispatch-soon) #'ignore))
        (romacs-agent-queue-hold child item nil))
      (should (string-match-p "end your turn" (gethash "next" (nth 1 (funcall surfaces))))))))

(ert-deftest romacs-agent-task-status-a-watch-alone-holds-no-wake ()
  ;; Its turn over, a task waiting on its watches alone is not at work: an
  ;; "all" sibling's end goes, and its parent's own task is completed.
  (romacs-agent-task-status-tests--with
    (setf (romacs-agent-options child) '(:parent "lead" :wake "all") (romacs-agent-turns lead) 1)
    (puthash "child" (list (list :unit "romacs-dev-check-1.service")) romacs-agent-watch--watches)
    (cl-flet ((lead-status () (romacs-agent--summary-stale "child")
                (romacs-agent-ui--summarize-children lead)
                (romacs-agent-tools--status (romacs-agent-summary-held lead))))
      (should (equal (car (funcall surfaces)) "waiting"))
      (should-not (romacs-agent-tools--all-pending-p lead))
      (should (equal (lead-status) "completed"))
      ;; A message queued for it runs a turn: that holds them.
      (setf (romacs-agent-queue-length child) 1)
      (should (equal (car (funcall surfaces)) "waiting"))
      (should (romacs-agent-tools--all-pending-p lead))
      (should (equal (lead-status) "running"))))
  ;; At an approval, whatever names its kind, it is at work.
  (let ((asking (romacs-agent-summary--make :id "a" :state 'waiting-approval :turns 1)))
    (should (equal (romacs-agent-tools--status asking) "waiting"))
    (should (romacs-agent-tools--at-work-p asking))
    (should-not (romacs-agent-tools--goes-by-itself-p asking "waiting"))
    (should (equal (gethash "user" (romacs-agent-tools--waiting-on asking "waiting")) "approval"))))

(ert-deftest romacs-agent-task-status-a-limit-stop-is-limited ()
  ;; A turn ended at its account's usage limit, as its end's event says it.
  (romacs-agent-task-status-tests--with
    (romacs-agent-task-status-tests--end child '(:type done :seq 4 :limit t :error t :text "You've hit your limit")
                                         '(:window "5h" :resets 1765432100))
    (puthash child (cons 1765432160 nil) romacs-agent-tools--resumes)
    (pcase-let ((`(,status ,task ,row ,key ,card) (funcall surfaces)))
      (should (equal status "limited"))
      (should (equal (gethash "status" task) "limited"))
      (should (equal (gethash "resets" (gethash "limit" task)) 1765432100))
      (should (equal (gethash "resumesAt" (gethash "limit" task)) 1765432160))
      (should (eq (gethash "waitingOn" task) :null))
      (should (equal (gethash "status" row) "limited"))
      (should (eq key 'limited))
      (should (eq card 'limited))
      (should (eq (romacs-agent-ui--chip-kind key) 'limited)))
    ;; Running again, on another account, it is no longer limited.
    (setf (romacs-agent-state child) 'running)
    (pcase-let ((`(,status ,_ ,_ ,key ,_) (funcall surfaces)))
      (should (equal status "running"))
      (should-not (eq key 'limited)))
    ;; And its next end, well, completes it.
    (romacs-agent-task-status-tests--end child '(:type done :seq 6 :text "done") nil)
    (should (equal (car (funcall surfaces)) "completed"))
    ;; Cancelled at its limit, it is cancelled.
    (romacs-agent-task-status-tests--end child '(:type done :seq 8 :limit t :error t :text "limit") nil)
    (setf (romacs-agent-cancelled child) t)
    (pcase-let ((`(,status ,_ ,_ ,key ,_) (funcall surfaces)))
      (should (equal status "cancelled"))
      (should-not (eq key 'limited)))))

;; What a review of them found.

(ert-deftest romacs-agent-task-status-a-limit-and-a-queue-mark-every-view ()
  ;; A worker row at its limit, or with messages queued, has its mark in
  ;; the Threads chooser; the watch and limit marks have their faces.
  (dolist (key '(limited queued))
    (should (string-match-p "lane" (romacs-agent-menu--thread-line (list :key key :title "lane" :id "child")))))
  (dolist (role '(watching limited))
    (let ((face (get-text-property 0 'face (romacs-agent-glyph-styled role))))
      (should (facep face))
      (should (face-attribute face :inherit)))))

(ert-deftest romacs-agent-task-status-workers-outrank-a-watch ()
  ;; A coordinator watching a file while its worker runs is at work: an
  ;; "all" wake its own parent waits on holds.
  (romacs-agent-task-status-tests--with
    (setf (romacs-agent-turns lead) 1 (romacs-agent-state child) 'running)
    (puthash "lead" (list (list :file "/q/queue.org")) romacs-agent-watch--watches)
    (romacs-agent--summary-stale "child")
    (romacs-agent-ui--summarize-children lead)
    (let ((summary (romacs-agent-summary-held lead)))
      (should (equal (romacs-agent-tools--status summary) "running"))
      (should (romacs-agent-tools--at-work-p summary)))))

(ert-deftest romacs-agent-task-status-a-wait-on-a-watcher-gets-its-result ()
  ;; Its turn ended well, a watch left armed: a wait answers its result.
  (romacs-agent-task-status-tests--with
    (puthash "child" (list (list :unit "romacs-dev-check-1.service")) romacs-agent-watch--watches)
    (push '(3 "done" nil) (romacs-agent-ends child))
    (let* ((romacs-mcp-deferred-finish-function nil)
           (ack (car (funcall (cadr (romacs-agent-tools--wait child 600000 (float-time)))))))
      (funcall romacs-mcp-deferred-finish-function t)
      (should (equal (gethash "status" ack) "waiting"))
      (should (equal (gethash "result" ack) "done")))))

(ert-deftest romacs-agent-task-status-the-board-and-the-tools-agree ()
  (romacs-agent-task-status-tests--with
    ;; Messages queued alone: waiting, on the board too.
    (setf (romacs-agent-queue-length child) 1)
    (pcase-let ((`(,status ,_ ,_ ,key ,card) (funcall surfaces)))
      (should (equal status "waiting"))
      (should (eq key 'queued))
      (should (eq card 'queued)))
    (setf (romacs-agent-queue-length child) 0)
    ;; Its turn failed, a file still watched: failed on both.
    (puthash "child" (list (list :file "/q/queue.org")) romacs-agent-watch--watches)
    (setf (romacs-agent-failed child) t)
    (pcase-let ((`(,status ,_ ,_ ,key ,_) (funcall surfaces)))
      (should (equal status "failed"))
      (should (eq key 'failed)))
    (setf (romacs-agent-seen-seq child) 3)
    (should-not (eq (nth 3 (funcall surfaces)) 'watching))
    (remhash "child" romacs-agent-watch--watches)
    ;; Settled at its limit: limited on neither.
    (romacs-agent-task-status-tests--end child '(:type done :seq 4 :limit t :error t :text "limit") nil)
    (should (equal (car (funcall surfaces)) "limited"))
    (setf (romacs-agent-settled-seq child) 4)
    (pcase-let ((`(,status ,_ ,_ ,key ,_) (funcall surfaces)))
      (should-not (equal status "limited"))
      (should-not (eq key 'limited)))))

(provide 'romacs-agent-task-status-tests)
;;; romacs-agent-task-status-tests.el ends here
