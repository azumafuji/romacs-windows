;;; romacs-agent-codex-stage-tests.el --- Codex replacement verification -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'romacs-mcp)
(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent))
(require 'romacs-agent-codex-stage)

(defun romacs-agent-codex-stage-tests--goal (id budget used &optional status)
  (romacs-mcp--object "threadId" id "objective" "test" "status" (or status "blocked")
                      "tokenBudget" budget "tokensUsed" used "timeUsedSeconds" 0
                      "createdAt" 1 "updatedAt" 2))

(ert-deftest romacs-agent-codex-stage-refuses-uncertain-goals ()
  (should-error (romacs-agent-codex-stage-goal (romacs-mcp--object) "old"))
  (dolist (status '("active" "budgetLimited" "usageLimited" "unknown"))
    (should-not (romacs-agent-codex-stage-eligible-p
                 (romacs-agent-codex-stage-tests--goal "old" 50 10 status) t)))
  (dolist (status '("blocked" "paused"))
    (let ((goal (romacs-agent-codex-stage-tests--goal "old" 50 10 status)))
      (should (romacs-agent-codex-stage-eligible-p goal t))
      (should-not (romacs-agent-codex-stage-eligible-p goal nil))
      (puthash "tokensUsed" 50 goal)
      (should-not (romacs-agent-codex-stage-eligible-p goal t)))))

(ert-deftest romacs-agent-codex-stage-reload-inactive ()
  (let* ((stage (list :source "old" :brief "work" :initial-goal
                      (romacs-agent-codex-stage-tests--goal "old" 50 10)))
         (source (romacs-mcp--object "goal" (romacs-agent-codex-stage-tests--goal "old" 50 11)))
         (copy (romacs-mcp--object "goal" (romacs-agent-codex-stage-tests--goal "new" 39 0)))
         (new (romacs-mcp--object "thread" (romacs-mcp--object "id" "new"))))
    (cl-letf (((symbol-function 'romacs-agent--codex-thread-params) (lambda (_) (romacs-mcp--object))))
      (cl-labels ((advance (method result)
                    (let ((next (romacs-agent-codex-stage-next nil stage result)))
                      (should (equal method (plist-get next :method)))
                      (setq stage (plist-get next :stage))
                      (plist-get next :params))))
        (advance "thread/goal/get" nil)
        (should-error (advance "thread/start" (romacs-mcp--object "goal" :null)))
        (advance "thread/start" source)
        (should-error (advance "thread/inject_items" (romacs-mcp--object "thread" (romacs-mcp--object "id" "old"))))
        (advance "thread/inject_items" new)
        (let ((params (advance "thread/goal/set" (romacs-mcp--object))))
          (should (equal "automatic" (gethash "origin" params)))
          (should (= 39 (gethash "tokenBudget" params))))
        (advance "thread/unsubscribe" copy)
        (advance "thread/resume" (romacs-mcp--object "status" "unsubscribed"))
        (advance "thread/goal/get" new)
        (should-error (advance "thread/goal/get" source))
        (advance "thread/goal/get" copy)
        (should-error (romacs-agent-codex-stage-next nil stage (romacs-mcp--object "goal" :null)))
        (let ((ready (romacs-agent-codex-stage-next nil stage source)))
          (should (equal "new" (plist-get ready :ready)))
          (should (= 11 (gethash "tokensUsed" (plist-get ready :usage)))))))))

(ert-deftest romacs-agent-codex-stage-require-one-seed ()
  (let* ((file (make-temp-file "rollout-" nil "-new.jsonl"))
         (reply (romacs-mcp--object "thread" (romacs-mcp--object "id" "new" "path" file)))
         (stage '(:step resume :candidate "new" :brief "work"))
         (seed (aref (gethash "items" (romacs-agent-codex-stage--seed "new" "work")) 0))
         (line (json-serialize (romacs-mcp--object "type" "response_item" "payload" seed))))
    (unwind-protect
        (progn
          (should-error (romacs-agent-codex-stage-verify stage reply))
          (write-region (concat line "\n") nil file nil 'silent)
          (romacs-agent-codex-stage-verify stage reply)
          (write-region (concat line "\n") nil file t 'silent)
          (should-error (romacs-agent-codex-stage-verify stage reply)))
      (delete-file file))))

(provide 'romacs-agent-codex-stage-tests)
;;; romacs-agent-codex-stage-tests.el ends here
