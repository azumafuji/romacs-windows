;;; romacs-agent-mail-tests.el --- Tests for agent mail MCP tools -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; Unit and real-daemon end-to-end ERT tests for `romacs-agent-mail':
;; structured query composition, tag presets, schema validation, chat row
;; renderers, live `romacs_context' integration, search/filter/hits/paging,
;; tree/messages reading, attachment extraction, contacts, bulk tagging with
;; dry_run, draft creation, dry_run send, allowlist refusal, and `+replied'
;; tagging on reply send.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'json)
(require 'romacs-mcp)
(require 'romacs-agent-context)
(require 'romacs-agent-rows)
(require 'romacs-agent-mail)
(require 'romacs-agent-mail-rows)

(defvar romacs-mail-program)
(defvar romacs-mail-root)
(defvar romacs-mail-ignore)
(defvar romacs-mail-readonly)
(defvar romacs-mail-accounts)
(defvar romacs-mail--status)
(defvar romacs-mail--conn)
(declare-function romacs-mail--program "romacs-mail" ())
(declare-function romacs-mail-connect "romacs-mail" ())
(declare-function romacs-mail-connected-p "romacs-mail" ())
(declare-function romacs-mail-disconnect "romacs-mail" ())
(declare-function romacs-mail-request "romacs-mail" (method params &optional callback))

;;; Helpers

(defun romacs-agent-mail-tests--wait (pred &optional timeout)
  "Pump process output and timers until PRED returns non-nil or TIMEOUT elapses."
  (let ((deadline (+ (float-time) (or timeout 5.0))))
    (while (and (not (funcall pred)) (< (float-time) deadline))
      (accept-process-output nil 0.02)
      (sleep-for 0.01)))
  (funcall pred))

(defun romacs-agent-mail-tests--call (name args)
  "Call MCP tool NAME with hash table ARGS, driving deferred polls to completion.
Returns (OK . PARSED-OR-ERROR-STRING)."
  (let* ((tool (alist-get name romacs-mcp-tools nil nil #'equal))
         (_ (unless tool (error "Unregistered tool %s" name)))
         (schema (plist-get tool :schema))
         (handler (plist-get tool :handler)))
    (romacs-mcp--arguments schema args)
    (condition-case err
        (let ((raw (funcall handler args)))
          (if (eq (car-safe raw) 'romacs-mcp--deferred)
              (let ((poll (nth 1 raw))
                    (cleanup (nth 3 raw))
                    (done nil)
                    (failed nil)
                    (deadline (+ (float-time) 10.0)))
                (unwind-protect
                    (progn
                      (while (and (not done) (< (float-time) deadline))
                        (condition-case perr
                            (setq done (funcall poll))
                          ((error quit)
                           (setq failed (error-message-string perr)
                                 done (list failed))))
                        (unless done
                          (accept-process-output nil 0.02)
                          (sleep-for 0.01)))
                      (cond
                       (failed (cons nil failed))
                       (done (cons t (car done)))
                       (t (cons nil "Deferred tool call timed out"))))
                  (when (functionp cleanup) (funcall cleanup))))
            (cons t raw)))
      ((error quit) (cons nil (error-message-string err))))))

(defun romacs-agent-mail-tests--write-msg (root rel-dir name content)
  "Write RFC 5322 CONTENT to ROOT/REL-DIR/NAME."
  (let ((dir (expand-file-name rel-dir root)))
    (make-directory dir t)
    (let ((path (expand-file-name name dir)))
      (with-temp-file path
        (set-buffer-multibyte nil)
        (insert content))
      path)))

(defun romacs-agent-mail-tests--seed-maildir (root)
  "Populate scratch Maildir ROOT with diverse test threads and attachments."
  (romacs-agent-mail-tests--write-msg
   root "Work/Inbox/cur" "1000.1:2,"
   (concat "Message-ID: <am-root-1@example.org>\r\n"
           "From: Alice Smith <alice@example.org>\r\n"
           "To: Me <me@example.org>\r\n"
           "Subject: Q4 Invoice Review\r\n"
           "Date: Thu, 03 Dec 2026 10:00:00 +0000\r\n"
           "MIME-Version: 1.0\r\n"
           "Content-Type: multipart/mixed; boundary=\"B1\"\r\n\r\n"
           "--B1\r\n"
           "Content-Type: text/plain; charset=utf-8\r\n\r\n"
           "Hi, please review the quarterly budget invoice attached.\r\n"
           "--B1\r\n"
           "Content-Type: text/plain; name=\"invoice.txt\"\r\n"
           "Content-Disposition: attachment; filename=\"invoice.txt\"\r\n\r\n"
           "INVOICE-42 TOTAL=1200EUR\r\n"
           "--B1--\r\n"))
  (romacs-agent-mail-tests--write-msg
   root "Work/Inbox/cur" "1001.2:2,S"
   (concat "Message-ID: <am-reply-1@example.org>\r\n"
           "In-Reply-To: <am-root-1@example.org>\r\n"
           "From: Bob Jones <bob@example.org>\r\n"
           "To: Alice Smith <alice@example.org>, Me <me@example.org>\r\n"
           "Subject: Re: Q4 Invoice Review\r\n"
           "Date: Thu, 03 Dec 2026 11:30:00 +0000\r\n\r\n"
           "> Hi, please review the quarterly budget invoice attached.\r\n\r\n"
           "Looks solid from finance; approved_marker_xyz.\r\n"))
  (romacs-agent-mail-tests--write-msg
   root "Personal/Inbox/cur" "1002.3:2,SF"
   (concat "Message-ID: <am-personal-1@example.net>\r\n"
           "From: Carol <carol@example.net>\r\n"
           "To: Home <home@example.net>\r\n"
           "Subject: Weekend Hike\r\n"
           "Date: Fri, 04 Dec 2026 12:00:00 +0000\r\n\r\n"
           "Are we still meeting Saturday morning at the trailhead?\r\n")))

(defun romacs-agent-mail-tests--program ()
  "Return the `romacs-mail' daemon executable path, or skip the current test."
  (require 'romacs-mail)
  (let ((prog (or (getenv "ROMACS_MAIL_PROGRAM") (romacs-mail--program))))
    (if (and (stringp prog) (file-executable-p prog))
        prog
      (ert-skip "romacs-mail daemon binary not found"))))

(defmacro romacs-agent-mail-tests--with-daemon (mail-root allow-rcpt &rest body)
  "Run BODY against a real `romacs-mail serve' daemon indexing MAIL-ROOT."
  (declare (indent 2) (debug t))
  `(let* ((prog (romacs-agent-mail-tests--program))
          (tmp (make-temp-file "rmail-agent-e2e-" t))
          (run-dir (expand-file-name "run" tmp))
          (data-dir (expand-file-name "data" tmp))
          (sock (expand-file-name "romacs/services/mail.sock" run-dir))
          (process-environment
           (append (list (concat "XDG_RUNTIME_DIR=" run-dir)
                         (concat "XDG_DATA_HOME=" data-dir)
                         (concat "ROMACS_MAIL_ALLOW_RCPT=" ,allow-rcpt))
                   process-environment))
          (romacs-mail-program prog)
          (romacs-mail-root ,mail-root)
          (romacs-mail-ignore '(".notmuch" "bin" "git"))
          (romacs-mail-readonly nil)
          (romacs-mail-accounts
           '(("Work" :address "me@example.org" :name "Me"
              :maildir "Work" :smtp "127.0.0.1:1")
             ("Personal" :address "home@example.net" :name "Home"
              :maildir "Personal")))
          (romacs-mail--status nil)
          (romacs-mail--conn nil)
          (romacs-agent-mail--free-slots nil)
          (daemon-proc nil))
     (make-directory run-dir t)
     (make-directory data-dir t)
     (unwind-protect
         (progn
           (setq daemon-proc
                 (make-process :name "romacs-agent-mail-e2e-daemon"
                               :command (list prog "serve")
                               :connection-type 'pipe :noquery t :buffer nil))
           (should (romacs-agent-mail-tests--wait (lambda () (file-exists-p sock)) 5.0))
           (romacs-mail-connect)
           (should (romacs-agent-mail-tests--wait #'romacs-mail-connected-p 5.0))
           (should (romacs-agent-mail-tests--wait
                    (lambda ()
                      (let ((done nil))
                        (romacs-mail-request
                         "status" (romacs-mcp--object)
                         (lambda (res _err)
                           (when (and (hash-table-p res)
                                      (eql (gethash "messages" (gethash "index" res)) 3)
                                      (eq (gethash "indexing" (gethash "index" res)) :null))
                             (setq done t))))
                        (romacs-agent-mail-tests--wait (lambda () done) 0.3)))
                    5.0))
           ,@body)
       (romacs-mail-disconnect)
       (when (and daemon-proc (process-live-p daemon-proc))
         (delete-process daemon-proc))
       (dolist (b (buffer-list))
         (when (or (string-prefix-p "*romacs-mail" (buffer-name b))
                   (string-prefix-p "*unsent" (buffer-name b)))
           (let ((kill-buffer-query-functions nil)) (kill-buffer b))))
       (delete-directory tmp t))))

;;; Pure unit tests

(ert-deftest romacs-agent-mail-tools-registered-and-normalized ()
  (dolist (name '("mail_status" "mail_search" "mail_read" "mail_attachment"
                  "mail_contacts" "mail_tag" "mail_draft" "mail_send" "mail_sync"))
    (let ((tool (alist-get name romacs-mcp-tools nil nil #'equal)))
      (should tool)
      (should (hash-table-p (romacs-mcp--normalize-schema (plist-get tool :schema))))))
  (should (string-match-p "^mail:" (romacs-mcp--help (romacs-mcp--object)))))

(ert-deftest romacs-agent-mail-query-builder-and-actions ()
  (let ((romacs-mail-accounts '(("Work" :address "me@example.org" :maildir "Work")))
        (romacs-mail-root "~/Mail"))
    (should (equal (romacs-agent-mail--build-query (romacs-mcp--object)) "*"))
    (should (equal (romacs-agent-mail--build-query
                    (romacs-mcp--object "from" "Alice Smith" "tags" ["inbox" "work"]
                                        "exclude_tags" "sent" "unread" t "date" "7d.."))
                   "from:\"Alice Smith\" and date:7d.. and tag:inbox and tag:work and not tag:sent and tag:unread"))
    (should (equal (romacs-agent-mail--build-query
                    (romacs-mcp--object "account" "Work" "flagged" :false)
                    '("Work/Inbox" "Work/Sent" "Personal/Inbox"))
                   "(folder:Work/Inbox or folder:Work/Sent) and not tag:flagged"))
    (should (equal (romacs-agent-mail--action-tags (romacs-mcp--object "action" "archive" "add" "done"))
                   '(("archived" "done") . ("inbox" "unread"))))
    (should-error (romacs-agent-mail--action-tags (romacs-mcp--object)) :type 'user-error)
    (should-error (romacs-agent-mail--action-tags (romacs-mcp--object "action" "bogus")) :type 'user-error)))

(ert-deftest romacs-agent-mail-rows-renderers ()
  (romacs-agent-mail-rows--define)
  (let ((search-r (romacs-agent-rows-get "mail_search"))
        (send-r (romacs-agent-rows-get "mail_send")))
    (should search-r)
    (should (string-match-p "tag:inbox"
                            (funcall (plist-get search-r :row) (romacs-mcp--object "query" "tag:inbox"))))
    (should (string-match-p "3 threads"
                            (funcall (plist-get search-r :ended)
                                     (romacs-mcp--object "query" "tag:inbox")
                                     "{\"query\":\"tag:inbox\",\"total\":3}")))
    (should (string-match-p "dry-run send"
                            (funcall (plist-get send-r :ended)
                                     (romacs-mcp--object "to" "a@b.org")
                                     "{\"status\":\"dry_run\",\"to\":\"a@b.org\",\"subject\":\"Hi\"}")))))

;;; Real-daemon end-to-end tests

(ert-deftest romacs-agent-mail-e2e-status-search-read-attachment-contacts-tag ()
  (let ((mail-root (make-temp-file "rmail-agent-root-" t)))
    (unwind-protect
        (progn
          (romacs-agent-mail-tests--seed-maildir mail-root)
          (romacs-agent-mail-tests--with-daemon mail-root "allowed@example.org"
            ;; 1. mail_status
            (pcase-let ((`(,ok . ,st) (romacs-agent-mail-tests--call "mail_status" (romacs-mcp--object))))
              (should ok)
              (should (eql (gethash "threads" (gethash "index" st)) 2))
              (should (= (length (gethash "accounts" st)) 2))
              (should (eq (gethash "can_send" (aref (gethash "accounts" st) 0)) t))
              (should (eq (gethash "can_send" (aref (gethash "accounts" st) 1)) :false))
              (should (member "Work/Inbox" (append (gethash "folders" st) nil))))

            ;; 2. mail_search with structured filters + has_attachment + hits
            (pcase-let ((`(,ok . ,sr)
                         (romacs-agent-mail-tests--call
                          "mail_search"
                          (romacs-mcp--object "account" "Work" "text" "budget" "has_attachment" t))))
              (should ok)
              (should (eql (gethash "total" sr) 1))
              (let* ((thr (aref (gethash "threads" sr) 0))
                     (tid (gethash "thread" thr)))
                (should (equal (gethash "subject" thr) "Q4 Invoice Review"))
                (should (eq (gethash "has_attachment" thr) t))
                (should (hash-table-p (gethash "hit" thr)))

                ;; 3. mail_read in tree mode + filter + unread_only + snippets
                (pcase-let ((`(,ok2 . ,tr)
                             (romacs-agent-mail-tests--call
                              "mail_read"
                              (romacs-mcp--object "thread" tid "mode" "tree" "filter" "approved_marker_xyz"))))
                  (should ok2)
                  (should (equal (gethash "mode" tr) "tree"))
                  (should (eql (gethash "total" tr) 1))
                  (let ((row0 (aref (gethash "rows" tr) 0)))
                    (should (string-match-p "Bob" (gethash "from" row0)))
                    (should (not (string-empty-p (gethash "snippet" row0))))))
                (pcase-let ((`(,ok2u . ,tru)
                             (romacs-agent-mail-tests--call
                              "mail_read"
                              (romacs-mcp--object "thread" tid "mode" "tree" "unread_only" t))))
                  (should ok2u)
                  (should (eql (gethash "total" tru) 1))
                  (should (string-match-p "Alice" (gethash "from" (aref (gethash "rows" tru) 0)))))

                ;; 4. mail_read in messages mode (read-only: does NOT mark read)
                (pcase-let ((`(,ok3 . ,rd)
                             (romacs-agent-mail-tests--call
                              "mail_read" (romacs-mcp--object "thread" tid))))
                  (should ok3)
                  (should (eql (gethash "total" rd) 2))
                  (let* ((m0 (aref (gethash "messages" rd) 0))
                         (mid0 (gethash "message" m0)))
                    (should (member "unread" (append (gethash "tags" m0) nil)))
                    (should (= (length (gethash "attachments" m0)) 1))

                    ;; 5. mail_attachment by filename + save_to
                    (let ((dest (expand-file-name "saved-invoice.txt" mail-root)))
                      (pcase-let ((`(,ok4 . ,att)
                                   (romacs-agent-mail-tests--call
                                    "mail_attachment"
                                    (romacs-mcp--object "message" mid0 "name" "invoice.txt" "save_to" dest))))
                        (should ok4)
                        (should (equal (gethash "path" att) dest))
                        (should (string-match-p "INVOICE-42" (gethash "text" att)))
                        (should (eq (gethash "text_truncated" att) :false))
                        (should (file-readable-p dest))
                        (should (string-match-p "INVOICE-42"
                                                (with-temp-buffer (insert-file-contents dest) (buffer-string))))))
                    (pcase-let ((`(,ok4t . ,attt)
                                 (romacs-agent-mail-tests--call
                                  "mail_attachment"
                                  (romacs-mcp--object "message" mid0 "name" "invoice.txt" "max_chars" 5))))
                      (should ok4t)
                      (should (= (length (gethash "text" attt)) 5))
                      (should (eq (gethash "text_truncated" attt) t)))))

                ;; 6. mail_contacts
                (pcase-let ((`(,ok5 . ,ct)
                             (romacs-agent-mail-tests--call
                              "mail_contacts" (romacs-mcp--object "query" "alice"))))
                  (should ok5)
                  (should (= (length (gethash "contacts" ct)) 1))
                  (should (equal (gethash "address" (aref (gethash "contacts" ct) 0)) "alice@example.org")))

                ;; 7. mail_tag dry_run + actual archive
                (pcase-let ((`(,ok6 . ,dry)
                             (romacs-agent-mail-tests--call
                              "mail_tag"
                              (romacs-mcp--object "thread" tid "action" "archive" "dry_run" t))))
                  (should ok6)
                  (should (eq (gethash "dry_run" dry) t))
                  (should (eql (gethash "matching_threads" dry) 1)))
                (pcase-let ((`(,ok7 . ,tg)
                             (romacs-agent-mail-tests--call
                              "mail_tag"
                              (romacs-mcp--object "thread" tid "action" "archive"))))
                  (should ok7)
                  (should (> (gethash "messages_changed" tg) 0)))
                (pcase-let ((`(,ok8 . ,cnt)
                             (romacs-agent-mail-tests--call
                              "mail_search"
                              (romacs-mcp--object "tags" "archived" "count_only" t))))
                  (should ok8)
                  (should (eql (gethash "total" cnt) 1)))))))
      (delete-directory mail-root t))))

(ert-deftest romacs-agent-mail-e2e-draft-send-dry-run-and-allowlist ()
  (let ((mail-root (make-temp-file "rmail-agent-send-" t)))
    (unwind-protect
        (progn
          (romacs-agent-mail-tests--seed-maildir mail-root)
          (let ((attach-file (expand-file-name "note.txt" mail-root)))
            (with-temp-file attach-file (insert "attachment body"))
            (romacs-agent-mail-tests--with-daemon mail-root "allowed@example.org"
              ;; 1. Draft a reply to Alice's thread with an attachment (without showing window)
              (pcase-let ((`(,ok . ,sr)
                           (romacs-agent-mail-tests--call
                            "mail_search" (romacs-mcp--object "from" "alice"))))
                (should ok)
                (let ((tid (gethash "thread" (aref (gethash "threads" sr) 0))))
                  (pcase-let ((`(,ok2 . ,dr)
                               (romacs-agent-mail-tests--call
                                "mail_draft"
                                (romacs-mcp--object "mode" "reply" "thread" tid
                                                    "body" "Thanks, approved."
                                                    "attachments" attach-file
                                                    "show" :false))))
                    (should ok2)
                    (let ((draft-name (gethash "draft" dr)))
                      (should (buffer-live-p (get-buffer draft-name)))
                      (should (string-match-p "me@example\\.org" (gethash "from" dr)))
                      (should (string-match-p "Q4 Invoice Review" (gethash "subject" dr)))
                      (should (equal (gethash "attachments" dr) (vector attach-file)))

                      ;; 2. Dry-run send validates MIME, reports recipient_policy, keeps draft alive
                      (pcase-let ((`(,ok3 . ,dry)
                                   (romacs-agent-mail-tests--call
                                    "mail_send" (romacs-mcp--object "draft" draft-name "dry_run" t))))
                        (should ok3)
                        (should (equal (gethash "status" dry) "dry_run"))
                        (should (> (gethash "size_bytes" dry) 100))
                        (let ((pol (gethash "recipient_policy" dry)))
                          (should (eq (gethash "allowlist_active" pol) t))
                          (should (eq (gethash "allowed" pol) :false))
                          (should (> (length (gethash "refused" pol)) 0)))
                        (should (buffer-live-p (get-buffer draft-name))))

                      ;; 2b. Draft lifecycle: list, get, update (preserving attachments & clearing Cc), discard
                      (pcase-let ((`(,okl . ,ls)
                                   (romacs-agent-mail-tests--call
                                    "mail_draft" (romacs-mcp--object "action" "list"))))
                        (should okl)
                        (should (>= (length (gethash "drafts" ls)) 1)))
                      (pcase-let ((`(,oku . ,upd)
                                   (romacs-agent-mail-tests--call
                                    "mail_draft" (romacs-mcp--object "action" "update" "draft" draft-name
                                                                     "subject" "Updated Subject"
                                                                     "body" "Edited body only."
                                                                     "cc" []))))
                        (should oku)
                        (should (equal (gethash "subject" upd) "Updated Subject"))
                        (should (eq (gethash "cc" upd) :null))
                        (should (equal (gethash "attachments" upd) (vector attach-file))))

                      ;; 3. Actual send to disallowed recipient fails cleanly via daemon allowlist
                      (pcase-let ((`(,ok4 . ,err)
                                   (romacs-agent-mail-tests--call
                                    "mail_send" (romacs-mcp--object "draft" draft-name))))
                        (should-not ok4)
                        (should (string-match-p "refused" err))
                        (should (buffer-live-p (get-buffer draft-name))))
                      (pcase-let ((`(,okd . ,disc)
                                   (romacs-agent-mail-tests--call
                                    "mail_draft" (romacs-mcp--object "action" "discard" "draft" draft-name))))
                        (should okd)
                        (should (equal (gethash "status" disc) "discarded"))
                        (should-not (buffer-live-p (get-buffer draft-name))))))

                ;; 3b. Forward multipart message keeps clean headers and includes plain body
                (pcase-let ((`(,okr . ,rd)
                             (romacs-agent-mail-tests--call "mail_read" (romacs-mcp--object "thread" tid))))
                  (should okr)
                  (let ((mid0 (gethash "message" (aref (gethash "messages" rd) 0))))
                    (pcase-let ((`(,okf . ,fwd)
                                 (romacs-agent-mail-tests--call
                                  "mail_send"
                                  (romacs-mcp--object "mode" "forward" "message" mid0
                                                      "to" "allowed@example.org"
                                                      "body" "FYI invoice."
                                                      "dry_run" t))))
                      (should okf)
                      (should (equal (gethash "from" fwd) "Me <me@example.org>"))
                      (should (equal (gethash "to" fwd) "allowed@example.org"))
                      (should (eq (gethash "cc" fwd) :null))
                      (should (string-match-p "quarterly budget invoice" (gethash "body" fwd)))
                      (should-not (string-match-p "<#multipart" (gethash "body" fwd)))
                      (should (eq (gethash "allowed" (gethash "recipient_policy" fwd)) t)))))))

              ;; 4. Direct compose send dry-run + account without SMTP rejected + sync noop
              (pcase-let ((`(,ok5 . ,dry2)
                           (romacs-agent-mail-tests--call
                            "mail_send"
                            (romacs-mcp--object "from" "Work"
                                                "to" ["allowed@example.org"]
                                                "subject" "Hello"
                                                "body" "Testing direct send."
                                                "dry_run" t))))
                (should ok5)
                (should (equal (gethash "status" dry2) "dry_run"))
                (should-not (gethash "draft" dry2))
                (should (eq (gethash "allowed" (gethash "recipient_policy" dry2)) t)))
              (pcase-let ((`(,ok6 . ,err2)
                           (romacs-agent-mail-tests--call
                            "mail_send"
                            (romacs-mcp--object "from" "Personal"
                                                "to" "allowed@example.org"
                                                "subject" "No SMTP"
                                                "body" "Should fail."
                                                "dry_run" t))))
                (should-not ok6)
                (should (string-match-p "no SMTP" err2)))
              (pcase-let ((`(,oks . ,syn)
                           (romacs-agent-mail-tests--call "mail_sync" (romacs-mcp--object))))
                (should oks)
                (should (equal (gethash "status" syn) "noop"))))))
      (delete-directory mail-root t))))

(ert-deftest romacs-agent-mail-test-merge-accounts-provider-defaults ()
  "Provider-backed accounts report `can_send' and `can_sync' via provider defaults."
  (let ((romacs-mail-root "/tmp/mail")
        (romacs-mail-accounts
         '(("Gmail" :address "u@gmail.com" :name "User" :provider gmail
            :maildir "Gmail" :pass "google/u"))))
    (let* ((merged (romacs-agent-mail--merge-accounts (make-hash-table :test #'equal)))
           (acct (aref merged 0)))
      (should (eq (gethash "can_send" acct) t))
      (should (eq (gethash "can_sync" acct) t)))))

(provide 'romacs-agent-mail-tests)
;;; romacs-agent-mail-tests.el ends here
