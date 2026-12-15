;;; romacs-agent-tools-outcome-tests.el --- romacs_call_outcome says `not executed' only from a whole log -*- lexical-binding: t; -*-
(require 'ert)
(require 'romacs-mcp)

;; romacs-agent brings romacs-agent-tools, which installs its own tools and
;; call function: loading this file leaves the endpoint's as they were.
(defconst romacs-agent-tools-outcome-tests--tool
  (let ((romacs-mcp-call-function romacs-mcp-call-function)
        (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
    (require 'romacs-agent)
    (assoc "romacs_call_outcome" romacs-mcp-tools))
  "romacs_call_outcome as romacs-agent-tools registers it.")

(defun romacs-agent-tools-outcome-tests--ask (log &rest ids)
  "What romacs_call_outcome says of each of IDS, with the session's call
log LOG, its text, or none when nil: the outcome, and a reason if any."
  (apply #'romacs-agent-tools-outcome-tests--through
         (lambda (id) (romacs-agent-tools--outcome (romacs-mcp--object "id" id))) log ids))

(defun romacs-agent-tools-outcome-tests--through (ask log &rest ids)
  "What ASK, a function of an id, says of each of IDS, as
`romacs-agent-tools-outcome-tests--ask' does."
  (let* ((state (make-temp-file "romacs-agent-outcome-" t))
         (process-environment (cons (concat "XDG_STATE_HOME=" state) process-environment))
         (romacs-agent-tools--calls (make-hash-table :test #'equal))
         (peer (make-pipe-process :name "romacs-agent-outcome-peer" :noquery t))
         (session "55555555-6666-4777-8888-999999999999"))
    (unwind-protect
        (progn
          (process-put peer 'romacs-agent-relay "r")
          (process-put peer 'romacs-agent-session session)
          ;; The session's directory survives either way.
          (make-directory (romacs-agent-tools--dir session) t)
          (when log (with-temp-file (romacs-agent-tools--log-file session) (insert log)))
          (let ((romacs-mcp--active (list :peer peer)))
            (mapcar (lambda (id)
                      (let ((said (funcall ask id)))
                        (list (gethash "outcome" said) (gethash "reason" said))))
                    ids)))
      (delete-process peer)
      (delete-directory state t))))

(ert-deftest romacs-agent-tools-outcome-a-whole-log-says-what-ran ()
  (should (equal (romacs-agent-tools-outcome-tests--ask
                  "{\"key\":\"r:1\",\"state\":\"done\",\"failed\":false,\"result\":\"7\"}\n{\"key\":\"r:2\",\"state\":\"running\"}\n"
                  1 2 3)
                 '(("done" nil) ("unknown" "it was running when Romacs stopped") ("not executed" nil)))))

(ert-deftest romacs-agent-tools-outcome-no-log-is-never-not-executed ()
  ;; A session with no log on disk: its calls, if any ran, are not known.
  (should (equal (romacs-agent-tools-outcome-tests--ask nil 1)
                 '(("unknown" "Romacs has no call log for this session")))))

(ert-deftest romacs-agent-tools-outcome-asked-as-a-tool-call-leaves-no-log-behind ()
  ;; Through the endpoint's call, as a relay asks: the question is no call
  ;; of the log's, so it never makes a log that would say `not executed'.
  (should (equal (romacs-agent-tools-outcome-tests--through
                  (lambda (id)
                    (let* ((message (romacs-mcp--object "id" (format "q%s" id)))
                           (romacs-mcp--active (plist-put (copy-sequence romacs-mcp--active) :message message))
                           (romacs-mcp-call-function #'romacs-agent-tools--call)
                           (romacs-mcp-tools (list romacs-agent-tools-outcome-tests--tool))
                           (params (romacs-mcp--object "name" "romacs_call_outcome"
                                                       "arguments" (romacs-mcp--object "id" id)))
                           (result (romacs-mcp--call params nil)))
                      (json-parse-string (gethash "text" (aref (gethash "content" result) 0)))))
                  nil 1 1)
                 '(("unknown" "Romacs has no call log for this session")
                   ("unknown" "Romacs has no call log for this session")))))

(ert-deftest romacs-agent-tools-outcome-a-damaged-log-is-never-not-executed ()
  ;; A line cut short (a process killed while appending it), the next
  ;; appended onto it: the call it held may have run.
  (dolist (damage '("{\"key\":\"r:2\",\"sta" "{\"key\":\"r:2\",\"sta{\"key\":\"r:4\",\"state\":\"running\"}" "[1]"))
    (should (equal (romacs-agent-tools-outcome-tests--ask
                    (concat "{\"key\":\"r:1\",\"state\":\"done\",\"result\":\"7\"}\n" damage
                            "\n{\"key\":\"r:3\",\"state\":\"done\",\"result\":\"8\"}\n")
                    1 3 4)
                   '(("done" nil) ("done" nil) ("unknown" "a line of the call log is damaged"))))))

(ert-deftest romacs-agent-tools-outcome-needs-a-complete-result ()
  ;; Valid JSON alone cannot prove a call finished. The last line for
  ;; the id replaces its earlier record, even when the new one is damaged.
  (dolist (bad '("\"state\":\"done\""
                 "\"state\":\"done\",\"result\":null"
                 "\"state\":\"done\",\"result\":\"ok\",\"failed\":\"false\""
                 "\"state\":\"other\",\"result\":\"ok\""
                 "\"result\":\"ok\""))
    (let ((log (concat "{\"key\":\"r:1\",\"state\":\"done\",\"result\":\"old\"}\n"
                       "{\"key\":\"r:1\"," bad "}\n"
                       "{\"key\":\"r:2\",\"state\":\"done\",\"result\":\"\",\"failed\":true}\n")))
      (should (equal (romacs-agent-tools-outcome-tests--ask log 1 2 3)
                     '(("unknown" "a line of the call log is damaged")
                       ("done" nil)
                       ("unknown" "a line of the call log is damaged")))))))

(ert-deftest romacs-agent-tools-outcome-compaction-keeps-uncertainty ()
  (let ((romacs-agent-tools--kept 2)
        (log (concat "{\"key\":\"r:1\",\"state\":\"running\"}\n"
                     "{\"key\":\"r:2\",\"state\":\"done\"}\n"
                     "{\"key\":\"r:3\",\"state\":\"running\"}\n"
                     "{\"key\":\"r:3\",\"state\":\"done\",\"result\":\"ok\"}\n")))
    ;; Each query reads the file again, including after compaction.
    (should (equal (mapcar #'car (romacs-agent-tools-outcome-tests--ask log 2 2 3 1 4))
                   '("unknown" "unknown" "done" "unknown" "unknown")))))

(ert-deftest romacs-agent-tools-outcome-waits-for-the-final-poll ()
  (romacs-agent-tools-outcome-tests--through
   (lambda (id)
     (let* ((peer (plist-get romacs-mcp--active :peer))
            (arguments (romacs-mcp--object "id" id))
            (polls 0)
            (poll (lambda ()
                    (when (= 2 (cl-incf polls))
                      (if (= id 1) '("record me") (user-error "failed")))))
            (reply (romacs-agent-tools--call peer id "test"
                                             (lambda () (romacs-mcp-defer poll 3 #'ignore)))))
       (should (equal '(3 ignore) (nthcdr 2 reply)))
       (should-not (funcall (cadr reply)))
       (should (equal "unknown" (gethash "outcome" (romacs-agent-tools--outcome arguments))))
       (if (= id 1)
           (should (equal '("record me") (funcall (cadr reply))))
         (should-error (funcall (cadr reply)) :type 'user-error))
       (clrhash romacs-agent-tools--calls)
       (let ((record (romacs-agent-tools--outcome arguments)))
         (should (equal "done" (gethash "outcome" record)))
         (should (eq (if (= id 1) :false t) (gethash "failed" record)))
         (should (equal (if (= id 1) "record me" "signalled an error")
                        (gethash "result" record)))
         record)))
   "" 1 2))

(provide 'romacs-agent-tools-outcome-tests)
;;; romacs-agent-tools-outcome-tests.el ends here
