;;; romacs-mail-e2e-tests.el --- End-to-end Lisp + daemon tests for romacs-mail -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:
;; End-to-end ERT tests exercising `lisp/mail/romacs-mail*.el' against a real
;; `romacs-mail' daemon binary over a private Unix socket and SQLite WAL index.
;; Skips cleanly when no `romacs-mail' executable is available.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'romacs-agent-rpc)
(require 'romacs-mail)
(require 'romacs-mail-home)
(require 'romacs-mail-search)
(require 'romacs-mail-show)
(require 'romacs-mail-tree)
(require 'romacs-mail-send)

(defun romacs-mail-e2e--write-msg (root rel-dir name content)
  "Write RFC 5322 CONTENT to ROOT/REL-DIR/NAME."
  (let ((dir (expand-file-name rel-dir root)))
    (make-directory dir t)
    (let ((path (expand-file-name name dir)))
      (with-temp-file path
        (set-buffer-multibyte nil)
        (insert content))
      path)))

(defun romacs-mail-e2e--seed-maildir (root)
  "Populate scratch Maildir ROOT with synthetic test threads."
  (romacs-mail-e2e--write-msg
   root "Work/Inbox/cur" "1000.1:2,"
   (concat "Message-ID: <e2e-root-1@example.org>\r\n"
           "From: Alice <alice@example.org>\r\n"
           "To: Me <me@example.org>\r\n"
           "Subject: Alpha Thread\r\n"
           "Date: Thu, 03 Dec 2026 10:00:00 +0000\r\n\r\n"
           "First message body with unique_e2e_token.\r\n"))
  (romacs-mail-e2e--write-msg
   root "Work/Inbox/cur" "1001.2:2,S"
   (concat "Message-ID: <e2e-reply-1@example.org>\r\n"
           "In-Reply-To: <e2e-root-1@example.org>\r\n"
           "From: Bob <bob@example.org>\r\n"
           "To: Alice <alice@example.org>\r\n"
           "Subject: Re: Alpha Thread\r\n"
           "Date: Thu, 03 Dec 2026 11:00:00 +0000\r\n\r\n"
           "Reply in Alpha Thread.\r\n"))
  (romacs-mail-e2e--write-msg
   root "Work/Inbox/cur" "1002.3:2,S"
   (concat "Message-ID: <e2e-beta@example.org>\r\n"
           "From: Carol <carol@example.org>\r\n"
           "To: Me <me@example.org>\r\n"
           "Subject: Beta Thread\r\n"
           "Date: Fri, 04 Dec 2026 12:00:00 +0000\r\n\r\n"
           "Second thread body without the special token.\r\n")))

(defun romacs-mail-e2e--wait (pred &optional timeout)
  "Pump process output and timers until PRED returns non-nil or TIMEOUT elapses."
  (let ((deadline (+ (float-time) (or timeout 5.0))))
    (while (and (not (funcall pred)) (< (float-time) deadline))
      (accept-process-output nil 0.02)
      (sleep-for 0.01)))
  (funcall pred))

(defun romacs-mail-e2e--daemon-p (prog)
  "Return non-nil if PROG is the `romacs-mail' daemon executable."
  (and (stringp prog)
       (file-executable-p prog)
       (with-temp-buffer
         (and (eql 0 (ignore-errors (call-process prog nil t nil "--help")))
              (string-match-p "serve" (buffer-string))))))

(defun romacs-mail-e2e--program ()
  "Return the `romacs-mail' daemon executable path, or skip the current ERT test."
  (let ((prog (or (getenv "ROMACS_MAIL_PROGRAM") (romacs-mail--program))))
    (if (romacs-mail-e2e--daemon-p prog)
        prog
      (ert-skip "romacs-mail daemon binary not found"))))

(defmacro romacs-mail-e2e--with-daemon (mail-root allow-rcpt &rest body)
  "Run BODY against a real `romacs-mail serve' daemon indexing MAIL-ROOT.
Sets `ROMACS_MAIL_ALLOW_RCPT' to ALLOW-RCPT and isolates XDG dirs.
Binds `e2e-toasts' and `e2e-changed-events'."
  (declare (indent 2) (debug t))
  `(let* ((prog (romacs-mail-e2e--program))
          (tmp (make-temp-file "rmail-e2e-" t))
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
              :maildir "Work"
              :smtp "nonexistent.invalid:587")))
          (romacs-mail--status nil)
          (romacs-mail--conn nil)
          (e2e-toasts nil)
          (e2e-changed-events nil)
          (on-changed (lambda (params) (push params e2e-changed-events)))
          (daemon-proc nil))
     (make-directory run-dir t)
     (make-directory data-dir t)
     (cl-letf (((symbol-function 'romacs-layer-notify)
                (lambda (text &optional kind) (push (cons text kind) e2e-toasts))))
       (add-hook 'romacs-mail-changed-functions on-changed)
       (unwind-protect
           (progn
             (setq daemon-proc
                   (make-process :name "romacs-mail-e2e-daemon"
                                 :command (list prog "serve")
                                 :connection-type 'pipe
                                 :noquery t
                                 :buffer nil))
             (should (romacs-mail-e2e--wait (lambda () (file-exists-p sock)) 5.0))
             ,@body)
         (remove-hook 'romacs-mail-changed-functions on-changed)
         (romacs-mail-disconnect)
         (when (and daemon-proc (process-live-p daemon-proc))
           (delete-process daemon-proc))
         (dolist (b (buffer-list))
           (when (or (string-prefix-p "*romacs-mail" (buffer-name b))
                     (string-prefix-p "*Mail HTML: " (buffer-name b))
                     (string-prefix-p "*unsent mail" (buffer-name b)))
             (let ((kill-buffer-query-functions nil))
               (kill-buffer b))))
         (delete-directory tmp t)))))

(ert-deftest romacs-mail-e2e-search-show-archive-fts-count ()
  (let ((mail-root (make-temp-file "rmail-e2e-root-" t)))
    (unwind-protect
        (progn
          (romacs-mail-e2e--seed-maildir mail-root)
          (romacs-mail-e2e--with-daemon mail-root "allowed@example.org"
            (save-window-excursion
              ;; 1. Connect + hello + configure indexes the scratch Maildir.
              (romacs-mail-connect)
              (should (romacs-mail-e2e--wait #'romacs-mail-connected-p 5.0))
              (should (romacs-mail-e2e--wait
                       (lambda ()
                         (let ((done nil))
                           (romacs-mail-request
                            "status" (romacs-agent-rpc-object)
                            (lambda (res _err)
                              (when (and (hash-table-p res)
                                         (eql (gethash "messages" (gethash "index" res)) 3)
                                         (eq (gethash "indexing" (gethash "index" res)) :null))
                                (setq done t))))
                           (romacs-mail-e2e--wait (lambda () done) 0.3)))
                       5.0))

              ;; 2. Search tag:inbox pages rows via romacs-rows-sql in newest DESC, id ASC order.
              (romacs-mail-search "tag:inbox")
              (let ((search-buf (get-buffer "*romacs-mail-search: tag:inbox*")))
                (should search-buf)
                (should (romacs-mail-e2e--wait
                         (lambda ()
                           (with-current-buffer search-buf
                             (and romacs-mail-search--source
                                  (= (length (romacs-list-shown-rows)) 2))))
                         5.0))
                (with-current-buffer search-buf
                  (let ((rows (romacs-list-shown-rows)))
                    ;; Beta Thread (Dec 4) comes before Alpha Thread (Dec 3).
                    (should (string-match-p "Beta Thread" (aref (plist-get (nth 0 rows) :cells) 4)))
                    (should (string-match-p "Alpha Thread" (aref (plist-get (nth 1 rows) :cells) 4))))

                  ;; 3. Show Alpha Thread (2 messages, oldest first).
                  (let ((alpha-id (plist-get (nth 1 (romacs-list-shown-rows)) :id)))
                    (let ((romacs-mail-thread-view 'flat))
                      (romacs-mail-show alpha-id))
                    (let ((show-buf (get-buffer (format "*romacs-mail-thread: %s*" alpha-id))))
                      (should show-buf)
                      (should (romacs-mail-e2e--wait
                               (lambda ()
                                 (with-current-buffer show-buf
                                   (= (length romacs-mail-show--messages) 2)))
                               5.0))
                      (with-current-buffer show-buf
                        (should (string-match-p "unique_e2e_token" (buffer-string)))
                        (should (string-match-p "Reply in Alpha Thread" (buffer-string)))))
                    ;; 3b. The same thread as a tree: reply under its parent, RET opens one message.
                    (let ((tree-buf (romacs-mail-show alpha-id)))
                      (should (romacs-mail-e2e--wait
                               (lambda ()
                                 (with-current-buffer tree-buf
                                   (= (length romacs-mail-tree--visible) 2)))
                               5.0))
                      (should-not (get-buffer (format "*romacs-mail-message: %s*" alpha-id)))
                      (with-current-buffer tree-buf
                        (should (equal (mapcar #'romacs-mail-tree-place-parent romacs-mail-tree--places)
                                       '(nil 0)))
                        ;; Snippets follow the rows; the list draws again when idle.
                        (should (romacs-mail-e2e--wait
                                 (lambda ()
                                   (romacs-list-rows-redraw)
                                   (string-match-p "Reply in Alpha Thread" (buffer-string)))
                                 5.0)))
                      (with-current-buffer tree-buf
                        (romacs-mail-tree-show-message))
                      (should (romacs-mail-e2e--wait
                               (lambda ()
                                 (when-let* ((v (buffer-local-value 'romacs-mail-tree--viewer tree-buf)))
                                   (with-current-buffer v
                                     (= (length romacs-mail-show--messages) 1))))
                               5.0))
                      (romacs-mail-show-quit)
                      (should (eq (current-buffer) tree-buf))
                      (quit-window)))

                  ;; 4. Archive Beta Thread (at point) and verify `changed` event schedules redraw.
                  (pop-to-buffer-same-window search-buf)
                  (goto-char (point-min))
                  (setq e2e-changed-events nil)
                  (call-interactively #'romacs-mail-archive)
                  (should (romacs-mail-e2e--wait (lambda () e2e-changed-events) 5.0))
                  (should romacs-list-rows--due)
                  (should romacs-list-rows--timer)
                  ;; In batch mode idle timers do not run automatically; fire the scheduled timer.
                  (timer-event-handler romacs-list-rows--timer)
                  (should (= (length (romacs-list-shown-rows)) 1))
                  (should (string-match-p "Alpha Thread" (buffer-string)))
                  (should-not (string-match-p "Beta Thread" (buffer-string)))))

              ;; 5. Free-text search via FTS5 -> search_result_rows -> romacs-rows-sql.
              (romacs-mail-search "unique_e2e_token")
              (let ((fts-buf (get-buffer "*romacs-mail-search: unique_e2e_token*")))
                (should fts-buf)
                (should (romacs-mail-e2e--wait
                         (lambda ()
                           (with-current-buffer fts-buf
                             (and romacs-mail-search--source
                                  (= (length (romacs-list-shown-rows)) 1))))
                         5.0))
                (with-current-buffer fts-buf
                  (should (string-match-p "Alpha Thread" (buffer-string)))))

              ;; 6. Count RPC.
              (let ((inbox-count nil)
                    (archived-count nil)
                    (fts-count nil))
                (romacs-mail-request
                 "count" (romacs-agent-rpc-object "query" "tag:inbox")
                 (lambda (res _err) (setq inbox-count (gethash "count" res))))
                (romacs-mail-request
                 "count" (romacs-agent-rpc-object "query" "tag:archived")
                 (lambda (res _err) (setq archived-count (gethash "count" res))))
                (romacs-mail-request
                 "count" (romacs-agent-rpc-object "query" "unique_e2e_token")
                 (lambda (res _err) (setq fts-count (gethash "count" res))))
                (should (romacs-mail-e2e--wait
                         (lambda () (and inbox-count archived-count fts-count))
                         5.0))
                (should (eql inbox-count 1))
                (should (eql archived-count 1))
                (should (eql fts-count 1))))))
      (delete-directory mail-root t))))

(ert-deftest romacs-mail-e2e-refused-send-does-not-connect ()
  (let ((mail-root (make-temp-file "rmail-e2e-refuse-" t)))
    (unwind-protect
        (romacs-mail-e2e--with-daemon mail-root "allowed@example.org"
          (save-window-excursion
            (romacs-mail-connect)
            (should (romacs-mail-e2e--wait #'romacs-mail-connected-p 5.0))
            (romacs-mail-compose "blocked@example.invalid" "Refused E2E Test")
            (message-goto-body)
            (insert "This send must be refused before connecting.")
            (let ((message-confirm-send nil)
                  (message-bogus-addresses nil)
                  (send-it-elapsed nil)
                  (orig-send (symbol-function 'romacs-mail-send-it)))
              (cl-letf (((symbol-function 'romacs-mail-send-it)
                         (lambda ()
                           (let ((t0 (float-time)))
                             (prog1 (funcall orig-send)
                               (setq send-it-elapsed (- (float-time) t0)))))))
                (message-send-and-exit))
              (should (numberp send-it-elapsed))
              (should (< send-it-elapsed 0.05)))
            (should (cl-some (lambda (x) (equal (car x) "Sending...")) e2e-toasts))
            (should (romacs-mail-e2e--wait
                     (lambda ()
                       (and (cl-some (lambda (x)
                                       (and (eq (cdr x) 'error)
                                            (equal (car x) "Send failed · draft kept")))
                                     e2e-toasts)
                            (cl-some (lambda (b)
                                       (and (string-prefix-p "*romacs-mail-failed-draft*" (buffer-name b))
                                            (string-match-p
                                             "refused"
                                             (or (buffer-local-value 'header-line-format b) ""))))
                                     (buffer-list))))
                     5.0))))
      (delete-directory mail-root t))))

(ert-deftest romacs-mail-e2e-html-open-and-toggle ()
  "End-to-end HTML extraction via real `romacs-mail' daemon and Lisp viewer."
  (let ((mail-root (make-temp-file "rmail-e2e-html-" t)))
    (unwind-protect
        (progn
          (romacs-mail-e2e--write-msg
           mail-root "Work/Inbox/cur" "1010.1:2,S"
           (concat "Message-ID: <e2e-html@example.org>\r\n"
                   "From: Shop <shop@example.org>\r\n"
                   "To: Me <me@example.org>\r\n"
                   "Subject: Order Receipt\r\n"
                   "Date: Fri, 04 Dec 2026 12:00:00 +0000\r\n"
                   "MIME-Version: 1.0\r\n"
                   "Content-Type: multipart/related; boundary=\"rel\"\r\n\r\n"
                   "--rel\r\nContent-Type: text/html; charset=utf-8\r\n\r\n"
                   "<html><head><meta http-equiv=\"refresh\" content=\"0;url=https://evil.test\">"
                   "<script>alert(1)</script></head>"
                   "<body><p>Receipt</p><img src=\"cid:logo@shop\">"
                   "<img src=\"https://track.example/p.gif\"></body></html>\r\n"
                   "--rel\r\nContent-Type: image/png\r\nContent-ID: <logo@shop>\r\n"
                   "Content-Disposition: inline\r\nContent-Transfer-Encoding: base64\r\n\r\n"
                   "iVBORw0KGgo=\r\n--rel--\r\n"))
          (romacs-mail-e2e--with-daemon mail-root "allowed@example.org"
            (save-window-excursion
              (romacs-mail-connect)
              (should (romacs-mail-e2e--wait #'romacs-mail-connected-p 5.0))
              (should (romacs-mail-e2e--wait
                       (lambda ()
                         (let ((done nil))
                           (romacs-mail-request
                            "status" (romacs-agent-rpc-object)
                            (lambda (res _err)
                              (when (and (hash-table-p res)
                                         (eql (gethash "messages" (gethash "index" res)) 1)
                                         (eq (gethash "indexing" (gethash "index" res)) :null))
                                (setq done t))))
                           (romacs-mail-e2e--wait (lambda () done) 0.3)))
                       5.0))
              (romacs-mail-search "tag:inbox")
              (let ((search-buf (get-buffer "*romacs-mail-search: tag:inbox*")))
                (should (romacs-mail-e2e--wait
                         (lambda ()
                           (with-current-buffer search-buf
                             (and romacs-mail-search--source
                                  (= (length (romacs-list-shown-rows)) 1))))
                         5.0))
                (let* ((tid (with-current-buffer search-buf (plist-get (romacs-list-row) :id)))
                       (romacs-mail-thread-view 'flat)
                       (romacs-mail-html-display 'on-demand)
                       (romacs-mail-html-allow-scripts nil)
                       (romacs-mail-html-allow-remote-media nil)
                       (romacs-mail-html-block-forms t)
                       (opened-urls nil)
                       (fake-browser-buf nil))
                  (romacs-mail-show tid)
                  (let ((show-buf (get-buffer (format "*romacs-mail-thread: %s*" tid))))
                    (should (romacs-mail-e2e--wait
                             (lambda ()
                               (with-current-buffer show-buf
                                 (= (length romacs-mail-show--messages) 1)))
                             5.0))
                    (with-current-buffer show-buf
                      (should (eq (gethash "has_html" (car romacs-mail-show--messages)) t))
                      (should (string-match-p "HTML view" (buffer-string)))
                      (cl-letf (((symbol-function 'romacs-browser-cef-runtime) (lambda () "/usr/lib/cef"))
                                ((symbol-function 'romacs-browser-open-url)
                                 (lambda (url &optional new-buffer)
                                   (push url opened-urls)
                                   (if new-buffer
                                       (setq fake-browser-buf (generate-new-buffer "*web*"))
                                     fake-browser-buf))))
                        (romacs-mail-html-open)
                        (should (romacs-mail-e2e--wait (lambda () (= (length opened-urls) 1)) 5.0))
                        (let ((path1 (buffer-local-value 'romacs-mail-html--temp-file fake-browser-buf)))
                          (should (file-exists-p path1))
                          (should (eql (logand (file-modes path1) #o777) #o600))
                          (let ((html1 (with-temp-buffer (insert-file-contents path1) (buffer-string))))
                            (should (string-match-p "data:image/png;base64,iVBORw0KGgo=" html1))
                            (should (string-match-p "img-src data:;" html1))
                            (should (string-match-p "script-src 'none'" html1))
                            (should (string-match-p "form-action 'none'" html1))
                            (should-not (string-match-p "alert(1)" html1))
                            (should-not (string-match-p "refresh" html1)))
                          (with-current-buffer fake-browser-buf
                            (romacs-mail-html-toggle-remote-media))
                          (should (romacs-mail-e2e--wait (lambda () (= (length opened-urls) 2)) 5.0))
                          (let ((path2 (buffer-local-value 'romacs-mail-html--temp-file fake-browser-buf)))
                            (should (file-exists-p path2))
                            (should-not (file-exists-p path1))
                            (let ((html2 (with-temp-buffer (insert-file-contents path2) (buffer-string))))
                              (should (string-match-p "img-src data: https: http:" html2))
                              (should (string-match-p "script-src 'none'" html2)))
                            (kill-buffer fake-browser-buf)
                            (should-not (file-exists-p path2))))))))))))
      (delete-directory mail-root t))))

(provide 'romacs-mail-e2e-tests)
;;; romacs-mail-e2e-tests.el ends here
