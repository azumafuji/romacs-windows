;;; romacs-agent-lookup-tests.el --- Session lookup before agent startup  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'romacs-agent-state)

(ert-deftest romacs-agent-lookup-before-startup ()
  (let* ((root (make-temp-file "romacs-lookup-" t))
         (process-environment (append (list (concat "XDG_STATE_HOME=" root)
                                            (concat "XDG_RUNTIME_DIR=" root))
                                      process-environment))
         (romacs-agent--sessions (make-hash-table :test #'equal))
         (romacs-agent--requests (make-hash-table :test #'equal))
         (romacs-agent--children (make-hash-table :test #'equal))
         (id "deadbeef-0000-4000-8000-000000000001")
         (dir (expand-file-name id (romacs-agent--state-root))))
    (unwind-protect
        (progn
          (should-not (romacs-agent-get "not-an-id"))
          (should-not (romacs-agent-get id))
          (should-not (romacs-agent-get id t))
          (make-directory dir t)
          (romacs-agent--write-json
           (expand-file-name "manifest.json" dir)
           (romacs-mcp--object "id" id "harness" "claude" "cwd" root "title" "Task"
                               "options" (romacs-mcp--object "parent" "lead" "request" "client")))
          (with-temp-file (expand-file-name "journal.jsonl" dir)
            (insert "{\"out\":{\"type\":\"result\",\"result\":\"Done\"},\"seq\":1,\"t\":1}\n"))
          (should (equal (romacs-agent-title (romacs-agent-get id t)) "Task"))
          (should-not (romacs-agent-loaded id))
          (should-not (romacs-agent-requested "other" "client"))
          (should-not (featurep 'romacs-agent-fold))
          (let ((session (romacs-agent-requested "lead" "client")))
            (should (equal (romacs-agent-reply session) "Done"))
            (should (eq session (romacs-agent-get id)))
            (should (eq session (romacs-agent-get id t)))
            (should (eq session (romacs-agent-requested "lead" "client")))
            (should-not (featurep 'romacs-agent))))
      (delete-directory root t))))

(provide 'romacs-agent-lookup-tests)
;;; romacs-agent-lookup-tests.el ends here
