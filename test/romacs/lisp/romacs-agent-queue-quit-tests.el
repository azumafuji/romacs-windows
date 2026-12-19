;;; romacs-agent-queue-quit-tests.el --- C-g as a queued turn is written -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;; romacs#409: a quit as a turn's queued messages are written.  Once the
;; transport has taken the line, its messages are written, never sent
;; again; before that, nothing is lost or left held, and the next
;; dispatch sends them once.

(require 'ert)
(require 'cl-lib)
(require 'romacs-mcp)

;; Loading romacs-agent installs romacs-agent-tools: the endpoint's
;; registrations are left as they were.
(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent))
(require 'romacs-agent-test-attached)

(advice-add 'romacs-agent--check-companions :override #'ignore)

(defun romacs-agent-queue-quit-tests--session (id)
  "An attached idle session ID with three messages from its parent
waiting for a turn, which go in one turn: m-1, m-2 and m-3."
  (let ((session (romacs-agent-test-attach
                  (romacs-agent--make :id id :harness 'claude :state 'running) t)))
    (dolist (m '("m-1" "m-2" "m-3"))
      (romacs-agent-send-later session (concat "text " m) nil nil #'always
                               (list (romacs-agent-make-message m "parent" '(:session "p")))))
    (setf (romacs-agent-state session) 'idle)
    session))

(defmacro romacs-agent-queue-quit-tests--writing (sent line &rest body)
  "BODY with each line written pushed onto SENT, then LINE called, a
function of no arguments: what happens once the transport took it."
  (declare (indent 2))
  `(cl-letf (((symbol-function 'romacs-agent--line)
              (lambda (_ object &optional _journal) (push object ,sent) (funcall ,line)))
             ((symbol-function 'romacs-agent--fold-now) #'ignore))
     ,@body))

(defun romacs-agent-queue-quit-tests--dispatch (session)
  "Dispatch SESSION: `quit' when a quit went on through it, else `none'."
  (condition-case nil (progn (romacs-agent--dispatch session) 'none) (quit 'quit)))

(defun romacs-agent-queue-quit-tests--content (object)
  "The text of a written line OBJECT."
  (gethash "content" (gethash "message" object)))

(defun romacs-agent-queue-quit-tests--written-once (session sent)
  "SESSION's joined turn went in SENT once, and nothing waits to go again."
  (should (= (length sent) 1))
  (should (string-match-p "text m-1[^z-a]*text m-2[^z-a]*text m-3"
                          (romacs-agent-queue-quit-tests--content (car sent))))
  (should-not (romacs-agent-queue session))
  (should (= (romacs-agent-queue-length session) 0))
  ;; Its turn over, the next dispatch has nothing to send.
  (setf (romacs-agent-state session) 'idle)
  (let ((more nil))
    (romacs-agent-queue-quit-tests--writing more #'ignore
      (romacs-agent--dispatch session))
    (should-not more)))

(ert-deftest romacs-agent-queue-quit-as-the-line-goes-sends-no-turn-twice ()
  ;; C-g within the write, the transport having taken the line: its
  ;; messages may have gone, so they are written, never resent.
  (let ((session (romacs-agent-queue-quit-tests--session "40940940-0001-4000-8000-000000000001"))
        (sent nil))
    (romacs-agent-queue-quit-tests--writing sent (lambda () (signal 'quit nil))
      (should (eq (romacs-agent-queue-quit-tests--dispatch session) 'quit)))
    (romacs-agent-queue-quit-tests--written-once session sent)))

(ert-deftest romacs-agent-queue-quit-choosing-the-turn-holds-nothing ()
  ;; S15: C-g once the head is marked sending, while a follower is
  ;; validated: nothing was written, nothing stays held, and the next
  ;; dispatch sends the turn once.
  (let* ((session (romacs-agent-queue-quit-tests--session "40940940-0003-4000-8000-000000000003"))
         (second (nth 1 (romacs-agent-queue session)))
         (quitted nil) (sent nil))
    (setf (romacs-agent-item-valid second)
          (lambda ()
            (unless quitted
              (setq quitted (romacs-agent-item-held (car (romacs-agent-queue session))))
              (signal 'quit nil))
            t))
    (romacs-agent-queue-quit-tests--writing sent #'ignore
      (should (eq (romacs-agent-queue-quit-tests--dispatch session) 'quit))
      (should (eq quitted 'sending))
      (should-not sent)
      (should (equal (mapcar #'romacs-agent-item-text (romacs-agent-queue session))
                     '("text m-1" "text m-2" "text m-3")))
      (should-not (cl-some #'romacs-agent-item-held (romacs-agent-queue session)))
      (should (= (romacs-agent-queue-length session) 3))
      (romacs-agent--dispatch session))
    (romacs-agent-queue-quit-tests--written-once session sent)))

(ert-deftest romacs-agent-queue-quit-marking-the-turn-holds-nothing ()
  ;; S15: C-g once every message of the turn is marked sending, before
  ;; its line is written: each is its user's again, and goes once.
  (let ((session (romacs-agent-queue-quit-tests--session "40940940-0004-4000-8000-000000000004"))
        (joined (symbol-function 'romacs-agent--joined))
        (marked nil) (sent nil))
    (romacs-agent-queue-quit-tests--writing sent #'ignore
      (cl-letf (((symbol-function 'romacs-agent--joined)
                 (lambda (parts)
                   (unless marked
                     (setq marked (mapcar #'romacs-agent-item-held parts))
                     (signal 'quit nil))
                   (funcall joined parts))))
        (should (eq (romacs-agent-queue-quit-tests--dispatch session) 'quit))
        (should (equal marked '(sending sending sending)))
        (should-not sent)
        (should (= (length (romacs-agent-queue session)) 3))
        (should-not (cl-some #'romacs-agent-item-held (romacs-agent-queue session)))
        (should (= (romacs-agent-queue-length session) 3))
        (romacs-agent--dispatch session)))
    (romacs-agent-queue-quit-tests--written-once session sent)))

(provide 'romacs-agent-queue-quit-tests)
;;; romacs-agent-queue-quit-tests.el ends here
