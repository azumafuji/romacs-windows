;;; romacs-agent-codex-title.el --- Name a new Codex thread -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; The Codex driver requests a title during the first turn and keeps
;; the prompt as the title if the sample fails.

;;; Code:

(require 'romacs-agent-driver)
(require 'romacs-agent-attach)

(defcustom romacs-agent-codex-auto-title t
  "Ask Codex to name new, automatically titled threads.
This uses one extra model sample in the first turn.  If sampling is
unavailable, the first prompt remains the title."
  :type 'boolean :group 'romacs-agent)

(defun romacs-agent--codex-title-state (phase)
  "Record naming PHASE in the driver, advanced by journal echoes."
  (list (list :type 'handshake :state (list :naming phase))))

(defun romacs-agent--codex-title-caught-up (session)
  "Recover SESSION's name if its notification fell outside the host ring."
  (when-let* (((eq (romacs-agent-harness session) 'codex))
              ((romacs-agent--live-p session))
              (thread (plist-get (romacs-agent-driver-state session) :thread)))
    ;; A finished turn may have left the ring with the echo of our request.
    (when (member (romacs-agent-driver-rpc-method (romacs-agent-startup-pending session))
                  '("thread/sample" "thread/name/set"))
      (romacs-agent--apply-driver-state session '(:naming nil))
      (setf (romacs-agent-startup-pending session) nil))
    (when (memq (romacs-agent-title-auto session) '(t prompt))
      (romacs-agent--line
       session (romacs-agent-driver-rpc-request
                "thread/read" (romacs-agent-request-id session)
                (romacs-mcp--object "threadId" thread "includeTurns" :false))))))

(add-hook 'romacs-agent-caught-up-functions #'romacs-agent--codex-title-caught-up)

(defun romacs-agent--codex-title-next (session state)
  "Return the next naming request for SESSION from STATE, if still wanted."
  (when (and romacs-agent-codex-auto-title (memq (romacs-agent-title-auto session) '(t prompt)))
    (let ((thread (plist-get state :thread)))
      (pcase (plist-get state :naming)
        (`(sample ,turn)
         (when (and (stringp turn) (zerop (romacs-agent-turns session)) (equal turn (plist-get state :turn)))
           (romacs-agent-driver-rpc-request
            "thread/sample" (romacs-agent-request-id session)
            (romacs-mcp--object
             "threadId" thread "expectedTurnId" turn "allowInProgressTurn" t
             "effort" "low" "disableMcp" t
             "prompt" "Give this conversation a concise title describing the user's task in their language. Return only the title, one line, at most 60 characters, without quotes or Markdown."))))
        (`(set ,name)
         (romacs-agent-driver-rpc-request
          "thread/name/set" (romacs-agent-request-id session)
          (romacs-mcp--object "threadId" thread "name" name)))))))

(defun romacs-agent--codex-title-answer (state id result error)
  "Accept a single-line title for the pending sample ID in STATE.
A failed RESULT or ERROR leaves the turn and its prompt title alone."
  (pcase (plist-get state :naming)
    (`(pending ,request ,turn)
     (when (equal request id)
       (let* ((text (and (not error) (hash-table-p result)
                         (equal turn (gethash "sourceTurnId" result)) (gethash "text" result)))
              (name (and (stringp text) (string-trim text))))
         (romacs-agent--codex-title-state
          (and name (not (string-empty-p name)) (<= (length name) 60)
               (not (string-match-p "[[:cntrl:]]" name)) (list 'set name))))))))

(defun romacs-agent--codex-title-events (params)
  "Decode a thread start or name update from PARAMS."
  (let* ((thread (romacs-agent--value (gethash "thread" params)))
         (name (or (romacs-agent--value (gethash "threadName" params))
                   (and (hash-table-p thread) (romacs-agent--value (gethash "name" thread))))))
    (and (stringp name) (list (list :type 'title :title name)))))

(provide 'romacs-agent-codex-title)
;;; romacs-agent-codex-title.el ends here
