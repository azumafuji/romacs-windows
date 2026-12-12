;;; responsive-input.el --- Two-buffer cooperative native input & quit fixture -*- lexical-binding: t; -*-

(setq inhibit-startup-screen t
      initial-scratch-message nil
      auto-save-default nil
      make-backup-files nil)
(when (fboundp 'blink-cursor-mode)
  (blink-cursor-mode -1))

(defvar resp-dir (or (getenv "ROMACS_RESP_DIR") default-directory))
(defvar resp-mode (or (getenv "ROMACS_RESP_MODE") "coop-order"))
(defvar resp-a-dyn 'outer)
(defvar resp-seq 0)
(defvar resp-win-a nil)
(defvar resp-win-b nil)
(defvar resp-buf-a nil)
(defvar resp-buf-b nil)
(defvar resp-a-finished nil)
(defvar resp-b-recorded nil)
(defvar resp-b-selected nil)
(defvar resp-b-quit-count 0)
(defvar resp-b-kq-pre-count 0)
(defvar resp-quit-error-count 0)
(defvar resp-orig-command-error command-error-function)

(defun resp-next-seq ()
  (setq resp-seq (1+ resp-seq)))

(defun resp-write-whole (name content)
  (let* ((target (expand-file-name name resp-dir))
         (part (concat target ".part"))
         (inhibit-message t))
    (write-region content nil part nil 'silent)
    (rename-file part target t)))

(defun resp-kv (pairs)
  (mapconcat (lambda (pair) (format "%s=%s\n" (car pair) (cdr pair))) pairs ""))

(defun resp-encode (text)
  (subst-char-in-string ?\n ?| text))

(defun resp-on-b-change (_beg _end _len)
  (when (and (not resp-b-recorded)
             (eq (current-buffer) resp-buf-b)
             (> (buffer-size) 0))
    (setq resp-b-recorded t)
    (resp-write-whole
     "b-result"
     (resp-kv
      `(("b_seq" . ,(resp-next-seq))
        ("b_text" . ,(buffer-string))
        ("selected_buf_at_b_edit" . ,(buffer-name (window-buffer (selected-window))))
        ("a_finished_at_b_edit" . ,(if resp-a-finished "t" "nil"))
        ("dyn_at_b_edit" . ,(symbol-name resp-a-dyn)))))))

(defun resp-pre-command ()
  (when (and (eq this-command 'keyboard-quit)
             (eq (current-buffer) resp-buf-b))
    (setq resp-b-kq-pre-count (1+ resp-b-kq-pre-count))))

(defun resp-post-command ()
  (when (and (equal resp-mode "resumed-cpu-quit")
             (not resp-b-selected)
             (eq (window-buffer (selected-window)) resp-buf-b))
    (setq resp-b-selected t)
    (resp-write-whole
     "b-selected"
     (resp-kv `(("selected_seq" . ,(resp-next-seq))
                ("selected_buf" . ,(buffer-name (window-buffer (selected-window)))))))))

(defun resp-command-error (data context caller)
  (when (eq (car-safe data) 'quit)
    (setq resp-quit-error-count (1+ resp-quit-error-count))
    (when (and (equal resp-mode "resumed-cpu-quit")
               (eq (window-buffer (selected-window)) resp-buf-b))
      (setq resp-b-quit-count (1+ resp-b-quit-count))
      (resp-write-whole
       "b-quit"
       (resp-kv `(("b_quit_seq" . ,(resp-next-seq))
                  ("b_quit_count" . ,resp-b-quit-count)
                  ("b_kq_pre_count" . ,resp-b-kq-pre-count)
                  ("selected_buf" . ,(buffer-name (window-buffer (selected-window))))
                  ("a_finished_at_b_quit" . ,(if resp-a-finished "t" "nil")))))))
  (when (functionp resp-orig-command-error)
    (funcall resp-orig-command-error data context caller))
  (when (and (eq (car-safe data) 'quit) (equal resp-mode "coop-quit"))
    (resp-write-whole "quit-reported" "done\n")))

(defun resp-cpu-chunk (seconds)
  (let ((end (+ (float-time) seconds))
        (iters 0))
    (while (< (float-time) end)
      (setq iters (1+ iters)))
    iters))

(defun resp-run-coop-loop (progress max-chunks chunk-sec max-sec ready-name stop-pred)
  (let ((deadline (+ (float-time) max-sec))
        (after-stop 0))
    (while (and (< (car progress) max-chunks)
                (< (float-time) deadline)
                (or (null stop-pred) (< after-stop 2)))
      (setcdr progress (+ (cdr progress) (resp-cpu-chunk chunk-sec)))
      (unless (romacs-yield)
        (error "romacs-yield returned nil"))
      (setcar progress (1+ (car progress)))
      (when (and ready-name (= (car progress) 1))
        (resp-write-whole ready-name "coop\n"))
      (when (and stop-pred (funcall stop-pred))
        (setq after-stop (1+ after-stop))))))

(defun resp-run-resumed-cpu-quit (progress)
  (resp-write-whole "a-sleeping" "sleeping\n")
  (let ((wait-end (+ (float-time) 8.0)))
    (while (and (not resp-b-selected) (< (float-time) wait-end))
      (sleep-for 0.05)))
  (resp-write-whole
   "a-resumed-cpu"
   (resp-kv `(("b_selected_seen" . ,(if resp-b-selected "t" "nil"))
              ("resumed_seq" . ,(resp-next-seq)))))
  ;; Nonyielding stretch long enough for C-g to land while A is executing CPU.
  (setcdr progress (+ (cdr progress) (resp-cpu-chunk 1.5)))
  ;; Then yield explicitly and repeatedly before A finishes so B's quit runs.
  (resp-run-coop-loop progress 60 0.025 2.5 nil (lambda () (> resp-b-quit-count 0)))
  resp-b-selected)

(when (string-prefix-p "browser-" resp-mode)
  (require 'romacs-browser))

(defun resp-browser-open ()
  (let* ((dir (expand-file-name "cef" resp-dir))
         (helper (expand-file-name "test/romacs/lisp/romacs-browser-resources/stub-helper.py"
                                   (getenv "ROMACS_RUNTIME_ROOT")))
         (options (list :cef-path (list dir) :helper helper
                        :profile (expand-file-name "profile" resp-dir))))
    (make-directory dir)
    (dolist (name '("libcef.so" "icudtl.dat" "STUB-SLOW"))
      (write-region "" nil (expand-file-name name dir) nil 'silent))
    (romacs-browser--open "about:blank" 800 600 1.0 t options)))

(defvar resp-page nil)
(defvar resp-loads 0)

(defun resp-browser-event (page type _state)
  (when (and (eq page resp-page) (eq type 'load-finished))
    (setq resp-loads (1+ resp-loads))
    (if (= resp-loads 1)
        (resp-cmd-a)
      (resp-write-whole "second-load" (if resp-a-finished "ordered" "overtook")))))

(defun resp-start-events ()
  (interactive)
  (add-hook 'romacs-browser-page-functions #'resp-browser-event)
  (setq resp-page (resp-browser-open)))

(defun resp-browser (progress)
  (let ((page (or resp-page (resp-browser-open))))
    (resp-write-whole "a-ready" "browser\n")
    (pcase resp-mode
      ("browser-call"
       (let ((answer (romacs-browser-call page "Runtime.evaluate" '(:expression "1+1") 8)))
         (unless (equal 2 (plist-get (plist-get answer :result) :value))
           (error "Wrong browser reply %S" answer))))
      ("browser-load"
       (let ((state (romacs-browser-wait-load page 8)))
         (unless (and (equal (plist-get state :title) "about:blank")
                      (not (plist-get state :dead)) (not (plist-get state :loading)))
           (error "Wrong load result %S" state))))
      ("browser-event"
       ;; Another load finishes while this hook waits on an unanswered call.
       (romacs-browser-navigate page "about:blank#second")
       (condition-case err
           (progn (romacs-browser-call page "Runtime.evaluate"
                                       '(:expression "new Promise(()=>{})" :awaitPromise t) 2)
                  (error "Unexpected reply"))
         (error (unless (string-match-p "Timed out waiting for the browser" (error-message-string err))
                  (signal (car err) (cdr err)))))))
    (setcar progress 1)
    (setcdr progress 1)))

(defun resp-run-mode (progress)
  (cond
   ((string-prefix-p "browser-" resp-mode)
    (resp-browser progress)
    nil)
   ((equal resp-mode "io-order")
    (setcar progress 1)
    (setcdr progress 1)
    (resp-write-whole "a-ready" "io\n")
    (sleep-for 2.0)
    nil)
   ((equal resp-mode "worker-order")
    (let ((job (isolate-spawn
                '(lambda (ready edited)
                   (let ((end (+ (float-time) 6.0)) (n 0))
                     (dotimes (_ 10000) (setq n (1+ n)))
                     (write-region "ready" nil ready nil 'silent)
                     (while (and (not (file-exists-p edited)) (< (float-time) end))
                       (dotimes (_ 10000) (setq n (1+ n))))
                     (if (file-exists-p edited) n 0)))
                (expand-file-name "a-ready" resp-dir)
                (expand-file-name "b-result" resp-dir))))
      (setcdr progress (isolate-await job 9))
      (setcar progress 1))
    nil)
   ((equal resp-mode "coop-order")
    (resp-run-coop-loop progress 120 0.025 4.0 "a-ready" (lambda () resp-b-recorded))
    nil)
   ((equal resp-mode "coop-quit")
    (resp-run-coop-loop progress 200 0.025 5.0 "a-ready" nil)
    nil)
   ((equal resp-mode "resumed-cpu-quit")
    (resp-run-resumed-cpu-quit progress))
   (t
    (error "Unknown ROMACS_RESP_MODE: %S" resp-mode))))

(defun resp-cmd-a ()
  (interactive)
  (let ((resp-a-dyn 'in-a)
        (outcome 'aborted)
        (err-info "none")
        (progress (cons 0 0))
        (b-selected-seen nil)
        (dyn-intact nil)
        (buf-a-ok nil)
        (selected-in-a "")
        (b-text-at-end ""))
    (setq resp-a-finished nil)
    (unwind-protect
        (condition-case err
            (progn
              (insert "A-begin\n")
              (setq b-selected-seen (resp-run-mode progress)
                    dyn-intact (eq resp-a-dyn 'in-a)
                    selected-in-a (buffer-name (window-buffer (selected-window))))
              (insert "A-end\n")
              (setq buf-a-ok (and (eq (current-buffer) resp-buf-a)
                                  (equal (buffer-string) "A-init\nA-begin\nA-end\n"))
                    b-text-at-end (with-current-buffer resp-buf-b (buffer-string))
                    outcome 'finished))
          (quit
           (setq outcome 'quit)
           (signal (car err) (cdr err)))
          (error
           (setq outcome 'error
                 err-info (resp-encode (prin1-to-string err)))
           (signal (car err) (cdr err))))
      (let ((dyn-in-cleanup (symbol-name resp-a-dyn))
            (buf-in-cleanup (buffer-name (current-buffer))))
        (when (equal resp-mode "coop-quit")
          (insert "A-cleanup\n"))
        (setq resp-a-finished t)
        (resp-write-whole
         "a-result"
         (resp-kv
          `(("outcome" . ,(symbol-name outcome))
            ("error" . ,err-info)
            ("a_seq" . ,(resp-next-seq))
            ("chunks" . ,(car progress))
            ("iters" . ,(cdr progress))
            ("b_selected_seen" . ,(if b-selected-seen "t" "nil"))
            ("dyn_intact" . ,(if dyn-intact "t" "nil"))
            ("buf_a_ok" . ,(if buf-a-ok "t" "nil"))
            ("selected_buf_in_a" . ,selected-in-a)
            ("b_text_at_a_end" . ,b-text-at-end)
            ("cleanup_ran" . "t")
            ("dyn_in_cleanup" . ,dyn-in-cleanup)
            ("buf_in_cleanup" . ,buf-in-cleanup))))))))

(defun resp-cmd-sync ()
  (interactive)
  (resp-write-whole
   "sync-done"
   (resp-kv
    `(("selected_buf" . ,(buffer-name (window-buffer (selected-window))))
      ("dyn_after" . ,(symbol-name resp-a-dyn))
      ("quit_flag" . ,(if quit-flag "t" "nil"))
      ("b_kq_pre_count" . ,resp-b-kq-pre-count)
      ("b_quit_count" . ,resp-b-quit-count)
      ("quit_error_count" . ,resp-quit-error-count)
      ("a_text" . ,(resp-encode (with-current-buffer resp-buf-a (buffer-string))))
      ("b_text" . ,(resp-encode (with-current-buffer resp-buf-b (buffer-string))))))))

(defun resp-cmd-exit ()
  (interactive)
  (kill-emacs 0))

(defun resp-setup ()
  (delete-other-windows)
  (setq resp-buf-a (get-buffer-create "*resp-A*")
        resp-buf-b (get-buffer-create "*resp-B*"))
  (with-current-buffer resp-buf-a
    (fundamental-mode)
    (erase-buffer)
    (insert "A-init\n"))
  (with-current-buffer resp-buf-b
    (fundamental-mode)
    (erase-buffer)
    (add-hook 'after-change-functions #'resp-on-b-change nil t))
  (switch-to-buffer resp-buf-a)
  (setq resp-win-a (selected-window)
        resp-win-b (split-window-right))
  (set-window-buffer resp-win-b resp-buf-b)
  (select-window resp-win-a)
  (global-set-key [f7] (if (equal resp-mode "browser-event") #'resp-start-events #'resp-cmd-a))
  (global-set-key [f8] #'resp-cmd-sync)
  (global-set-key [f9] #'resp-cmd-exit)
  (setq command-error-function #'resp-command-error)
  (add-hook 'pre-command-hook #'resp-pre-command)
  (add-hook 'post-command-hook #'resp-post-command)
  (resp-write-whole "ready" (format "%d\n" (frame-pixel-width))))

(run-at-time 0 nil #'resp-setup)
