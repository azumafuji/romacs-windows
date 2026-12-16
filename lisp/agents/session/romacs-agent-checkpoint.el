;;; romacs-agent-checkpoint.el --- Fold cooperative renewal evidence -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Recover the right to continue only from a matching request, accepted
;; steer and successful completion in the same native turn.

;;; Code:

(require 'romacs-agent-journal)

(defun romacs-agent-checkpoint--write (intent event)
  "Match checkpoint EVENT to INTENT, including the marker in the steer."
  (let* ((params (plist-get event :params))
         (items (and (hash-table-p params) (gethash "input" params)))
         (item (and (vectorp items) (= 1 (length items)) (aref items 0))))
    (when (and (hash-table-p item)
               (equal (gethash "threadId" params) (plist-get intent :source))
               (equal (gethash "expectedTurnId" params) (plist-get intent :turn))
               (string-suffix-p (plist-get intent :marker) (or (gethash "text" item) "")))
      (cons :id (cons (plist-get event :id) intent)))))

(defun romacs-agent-checkpoint--reply (intent event)
  "Acknowledge INTENT only on the matching steer reply EVENT."
  (cond ((eq (plist-get event :direction) 'in)
         (romacs-agent-checkpoint--write intent event))
        ((not (equal (plist-get intent :id) (plist-get event :id))) intent)
        ((and (not (plist-get event :error)) (hash-table-p (plist-get event :result))
              (equal (gethash "turnId" (plist-get event :result)) (plist-get intent :turn)))
         (cons :ack (cons t intent)))))

(defun romacs-agent-checkpoint--finished (intent event)
  "Return the checkpoint marker if EVENT completed INTENT with work left."
  (let ((text (plist-get event :text)) (marker (plist-get intent :marker)))
    (and (plist-get intent :ack) (not (plist-get event :error))
         (equal (plist-get event :native-turn) (plist-get intent :turn))
         (stringp text) (string-suffix-p marker (string-trim-right text)) marker)))

(defun romacs-agent-checkpoint--uncertain-p (event)
  "Whether EVENT invalidates a checkpoint's permission to continue."
  (or (and (eq (plist-get event :type) 'handshake)
           (plist-member (plist-get event :state) :renew-block))
      (and (eq (plist-get event :purpose) 'stage)
           (eq (plist-get event :direction) 'out)
           (equal (plist-get event :method) "thread/goal/get")
           (let ((result (plist-get event :result)))
             (or (not (hash-table-p result))
                 (romacs-agent--value (gethash "goal" result :missing)))))))

(defun romacs-agent-checkpoint-fold (session event)
  "Derive SESSION's continuation from journal EVENT, including during replay."
  (let* ((state (romacs-agent-driver-state session))
         (intent (plist-get state :checkpoint))
         (updates
          (pcase (plist-get event :type)
            ('checkpoint
             (when (and (equal (plist-get event :source) (romacs-agent-harness-session session))
                        (equal (plist-get event :run) (plist-get state :run))
                        (equal (plist-get event :turn) (plist-get state :turn)))
               (list :checkpoint event :checkpoint-attempt (plist-get event :turn))))
            ((or 'maintenance 'handshake)
             (cond
              ((and (or intent (plist-get state :checkpoint-ready))
                    (romacs-agent-checkpoint--uncertain-p event))
               (list :renew-continuation nil :checkpoint (and intent (plist-put (copy-sequence intent) :continue nil))))
              ((and intent (eq (plist-get event :purpose) 'checkpoint))
                (list :checkpoint (romacs-agent-checkpoint--reply intent event)))))
            ('done
             (when intent
               (let ((marker (romacs-agent-checkpoint--finished intent event)))
                 (list :checkpoint nil :checkpoint-ready marker
                       :renew-continuation (and marker (plist-get intent :continue))))))
            ((or 'exit 'run) (and intent '(:checkpoint nil)))
            ((or 'rolled-back 'input 'settled)
             (when (plist-get state :checkpoint-ready)
               '(:checkpoint-ready nil :renew-continuation nil))))))
    (when updates (romacs-agent--apply-driver-state session updates))))

(provide 'romacs-agent-checkpoint)
;;; romacs-agent-checkpoint.el ends here
