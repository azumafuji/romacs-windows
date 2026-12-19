;;; warm-restart-tests.el --- A session image's windows laid out again -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
(require 'ert)
(require 'cl-lib)
(require 'warm-restart)

;; What `romacs-startup-progress' keeps: bound here around each restore.
(defvar romacs-progress-state)
(defvar eshell-history-file-name)

(ert-deftest warm-restart-a-rebuilt-buffers-window-has-a-start ()
  ;; A window on a buffer its handler rebuilt (an agent chat, empty until
  ;; shown) is laid out from that buffer's own beginning and point, never
  ;; from no start: `window-state-put' would then leave the window's start
  ;; marker pointing nowhere, and the first `posn-at-point' on it (the
  ;; restore's own warning finding a window for itself) signalled,
  ;; cutting `normal-top-level' short.
  (let ((rebuilt (generate-new-buffer " *rebuilt*")))
    (unwind-protect
        (save-window-excursion
          (with-current-buffer rebuilt (insert "short") (goto-char 3))
          (delete-other-windows)
          (let* ((names (let ((table (make-hash-table :test #'equal)))
                          (puthash "old name" (cons rebuilt t) table)
                          table))
                 ;; The state as the image carried it: the old buffer's name,
                 ;; and the old text's start and point, far past this one's end.
                 (state (progn (set-window-buffer nil rebuilt) (window-state-get nil t)))
                 (carried (cons (car state)
                                (mapcar (lambda (item)
                                          (if (eq (car-safe item) 'buffer)
                                              `(buffer "old name" (start . 4000000) (point . 5859891)
                                                       ,@(cl-remove-if (lambda (p) (memq (car-safe p) '(start point)))
                                                                       (cddr item)))
                                            item))
                                        (cdr state))))
                 (live (cons (car carried) (warm-restart--live-tree (cdr carried) names)))
                 (props (cddr (assq 'buffer (cdr live)))))
            (should (equal (cadr (assq 'buffer (cdr live))) (buffer-name rebuilt)))
            (should (equal (alist-get 'start props) 1))
            (should (equal (alist-get 'point props) 3))
            (set-window-buffer nil (get-buffer-create "*scratch*"))
            (window-state-put live (selected-window) 'safe)
            (should (eq (window-buffer) rebuilt))
            (should (integerp (window-start)))
            (should-not (condition-case err (progn (posn-at-point 1) nil) (error err)))))
      (kill-buffer rebuilt))))

(ert-deftest warm-restart-a-start-restores-once-it-serves ()
  ;; `--restore' at a start applies nothing while the start runs: the
  ;; records come back from the command loop, a turn each, and the
  ;; `restore' step says how far it is, then that it is done.
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-" t))
         (buffer (get-buffer-create "wr-carried"))
         (events nil) image)
    (unwind-protect
        (progn
          (with-current-buffer buffer (text-mode) (insert "carried\n"))
          (setq image (warm-restart-write))
          (kill-buffer buffer)
          (let ((romacs-progress-state nil)
                (status (lambda () (plist-get (alist-get 'restore romacs-progress-state) :status))))
            (should-not (warm-restart-restore-image image t))
            (should-not (get-buffer "wr-carried"))
            (with-timeout (20 (ert-fail "the restore did not end"))
              (while (not (memq 'done events))
                (accept-process-output nil 0.05)
                (cl-pushnew (funcall status) events)))
            (should (memq 'running events))
            (should (string-prefix-p "Session restored" (plist-get (alist-get 'restore romacs-progress-state) :label)))
            (should (equal (with-current-buffer "wr-carried" (buffer-string)) "carried\n"))
            (should (eq (plist-get (alist-get 'restore romacs-progress-state) :status) 'done))))
      (ignore-errors (kill-buffer "wr-carried"))
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-an-edit-made-before-its-turn-is-kept ()
  ;; A start serves while its restore goes on: a file edited here before
  ;; its record's turn keeps the edit, and the carried text goes in a
  ;; buffer beside it, named in the report.
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-" t))
         (file (expand-file-name "edited.txt" warm-restart-directory))
         image)
    (unwind-protect
        (progn
          (with-temp-file file (insert "on disk\n"))
          (with-current-buffer (find-file-noselect file)
            (goto-char (point-max)) (insert "carried edit\n")
            (setq image (warm-restart-write))
            (set-buffer-modified-p nil) (kill-buffer))
          (with-current-buffer (find-file-noselect file)
            (goto-char (point-max)) (insert "edited here first\n"))
          (let ((report (warm-restart-restore-image image)))
            (should (equal (with-current-buffer (get-file-buffer file) (buffer-string)) "on disk\nedited here first\n"))
            (should (equal (with-current-buffer "edited.txt (restored)" (buffer-string)) "on disk\ncarried edit\n"))
            (should (cl-some (lambda (p) (string-match-p "before its turn" (plist-get p :reason)))
                             (plist-get report :problems)))))
      (dolist (name '("edited.txt (restored)"))
        (when (get-buffer name) (kill-buffer name)))
      (when-let* ((b (get-file-buffer file))) (with-current-buffer b (set-buffer-modified-p nil)) (kill-buffer b))
      (delete-directory warm-restart-directory t))))


(ert-deftest warm-restart-unseen-buffers-come-after-the-shown-and-get-their-modes-when-shown ()
  ;; A start's restore brings back the buffers its windows show first and
  ;; lays the windows out; the rest come after, in no mode of their own
  ;; until a window shows them.
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-" t)) (order nil) image)
    (unwind-protect
        (save-window-excursion
          (delete-other-windows)
          (with-current-buffer (get-buffer-create "wr-shown") (text-mode) (insert "shown\n"))
          (with-current-buffer (get-buffer-create "wr-unseen") (emacs-lisp-mode) (insert "(unseen)\n"))
          (set-window-buffer nil "wr-shown")
          (setq image (warm-restart-write))
          (set-window-buffer nil (get-buffer-create "*scratch*"))
          (kill-buffer "wr-shown")
          (kill-buffer "wr-unseen")
          (cl-letf* ((real (symbol-function 'warm-restart--restore-one))
                     ((symbol-function 'warm-restart--restore-one)
                      (lambda (record &rest args)
                        (push (list (plist-get record :name) warm-restart--defer (and (get-buffer "wr-shown")
                                                                                      (eq (window-buffer) (get-buffer "wr-shown"))))
                              order)
                        (apply real record args))))
            (let ((romacs-progress-state nil))
              (warm-restart-restore-image image t)
              (with-timeout (20 (ert-fail "the restore did not end"))
                (while (not (eq (plist-get (alist-get 'restore romacs-progress-state) :status) 'done))
                  (accept-process-output nil 0.05)))))
          (setq order (nreverse order))
          ;; The report times each record's step, and its wait for its turn.
          (let ((steps (cl-remove-if-not (lambda (s) (member (plist-get s :name) '("wr-shown" "wr-unseen")))
                                         (plist-get warm-restart-last-report :steps))))
            (should (equal (mapcar (lambda (s) (list (plist-get s :name) (plist-get s :mode))) steps)
                           '(("wr-shown" text-mode) ("wr-unseen" emacs-lisp-mode))))
            (should (cl-every (lambda (s) (and (>= (plist-get s :wait) 0) (>= (plist-get s :seconds) 0))) steps)))
          (should (equal (assoc "wr-shown" order) '("wr-shown" nil nil)))
          ;; Restored after the windows were laid out, its modes waiting.
          (should (equal (assoc "wr-unseen" order) '("wr-unseen" t t)))
          (should (< (cl-position "wr-shown" order :key #'car :test #'equal)
                     (cl-position "wr-unseen" order :key #'car :test #'equal)))
          (with-current-buffer "wr-unseen"
            (should (eq major-mode 'fundamental-mode))
            (should (equal (buffer-string) "(unseen)\n")))
          ;; The host runs the window change functions before it redisplays.
          (should (memq #'warm-restart--wake-shown (default-value 'window-buffer-change-functions)))
          (set-window-buffer nil "wr-unseen")
          (run-hook-with-args 'window-buffer-change-functions (selected-frame))
          (with-current-buffer "wr-unseen" (should (eq major-mode 'emacs-lisp-mode)))
          (should-not warm-restart--deferred-buffers))
      (ignore-errors (kill-buffer "wr-shown"))
      (ignore-errors (kill-buffer "wr-unseen"))
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-an-unseen-record-waits-while-a-key-does ()
  ;; With a key waiting, an unseen record waits for the editor to be idle;
  ;; then it comes back, and a save gives it its modes first.
  (let ((record (list :id "w" :name "wr-wait" :strategy 'text :blob 0 :mode 'emacs-lisp-mode :point 1
                      :directory default-directory))
        (buffers (make-hash-table :test #'equal)) (idle nil) (next nil) (romacs-progress-state nil))
    (unwind-protect
        (cl-letf (((symbol-function 'run-with-idle-timer) (lambda (&rest args) (push args idle) nil))
                  ((symbol-function 'run-at-time) (lambda (&rest args) (push args next) nil)))
          (cl-letf (((symbol-function 'input-pending-p) (lambda (&rest _) t)))
            (warm-restart--step-unseen "image" (float-time) nil ["(wait)\n"] (list record) (list record) 0 buffers nil))
          (should-not (get-buffer "wr-wait"))
          (should (eq (nth 2 (car idle)) #'warm-restart--step-unseen))
          (cl-letf (((symbol-function 'input-pending-p) (lambda (&rest _) nil)))
            (warm-restart--step-unseen "image" (float-time) nil ["(wait)\n"] (list record) (list record) 0 buffers nil))
          (should (eq (nth 2 (car next)) #'warm-restart--step-unseen))
          (with-current-buffer "wr-wait"
            (should (eq major-mode 'fundamental-mode))
            (should (equal (buffer-string) "(wait)\n"))
            (run-hooks 'before-save-hook)
            (should (eq major-mode 'emacs-lisp-mode))))
      (ignore-errors (kill-buffer "wr-wait")))))

(ert-deftest warm-restart-an-unseen-file-visits-in-no-mode-until-shown ()
  ;; An unseen file is visited with its own mode, local variables and
  ;; `find-file-hook' waiting too; waking it runs them, then its record's.
  (let* ((dir (make-temp-file "romacs-wr-file-" t)) (file (expand-file-name "wake.el" dir)) (ran nil)
         (find-file-hook (list (lambda () (push (buffer-name) ran))))
         (record (list :id "f" :name "wake.el" :strategy 'file :file file :mode 'emacs-lisp-mode :point 1 :directory dir)))
    (unwind-protect
        (progn
          (write-region "(wake)\n" nil file nil 'silent)
          (let ((warm-restart--defer t) (warm-restart--problems nil))
            (warm-restart--restore-buffer record [] (make-hash-table :test #'equal)))
          (with-current-buffer (get-file-buffer file)
            (should (eq major-mode 'fundamental-mode))
            (should-not ran)
            (warm-restart--wake (current-buffer))
            (should (eq major-mode 'emacs-lisp-mode))
            (should (equal ran '("wake.el")))
            (should-not warm-restart--deferred)))
      (ignore-errors (kill-buffer (get-file-buffer file)))
      (delete-directory dir t))))

(ert-deftest warm-restart-a-waking-file-asks-nothing ()
  ;; Woken on an idle timer, no one is there to answer: a hook's question
  ;; signals rather than waiting in the minibuffer, and the record's own
  ;; modes still come when that signal escapes the hook.
  (let* ((dir (make-temp-file "romacs-wr-file-" t)) (file (expand-file-name "ask.txt" dir)) (asked nil)
         (find-file-hook (list (lambda ()
                                 (condition-case nil (yes-or-no-p "Follow? ")
                                   (inhibited-interaction (push 'inhibited asked))))
                               (lambda () (yes-or-no-p "Again? "))))
         (record (list :id "a" :name "ask.txt" :strategy 'file :file file :mode 'emacs-lisp-mode :point 1 :directory dir)))
    (unwind-protect
        (progn
          (write-region "text\n" nil file nil 'silent)
          (let ((warm-restart--defer t) (warm-restart--problems nil))
            (warm-restart--restore-buffer record [] (make-hash-table :test #'equal)))
          (with-current-buffer (get-file-buffer file)
            ;; The real question when it would signal; one that would wait
            ;; on the batch's stdin is recorded instead.
            (cl-letf* ((ask (symbol-function 'yes-or-no-p))
                       ((symbol-function 'yes-or-no-p)
                        (lambda (prompt) (if inhibit-interaction (funcall ask prompt) (push prompt asked) nil)))
                       ;; ERT's own debugger would take the demoted error.
                       (debug-on-error nil))
              (warm-restart--wake (current-buffer)))
            (should (equal asked '(inhibited)))
            (should (eq major-mode 'emacs-lisp-mode))))
      (when-let* ((buffer (get-file-buffer file))) (kill-buffer buffer))
      (delete-directory dir t))))

;; A file in a fresh Git work tree, and a link to it from outside.
(defun warm-restart-test--link-into-git (target link)
  "Track TARGET in a new Git work tree in its directory, and make LINK, a
file outside it, a symbolic link to TARGET."
  (write-region "(real)\n" nil target nil 'silent)
  (let ((default-directory (file-name-directory target)))
    (should (zerop (call-process "git" nil nil nil "init" "-q")))
    (should (zerop (call-process "git" nil nil nil "add" (file-name-nondirectory target)))))
  (make-symbolic-link target link))

(ert-deftest warm-restart-a-link-into-git-keeps-its-name ()
  ;; A link into a Git work tree, with `vc-follow-symlinks' at `ask',
  ;; restored shown or woken from unseen, neither asks (the live hang:
  ;; `vc-refresh-state' waited in `yes-or-no-p' on the wake's idle timer;
  ;; shown, the question signalled and the buffer was lost) nor follows:
  ;; it stays the file its image names.
  (skip-unless (executable-find "git"))
  (dolist (defer '(nil t))
    (let* ((repo (make-temp-file "romacs-wr-repo-" t)) (dir (make-temp-file "romacs-wr-link-" t))
           (target (expand-file-name "real.el" repo)) (link (expand-file-name "link.el" dir))
           (record (list :id "k" :name "link.el" :strategy 'file :file link :mode 'emacs-lisp-mode :point 1
                         :directory dir))
           (vc-follow-symlinks 'ask) (noninteractive nil) (asked nil))
      (unwind-protect
          (cl-letf (((symbol-function 'yes-or-no-p) (lambda (prompt) (push prompt asked) nil)))
            (warm-restart-test--link-into-git target link)
            (let ((warm-restart--defer defer))
              (should-not (warm-restart--restore-one record [] (make-hash-table :test #'equal))))
            (let ((buffer (get-file-buffer link)))
              (should buffer)
              (should (eq (and (buffer-local-value 'warm-restart--deferred buffer) t) defer))
              (warm-restart--wake buffer)
              (should-not asked)
              (with-current-buffer buffer
                (should (equal buffer-file-name link))
                (should (eq major-mode 'emacs-lisp-mode))
                (should-not warm-restart--deferred))))
        (dolist (file (list link target))
          (when-let* ((buffer (get-file-buffer file))) (kill-buffer buffer)))
        (delete-directory dir t)
        (delete-directory repo t)))))

(ert-deftest warm-restart-a-woken-file-a-hook-replaces-leaves-the-other-alone ()
  ;; A file hook that puts another buffer in the waking one's place, as
  ;; `vc-follow-link' does with `vc-follow-symlinks' at t, leaves that other
  ;; buffer's mode and modified flag alone, even when a later hook signals:
  ;; the record's modes were the killed buffer's.
  (let* ((dir (make-temp-file "romacs-wr-file-" t)) (file (expand-file-name "wake.txt" dir))
         (other (generate-new-buffer " *warm-restart-other*"))
         (find-file-hook (list (lambda () (let ((this (current-buffer))) (set-buffer other) (kill-buffer this)))
                               (lambda () (error "A later hook"))))
         (record (list :id "r" :name "wake.txt" :strategy 'file :file file :mode 'emacs-lisp-mode :point 1 :directory dir)))
    (unwind-protect
        (progn
          (write-region "text\n" nil file nil 'silent)
          (with-current-buffer other (text-mode) (insert "edited"))
          (let ((warm-restart--defer t) (warm-restart--problems nil))
            (warm-restart--restore-buffer record [] (make-hash-table :test #'equal)))
          (let ((buffer (get-file-buffer file))
                ;; ERT's own debugger would take the demoted error.
                (debug-on-error nil))
            (warm-restart--wake buffer)
            (should-not (buffer-live-p buffer)))
          (with-current-buffer other
            (should (eq major-mode 'text-mode))
            (should (buffer-modified-p))))
      (when-let* ((buffer (get-file-buffer file))) (kill-buffer buffer))
      (kill-buffer other)
      (delete-directory dir t))))

(ert-deftest warm-restart-an-unseen-file-wakes-whole-when-a-visit-finds-it ()
  ;; Found by a visit, as an agenda finds its files: woken first, its whole
  ;; text read for its local variables, its narrowing kept.
  (let* ((dir (make-temp-file "romacs-wr-file-" t)) (file (expand-file-name "local.txt" dir))
         (record (list :id "l" :name "local.txt" :strategy 'file :file file :mode 'text-mode :point 1
                       :narrowing '(1 . 5) :directory dir)))
    (unwind-protect
        (progn
          (write-region "body\n\n;; Local Variables:\n;; fill-column: 42\n;; End:\n" nil file nil 'silent)
          (let ((warm-restart--defer t) (warm-restart--problems nil))
            (warm-restart--restore-buffer record [] (make-hash-table :test #'equal)))
          (with-current-buffer (get-file-buffer file)
            (should (eq major-mode 'fundamental-mode))
            (should (= (point-max) 5))
            (should (eq (find-file-noselect file) (current-buffer)))
            (should (eq major-mode 'text-mode))
            (should (= fill-column 42))
            (should (= (point-max) 5))))
      (ignore-errors (kill-buffer (get-file-buffer file)))
      (delete-directory dir t))))

(ert-deftest warm-restart-a-modified-unseen-file-has-its-modes-and-asks-its-lock ()
  ;; A modified file, which a save may write, is not left without its
  ;; modes; its first edit locks its file, whenever it comes.
  (let* ((dir (make-temp-file "romacs-wr-file-" t)) (file (expand-file-name "mod.el" dir))
         (record (list :id "m" :name "mod.el" :strategy 'file :file file :mode 'emacs-lisp-mode :point 1
                       :blob 0 :modified t :directory dir)))
    (unwind-protect
        (progn
          (write-region "(old)\n" nil file nil 'silent)
          (let ((warm-restart--defer t) (warm-restart--problems nil))
            (warm-restart--restore-buffer record ["(new)\n"] (make-hash-table :test #'equal)))
          (with-current-buffer (get-file-buffer file)
            (should (eq major-mode 'emacs-lisp-mode))
            (should-not warm-restart--deferred)
            (should (buffer-modified-p))
            (should (equal (buffer-string) "(new)\n"))
            (should (local-variable-p 'warm-restart-lock-pending))))
      (ignore-errors (with-current-buffer (get-file-buffer file) (set-buffer-modified-p nil) (kill-buffer)))
      (delete-directory dir t))))

(ert-deftest warm-restart-a-clean-file-gone-from-disk-is-reported-not-restored-empty ()
  ;; A clean file's record carries no text: deleted before the restore, it
  ;; comes back as no buffer and a problem naming it, never an empty clean
  ;; buffer that passes for the file.
  (let* ((dir (make-temp-file "romacs-wr-file-" t)) (file (expand-file-name "gone.txt" dir))
         (record (list :id "g" :name "gone.txt" :strategy 'file :file file :mode 'text-mode :point 5
                       :directory dir))
         (warm-restart--problems nil))
    (unwind-protect
        (progn
          (warm-restart--restore-buffer record [] (make-hash-table :test #'equal))
          (should-not (get-file-buffer file))
          (should-not (get-buffer "gone.txt"))
          (should (equal (plist-get (car warm-restart--problems) :buffer) "gone.txt"))
          (should (string-match-p "no longer exists" (plist-get (car warm-restart--problems) :reason))))
      (ignore-errors (kill-buffer (get-file-buffer file)))
      (delete-directory dir t))))

(ert-deftest warm-restart-a-clean-file-gone-from-disk-but-open-is-reused ()
  ;; Its file gone, a clean file still open here keeps its text: the
  ;; restore reuses that buffer, so a view indirect on it comes back too.
  (let* ((dir (make-temp-file "romacs-wr-file-" t)) (file (expand-file-name "open.txt" dir))
         (record (list :id "o" :name "open.txt" :strategy 'file :file file :mode 'text-mode :point 1
                       :directory dir))
         (view (list :id "v" :name "open.txt<view>" :strategy 'indirect :base "o" :mode 'text-mode
                     :point 1 :directory dir))
         (buffers (make-hash-table :test #'equal))
         (warm-restart--problems nil))
    (unwind-protect
        (progn
          (write-region "kept text\n" nil file nil 'silent)
          (let ((base (find-file-noselect file)))
            (delete-file file)
            (warm-restart--restore-buffer record [] buffers)
            (warm-restart--restore-buffer view [] buffers)
            (should (eq (gethash "o" buffers) base))
            (should (equal (with-current-buffer base (buffer-string)) "kept text\n"))
            (should (eq (buffer-base-buffer (gethash "v" buffers)) base))
            (should-not warm-restart--problems)))
      (ignore-errors (kill-buffer (gethash "v" buffers)))
      (ignore-errors (kill-buffer (get-file-buffer file)))
      (delete-directory dir t))))

(ert-deftest warm-restart-a-clean-file-open-only-through-a-dangling-alias-is-reported ()
  ;; Open only through a symlink whose target is gone: the visit would not
  ;; reuse that buffer, so the file is reported, never made empty.
  (let* ((dir (make-temp-file "romacs-wr-file-" t)) (file (expand-file-name "target.txt" dir))
         (alias (expand-file-name "alias.txt" dir))
         (record (list :id "t" :name "target.txt" :strategy 'file :file file :mode 'text-mode :point 1
                       :directory dir))
         (find-file-visit-truename nil)
         (warm-restart--problems nil))
    (unwind-protect
        (progn
          (write-region "aliased\n" nil file nil 'silent)
          (make-symbolic-link file alias)
          (find-file-noselect alias)
          (delete-file file)
          (warm-restart--restore-buffer record [] (make-hash-table :test #'equal))
          (should-not (get-file-buffer file))
          (should (equal (plist-get (car warm-restart--problems) :buffer) "target.txt")))
      (ignore-errors (kill-buffer (get-file-buffer alias)))
      (ignore-errors (kill-buffer (get-file-buffer file)))
      (delete-directory dir t))))

(ert-deftest warm-restart-a-window-laid-out-early-gets-its-history-back ()
  ;; Its windows laid out before every buffer was back: once they are, each
  ;; window's earlier buffers come back after those shown in it since.
  (let ((back (get-buffer-create "wr-history")) (names (make-hash-table :test #'equal)))
    (unwind-protect
        (save-window-excursion
          (with-current-buffer back (insert "history"))
          (puthash "old history" (cons back nil) names)
          (let ((warm-restart--histories (list (list (selected-window) '(("old history" 1 3) ("gone" 1 1)) nil))))
            (warm-restart--restore-histories names))
          (should (eq (car (car (window-prev-buffers))) back))
          (should (= (marker-position (nth 2 (car (window-prev-buffers)))) 3)))
      (kill-buffer back))))

(ert-deftest warm-restart-a-layout-put-again-keeps-its-histories ()
  ;; A layout put again (the frame resized before the first command) after
  ;; every buffer is back gives its new windows their histories at once.
  (let ((back (get-buffer-create "wr-again")) (names (make-hash-table :test #'equal)))
    (unwind-protect
        (save-window-excursion
          (delete-other-windows)
          (with-current-buffer back (insert "again"))
          (puthash "old again" (cons back nil) names)
          (let* ((state (window-state-get (frame-root-window) t))
                 (leaf (cdr state))
                 (saved (cons (car state) (cons 'leaf (cons '(prev-buffers ("old again" 1 4)) (cdr leaf)))))
                 (warm-restart--history-names names) (warm-restart--histories nil))
            (should (eq (car leaf) 'leaf))
            (warm-restart--put-noted (selected-frame) state saved)
            (should (eq (car (car (window-prev-buffers (frame-first-window)))) back))
            (should-not warm-restart--histories)))
      (kill-buffer back))))

(ert-deftest warm-restart-a-target-through-a-link-restarts-into-its-build ()
  ;; A restart into an installer's `current' link runs the build the link
  ;; names, its runtime root that build's true name: the spelling a
  ;; launcher that resolves the link prebuilt its worlds for, and one a
  ;; later install's move of the link leaves alone.
  (let* ((dir (file-truename (make-temp-file "warm-restart-target-" t)))
         (build (expand-file-name "build-1" dir))
         (link (expand-file-name "current" dir)))
    (unwind-protect
        (progn
          (make-directory (expand-file-name "etc" build) t)
          (let ((binary (expand-file-name "romacs-vm-gui" build)))
            (write-region "" nil binary nil 'silent)
            (set-file-modes binary #o755))
          (make-symbolic-link build link)
          (pcase-let ((`((,binary . ,_) ,root) (warm-restart--target link)))
            (should (equal binary (expand-file-name "romacs-vm-gui" build)))
            (should (equal root (concat "ROMACS_RUNTIME_ROOT=" build)))))
      (delete-directory dir t))))

(ert-deftest warm-restart-a-request-waits-for-what-its-obstacle-functions-name ()
  ;; Work a restart must not cut short (agent records still being
  ;; written) holds a request back without blocking: it is retried until
  ;; the function names nothing.
  (let ((pending 2) (warm-restart-obstacle-functions nil))
    (add-hook 'warm-restart-obstacle-functions
              (lambda () (and (> pending 0) (list (format "%d agent records not yet written" pending)))))
    (add-hook 'warm-restart-obstacle-functions #'ignore)
    (cl-letf (((symbol-function 'current-idle-time) (lambda () '(0 1 0 0)))
              ((symbol-function 'warm-restart-plan) (lambda () nil)))
      (should (equal (warm-restart--obstacles (list :force t)) '("2 agent records not yet written")))
      (setq pending 0)
      (should-not (warm-restart--obstacles (list :force t))))))

;; What the handover hooks do while they wait (timers and process output
;; run) is in the plan the image is written from.
(defun warm-restart-test--restart-with-hook (hook &optional answer)
  "`romacs-restart' with HOOK on the handover hooks: the plan it writes, or
nil when it refused first.  ANSWER, when given, answers its questions
(called with each prompt) and the restart is not forced."
  (let ((warm-restart-before-handover-functions (list hook)) (written nil))
    (cl-letf (((symbol-function 'warm-restart-write)
               (lambda (plan &rest _) (setq written plan) (throw 'warm-restart-test-written nil)))
              ((symbol-function 'yes-or-no-p) (or answer (symbol-function 'yes-or-no-p))))
      (catch 'warm-restart-test-written (romacs-restart (not answer))))
    written))

(ert-deftest warm-restart-plan-is-made-after-the-handover-hooks ()
  (let ((name (generate-new-buffer-name "warm-restart-made-during-handover")))
    (unwind-protect
        (let ((plan (warm-restart-test--restart-with-hook
                     (lambda () (with-current-buffer (get-buffer-create name) (insert "made while draining"))))))
          (should (member name (mapcar (lambda (e) (plist-get e :name)) (plist-get plan :buffers)))))
      (when (get-buffer name) (kill-buffer name)))))

(ert-deftest warm-restart-refuses-a-buffer-the-handover-hooks-blocked ()
  (let ((name (generate-new-buffer-name "warm-restart-blocked-during-handover")))
    (unwind-protect
        (let ((err (should-error
                    (warm-restart-test--restart-with-hook
                     (lambda () (with-current-buffer (get-buffer-create name)
                                  (setq-local warm-restart-blocker-functions
                                              (list (lambda () "busy for the test"))))))
                    :type 'user-error)))
          (should (string-match-p "Cannot restart now: .*busy for the test" (cadr err))))
      (when (get-buffer name) (kill-buffer name)))))

;; A question waits for its answer, as the hooks do: what is made or
;; started meanwhile is asked about or carried too.
(ert-deftest warm-restart-asks-about-a-process-that-took-an-asked-name ()
  (let* ((name "warm-restart-test-renamed")
         (first (make-pipe-process :name name :noquery nil))
         (second nil) (prompts nil))
    (unwind-protect
        (progn
          (warm-restart-test--restart-with-hook
           (lambda () (delete-process first) (setq second (make-pipe-process :name name :noquery nil)))
           (lambda (prompt) (push prompt prompts) t))
          (should (equal (process-name second) name))
          (should (= 2 (cl-count-if (lambda (prompt) (string-search name prompt)) prompts))))
      (dolist (process (list first second))
        (when (and process (process-live-p process)) (delete-process process))))))

(ert-deftest warm-restart-plans-again-after-a-question-that-waited ()
  (let ((name "warm-restart-test-asked")
        (buffer-name (generate-new-buffer-name "warm-restart-made-while-asking"))
        (process nil))
    (unwind-protect
        (let ((plan (warm-restart-test--restart-with-hook
                     (lambda () (setq process (make-pipe-process :name name :noquery nil)))
                     (lambda (prompt) (when (string-search name prompt) (get-buffer-create buffer-name)) t))))
          (should (member buffer-name (mapcar (lambda (e) (plist-get e :name)) (plist-get plan :buffers)))))
      (when (and process (process-live-p process)) (delete-process process))
      (when (get-buffer buffer-name) (kill-buffer buffer-name)))))

;; An owner restart (11-18) named 24 dropped buffers "unsaved text not
;; carried" that held nothing typed: mail views and the agent board.
(ert-deftest warm-restart-unsaved-text-is-typed-text-not-a-filled-view ()
  "A read-only view its package fills, and a process's output, are
modified but hold nothing typed: the plan does not count them unsaved.
Input typed after a comint buffer's process mark, narrowed or not, and
typed text in a buffer left out of images, are.  A comint buffer goes as
its whole transcript, live process or not, input typed and all; a
process whose mark is not placed yet does not stop the plan."
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-" t))
         (view (generate-new-buffer "*wr-notmuch-search*"))
         (output (generate-new-buffer "wr-process-output"))
         (typing (generate-new-buffer "wr-process-typing"))
         (term (generate-new-buffer "wr-process-term"))
         (unplaced (generate-new-buffer "wr-process-unplaced"))
         (draft (generate-new-buffer "wr-draft-left-out"))
         (file (find-file-noselect (expand-file-name "kept.txt" warm-restart-directory)))
         (processes nil))
    (unwind-protect
        (progn
          ;; A mail search: read-only, filled by its package, rebuilt by it.
          (with-current-buffer view
            (special-mode)
            (setq-local warm-restart-regenerable "mail view; its package reopens it")
            (let ((inhibit-read-only t)) (insert "Thread one\nThread two\n"))
            (should (buffer-modified-p)))
          ;; Process buffers, output before the mark.  In a comint mode the
          ;; mark ends the output: one has input typed after it, not yet
          ;; sent, and is narrowed to the output.  A non-comint buffer's
          ;; text after its mark is the process's (a terminal's cursor).
          (dolist (buffer (list output typing term))
            (with-current-buffer buffer
              (unless (eq buffer term) (comint-mode))
              (let ((process (make-pipe-process :name "wr-output" :buffer buffer :noquery t)))
                (push process processes)
                (goto-char (process-mark process))
                (insert "output from the process\n$ ")
                (set-marker (process-mark process) (point)))))
          (with-current-buffer typing
            (goto-char (point-max))
            (insert "ls -l")
            (narrow-to-region (point-min) (process-mark (get-buffer-process typing))))
          (with-current-buffer term (goto-char (point-max)) (insert "prompt redrawn"))
          ;; A process whose mark is not placed, its writable buffer edited.
          (with-current-buffer unplaced
            (comint-mode)
            (let ((process (make-pipe-process :name "wr-unplaced" :buffer unplaced :noquery t)))
              (push process processes)
              (set-marker (process-mark process) nil))
            (insert "typed before any output"))
          ;; Typed text in a buffer that never goes into an image.
          (with-current-buffer draft
            (setq-local warm-restart-left-out "kept off the disk")
            (insert "typed by hand"))
          ;; A file left out the same way, edited, then made read-only.
          (with-current-buffer file
            (setq-local warm-restart-left-out "kept off the disk")
            (insert "typed into a file")
            (read-only-mode 1))
          (let* ((plan (warm-restart-plan))
                 (entry (lambda (buffer) (seq-find (lambda (e) (eq (plist-get e :buffer) buffer)) (plist-get plan :buffers)))))
            (should (plist-get (funcall entry view) :modified))
            (should-not (plist-get (funcall entry view) :unsaved))
            (should-not (plist-get (funcall entry output) :unsaved))
            (should (plist-get (funcall entry typing) :unsaved))
            (should-not (plist-get (funcall entry term) :unsaved))
            (should (plist-get (funcall entry unplaced) :unsaved))
            (should (plist-get (funcall entry draft) :unsaved))
            (should (plist-get (funcall entry file) :unsaved)))
          (let* ((image (warm-restart-write))
                 (form (car (warm-restart--read image)))
                 (lost (plist-get form :lost))
                 (named (lambda (buffer) (seq-find (lambda (e) (equal (plist-get e :buffer) (buffer-name buffer))) lost))))
            (should (equal (funcall named view)
                           (list :buffer (buffer-name view) :reason "mail view; its package reopens it")))
            (dolist (buffer (list output typing unplaced))
              (should (seq-find (lambda (r) (equal (plist-get r :companion) (buffer-name buffer))) (plist-get form :buffers))))
            (let ((typed (seq-find (lambda (r) (equal (plist-get r :companion) (buffer-name typing))) (plist-get form :buffers))))
              (should (string-search "ls -l" (aref (cdr (warm-restart--read image)) (plist-get typed :blob)))))
            (should (funcall named term))
            (should (equal (funcall named draft)
                           (list :buffer (buffer-name draft) :reason "kept off the disk" :unsaved t)))
            (should (equal (funcall named file)
                           (list :buffer (buffer-name file) :reason "kept off the disk" :unsaved t)))))
      (mapc #'delete-process processes)
      (dolist (buffer (list view output typing term unplaced draft file))
        (when (buffer-live-p buffer)
          (with-current-buffer buffer (set-buffer-modified-p nil))
          (kill-buffer buffer)))
      (delete-directory warm-restart-directory t))))

;; A restored eshell read its whole transcript as one command at RET: a
;; command line in it could run again (11-18).
(defvar warm-restart-tests--ran nil "Set by a command a restored shell must not run.")

(ert-deftest warm-restart-a-shell-comes-back-as-its-transcript ()
  "An eshell buffer's transcript, a command line in it and one typed and
not sent, comes back as inert text, eagerly or unseen and woken: RET in
it runs nothing, nor does a new eshell opened afterwards."
  (require 'eshell)
  (dolist (startup '(nil t))
    (let* ((warm-restart-directory (make-temp-file "romacs-wr-" t))
           (eshell-buffer-name (generate-new-buffer-name "*wr-eshell*"))
           (eshell-history-file-name nil)
           (shell (eshell))
           image)
      (unwind-protect
          (save-window-excursion
            (with-current-buffer shell
              (goto-char (point-max))
              (insert "(setq warm-restart-tests--ran 'transcript)")
              (eshell-send-input)
              (goto-char (point-max))
              (insert "(setq warm-restart-tests--ran 'pending)"))
            ;; The fixture works: the command it sent ran.
            (should (eq warm-restart-tests--ran 'transcript))
            (setq warm-restart-tests--ran nil)
            (set-window-buffer nil (get-buffer-create "*scratch*"))
            (setq image (warm-restart-write))
            ;; Written as its transcript: an older reader restoring a rollback
            ;; brings it back inert too.
            (let ((record (seq-find (lambda (r) (equal (plist-get r :companion) eshell-buffer-name))
                                    (plist-get (car (warm-restart--read image)) :buffers))))
              (should (equal (plist-get record :name) (concat eshell-buffer-name " (transcript)")))
              (should (eq (plist-get record :mode) 'fundamental-mode))
              (should-not (plist-get record :minor-modes))
              (should (equal (mapcar #'car (plist-get record :locals)) '(header-line-format))))
            (let ((kill-buffer-query-functions nil)) (kill-buffer shell))
            (let ((romacs-progress-state nil))
              (if (not startup)
                  (warm-restart-restore-image image)
                (warm-restart-restore-image image t)
                (with-timeout (20 (ert-fail "the restore did not end"))
                  (while (not (eq (plist-get (alist-get 'restore romacs-progress-state) :status) 'done))
                    (accept-process-output nil 0.05)))
                ;; Unseen, its modes wait; shown, it wakes as its transcript.
                (set-window-buffer nil (concat eshell-buffer-name " (transcript)"))
                (run-hook-with-args 'window-buffer-change-functions (selected-frame))))
            (with-current-buffer (concat eshell-buffer-name " (transcript)")
              (should (eq major-mode 'fundamental-mode))
              (should (string-match-p "eshell-mode" (format "%s" header-line-format)))
              (should (string-search "(setq warm-restart-tests--ran 'transcript)" (buffer-string)))
              (should (string-search "(setq warm-restart-tests--ran 'pending)" (buffer-string)))
              (goto-char (point-max))
              (call-interactively (key-binding (kbd "RET")))
              ;; Point before the line never sent, as a user may leave it.
              (goto-char (point-min))
              (search-forward "'pending)")
              (goto-char (match-beginning 0)))
            (should-not warm-restart-tests--ran)
            ;; A new eshell makes a buffer of its own, never one over the
            ;; transcript, and runs nothing it did not get.
            (let ((transcript (get-buffer (concat eshell-buffer-name " (transcript)"))))
              (with-current-buffer (eshell)
                (should-not (eq (current-buffer) transcript))
                (should-not (string-search "'pending)" (buffer-string)))
                (goto-char (point-max))
                (eshell-send-input)))
            (should-not warm-restart-tests--ran))
        (let ((kill-buffer-query-functions nil))
          (dolist (name (list eshell-buffer-name (concat eshell-buffer-name " (transcript)")))
            (when (get-buffer name) (kill-buffer name))))
        (setq warm-restart-tests--ran nil)
        (delete-directory warm-restart-directory t)))))

(defun warm-restart-tests--restore-older (records blobs &optional defer)
  "Restore RECORDS, as an image written before shells were carried as
transcripts holds them, with BLOBS, as the restore does: prepared first."
  (let ((warm-restart--defer defer) (buffers (make-hash-table :test #'equal)) problems)
    (dolist (record (warm-restart--prepare (list :schema warm-restart--schema :buffers records)) problems)
      (setq problems (append problems (warm-restart--restore-one record blobs buffers))))))

;; An image written before shells were carried as transcripts names a
;; shell's mode: the restore still brings it back inert, eagerly or woken,
;; and a shell mode whose library only the restore loads is known too.
;; A shell mode's desktop handler is never bypassed.
(ert-deftest warm-restart-an-older-image-s-shell-comes-back-as-its-transcript ()
  (let* ((dir (make-temp-file "romacs-wr-shell-" t))
         (library (expand-file-name "wr-test-repl.el" dir))
         (text "$ (setq warm-restart-tests--ran 'transcript)\n$ (setq warm-restart-tests--ran 'pending)")
         (blobs (vector text))
         (record (lambda (name mode &optional library)
                   (list :id name :name name :strategy 'text :mode mode :library library :blob 0
                         :point (1+ (length text)) :directory dir :minor-modes '(visual-line-mode)
                         :locals '((fill-column . 33))))))
    (with-temp-file library
      (insert "(require 'eshell)\n(define-derived-mode wr-test-repl-mode eshell-mode \"Repl\")\n(provide 'wr-test-repl)\n"))
    (unwind-protect
        (progn
          (dolist (defer '(nil t))
            (dolist (case `(("wr-old-eshell" eshell-mode nil) ("wr-old-repl" wr-test-repl-mode ,(file-name-sans-extension library))))
              (when (fboundp 'wr-test-repl-mode) (fmakunbound 'wr-test-repl-mode))
              (setq features (delq 'wr-test-repl features))
              (warm-restart-tests--restore-older (list (funcall record (car case) (nth 1 case) (nth 2 case))) blobs defer)
              ;; Under the transcript's name from the start, unseen or not: no
              ;; shell can take it before it wakes.  The derived mode's library,
              ;; not loaded before, is loaded to know it.
              (should-not (get-buffer (car case)))
              (let ((buffer (get-buffer (concat (car case) " (transcript)"))))
                (should buffer)
                (when defer (warm-restart--wake buffer)))
              (with-current-buffer (concat (car case) " (transcript)")
                (should (eq major-mode 'fundamental-mode))
                (should (string-match-p (symbol-name (nth 1 case)) (format "%s" header-line-format)))
                (should-not visual-line-mode)
                (should-not (local-variable-p 'fill-column))
                (should (equal (buffer-string) text))
                (goto-char (point-max))
                (call-interactively (key-binding (kbd "RET"))))
              (should-not warm-restart-tests--ran)
              (kill-buffer (concat (car case) " (transcript)"))))
          ;; A shell mode with its own desktop handler restores through it.
          (define-derived-mode warm-restart-tests--handled-shell-mode comint-mode "Handled")
          (let ((desktop-buffer-mode-handlers
                 (cons (cons 'warm-restart-tests--handled-shell-mode
                             (lambda (_file name misc)
                               (with-current-buffer (get-buffer-create name)
                                 (warm-restart-tests--handled-shell-mode)
                                 (insert misc)
                                 (current-buffer))))
                       desktop-buffer-mode-handlers))
                (warm-restart--problems nil))
            (warm-restart--restore-buffer
             (list :id "h" :name "wr-handled-shell" :strategy 'handler :mode 'warm-restart-tests--handled-shell-mode
                   :misc "draft kept by its handler" :point 1 :directory dir)
             [] (make-hash-table :test #'equal))
            (with-current-buffer "wr-handled-shell"
              (should (eq major-mode 'warm-restart-tests--handled-shell-mode))
              (should (equal (buffer-string) "draft kept by its handler")))))
      (dolist (name '("wr-old-eshell" "wr-old-repl" "wr-old-eshell (transcript)" "wr-old-repl (transcript)" "wr-handled-shell"))
        (when (get-buffer name) (kill-buffer name)))
      (setq warm-restart-tests--ran nil)
      (delete-directory dir t))))

(ert-deftest warm-restart-a-transcript-s-windows-follow-its-name ()
  ;; A window on a shell, and one that showed it before, show its
  ;; transcript, which the image names apart from the shell.
  (should (equal (warm-restart--renamed-in
                  '((leaf (buffer "*sh*" (point . 9) (start . 1)) (prev-buffers ("*sh*" 1 9) ("notes" 1 1)))
                    (leaf (buffer "notes" (point . 1)) (next-buffers ("*sh*" 1 3))))
                  '(("*sh*" . "*sh* (transcript)")))
                 '((leaf (buffer "*sh* (transcript)" (point . 9) (start . 1))
                         (prev-buffers ("*sh* (transcript)" 1 9) ("notes" 1 1)))
                   (leaf (buffer "notes" (point . 1)) (next-buffers ("*sh* (transcript)" 1 3))))))
  (should (equal (warm-restart--transcript-name "*sh*" (lambda (n) (member n '("*sh* (transcript)"))))
                 "*sh* (transcript)<2>")))

(ert-deftest warm-restart-an-older-shell-record-leaves-a-live-shell-be ()
  ;; A live, unmodified eshell of the name an older image's eshell record
  ;; names stays the user's shell: the transcript gets a buffer of its own.
  (require 'eshell)
  (let* ((eshell-buffer-name (generate-new-buffer-name "*wr-live-eshell*"))
         (eshell-history-file-name nil)
         (live (eshell))
         (text "$ (setq warm-restart-tests--ran 'pending)")
         (record (list :id "e" :name eshell-buffer-name :strategy 'text :mode 'eshell-mode :blob 0
                       :point (1+ (length text)) :directory default-directory)))
    (unwind-protect
        (progn
          (with-current-buffer live (set-buffer-modified-p nil))
          (warm-restart-tests--restore-older (list record) (vector text))
          (with-current-buffer live
            (should (eq major-mode 'eshell-mode))
            (should-not (string-search "'pending)" (buffer-string))))
          (with-current-buffer (concat eshell-buffer-name " (transcript)")
            (should (eq major-mode 'fundamental-mode))
            (should (equal (buffer-string) text))))
      (let ((kill-buffer-query-functions nil))
        (dolist (name (list eshell-buffer-name (concat eshell-buffer-name " (transcript)")))
          (when (get-buffer name) (kill-buffer name)))))))

(define-derived-mode warm-restart-tests--plain-shell-mode comint-mode "Plain shell")

(ert-deftest warm-restart-a-file-in-a-shell-mode-is-written-as-its-transcript ()
  (let* ((dir (make-temp-file "romacs-wr-shellfile-" t))
         (warm-restart-directory dir)
         (buffer (find-file-noselect (expand-file-name "session.log" dir)))
         (saved (progn (write-region "$ saved\n" nil (expand-file-name "saved.log" dir) nil 'silent)
                       (find-file-noselect (expand-file-name "saved.log" dir)))))
    (unwind-protect
        (progn
          (with-current-buffer buffer
            (warm-restart-tests--plain-shell-mode)
            (insert "$ typed and not saved"))
          ;; Unmodified on an existing file, its text is carried all the same.
          (with-current-buffer saved
            (warm-restart-tests--plain-shell-mode)
            (set-buffer-modified-p nil))
          ;; Detached text: no reader, an older one included, visits the file,
          ;; so no file mode or hook of it can make it a shell again.
          (let* ((records (plist-get (car (warm-restart--read (warm-restart-write))) :buffers))
                 (named (lambda (name) (seq-find (lambda (r) (equal (plist-get r :name) name)) records))))
            (dolist (name '("session.log (transcript)" "saved.log (transcript)"))
              (let ((record (funcall named name)))
                (should (eq (plist-get record :strategy) 'text))
                (should-not (plist-get record :file))
                (should (eq (plist-get record :mode) 'fundamental-mode))
                (should (string-match-p "plain-shell-mode" (alist-get 'header-line-format (plist-get record :locals))))
                (should (plist-get record :blob))))))
      (dolist (b (list buffer saved)) (with-current-buffer b (set-buffer-modified-p nil)) (kill-buffer b))
      (delete-directory dir t))))

(ert-deftest warm-restart-an-older-image-s-shell-names-reserve-every-record-s ()
  ;; A transcript's name is free of every record the image holds, and an
  ;; older file record of a shell keeps it through the file's restore.
  (let* ((dir (make-temp-file "romacs-wr-names-" t))
         (file (expand-file-name "session.log" dir)))
    (unwind-protect
        (progn
          (write-region "$ typed" nil file nil 'silent)
          (warm-restart-tests--restore-older
           (list (list :id "s" :name "wr-sh" :strategy 'text :mode 'eshell-mode :blob 0 :point 1 :directory dir)
                 (list :id "n" :name "wr-sh (transcript)" :strategy 'text :mode 'text-mode :blob 1 :point 1 :directory dir)
                 (list :id "f" :name "session.log" :strategy 'file :file file :mode 'eshell-mode :point 1 :directory dir
                       :uniquify t))
           (vector "$ shell" "notes"))
          (with-current-buffer "wr-sh (transcript)" (should (equal (buffer-string) "notes")))
          (with-current-buffer "wr-sh (transcript)<2>"
            (should (eq major-mode 'fundamental-mode))
            (should (equal (buffer-string) "$ shell")))
          (with-current-buffer (get-file-buffer file)
            (should (equal (buffer-name) "session.log (transcript)"))
            (should (eq major-mode 'fundamental-mode))))
      (dolist (name '("wr-sh" "wr-sh (transcript)" "wr-sh (transcript)<2>"))
        (when (get-buffer name) (kill-buffer name)))
      (when (get-file-buffer file) (kill-buffer (get-file-buffer file)))
      (delete-directory dir t))))

(ert-deftest warm-restart-bare-buffer-names-in-a-window-follow-a-rename ()
  ;; A writable window state keeps its next buffers as bare names.
  (should (equal (warm-restart--renamed-in '((leaf (buffer "*sh*") (next-buffers "*sh*" "notes")))
                                           '(("*sh*" . "*sh* (transcript)")))
                 '((leaf (buffer "*sh* (transcript)") (next-buffers "*sh* (transcript)" "notes")))))
  (let ((names (make-hash-table :test #'equal)))
    (with-temp-buffer
      (rename-buffer "wr-bare-next" t)
      (puthash "old-next" (cons (current-buffer) nil) names)
      (should (equal (assq 'next-buffers (warm-restart--live-leaf '(leaf (next-buffers "old-next" "gone-buffer")) names))
                     (list 'next-buffers (buffer-name)))))))

(ert-deftest warm-restart-an-older-record-whose-mode-cannot-load-stops-no-other ()
  ;; A mode whose autoload names a library that is gone: its record comes
  ;; back inert, and the records after it are restored.
  (autoload 'warm-restart-tests--gone-mode "warm-restart-tests-no-such-library" nil t)
  (unwind-protect
      (progn
        (warm-restart-tests--restore-older
         (list (list :id "g" :name "wr-gone" :strategy 'text :mode 'warm-restart-tests--gone-mode :blob 0 :point 1
                     :directory default-directory)
               (list :id "k" :name "wr-kept" :strategy 'text :mode 'text-mode :blob 1 :point 1
                     :directory default-directory))
         (vector "gone mode's text" "kept text"))
        (with-current-buffer "wr-gone (transcript)"
          (should (eq major-mode 'fundamental-mode))
          (should (equal (buffer-string) "gone mode's text")))
        (with-current-buffer "wr-kept"
          (should (eq major-mode 'text-mode))
          (should (equal (buffer-string) "kept text"))))
    (dolist (name '("wr-gone" "wr-gone (transcript)" "wr-kept"))
      (when (get-buffer name) (kill-buffer name)))
    (fmakunbound 'warm-restart-tests--gone-mode)))

(ert-deftest warm-restart-a-transcript-is-named-by-the-image-not-uniquify ()
  (should-not (plist-get (warm-restart--inert-record (list :mode 'eshell-mode :uniquify t :name "x") 'eshell-mode) :uniquify)))

(ert-deftest warm-restart-an-older-record-s-mode-is-known-through-its-parents ()
  ;; A mode two libraries deep: its parent, an autoload into another
  ;; library, derives from eshell-mode.  A mode with no definition and no
  ;; library, and an unmodified file whose mode's autoload is broken, come
  ;; back inert too, the file with its text from the disk.
  (let* ((dir (make-temp-file "romacs-wr-chain-" t))
         (parent (expand-file-name "wr-test-shell-parent.el" dir))
         (child (expand-file-name "wr-test-shell-child.el" dir))
         (file (expand-file-name "notes.log" dir))
         (load-path (cons dir load-path)))
    (with-temp-file parent
      (insert "(require 'eshell)\n(define-derived-mode wr-test-shell-parent-mode eshell-mode \"P\")\n(provide 'wr-test-shell-parent)\n"))
    (with-temp-file child
      (insert "(autoload 'wr-test-shell-parent-mode \"wr-test-shell-parent\" nil t)\n"
              "(define-derived-mode wr-test-shell-child-mode wr-test-shell-parent-mode \"C\")\n(provide 'wr-test-shell-child)\n"))
    (write-region "text on the disk" nil file nil 'silent)
    (autoload 'warm-restart-tests--gone-file-mode "warm-restart-tests-no-such-library" nil t)
    (unwind-protect
        (progn
          (warm-restart-tests--restore-older
           (list (list :id "c" :name "wr-chain" :strategy 'text :mode 'wr-test-shell-child-mode
                       :library (file-name-sans-extension child) :blob 0 :point 1 :directory dir)
                 (list :id "n" :name "wr-nowhere" :strategy 'text :mode 'warm-restart-tests--nowhere-mode
                       :library (expand-file-name "no-such-library" dir) :blob 1 :point 1 :directory dir)
                 (list :id "f" :name "notes.log" :strategy 'file :file file :mode 'warm-restart-tests--gone-file-mode
                       :point 1 :directory dir))
           (vector "$ chained" "$ nowhere"))
          (dolist (case '(("wr-chain (transcript)" . "$ chained") ("wr-nowhere (transcript)" . "$ nowhere")
                          ("notes.log (transcript)" . "text on the disk")))
            (with-current-buffer (car case)
              (should (eq major-mode 'fundamental-mode))
              (should (equal (buffer-string) (cdr case)))))
          (should-not (get-buffer "wr-chain"))
          (should-not (get-buffer "wr-nowhere")))
      (dolist (name '("wr-chain (transcript)" "wr-nowhere (transcript)"))
        (when (get-buffer name) (kill-buffer name)))
      (when (get-file-buffer file) (kill-buffer (get-file-buffer file)))
      (fmakunbound 'warm-restart-tests--gone-file-mode)
      (delete-directory dir t))))

(ert-deftest warm-restart-a-transcript-s-file-wakes-as-text ()
  ;; Unseen and woken, a transcript's file takes no mode of its file, even
  ;; one auto-mode says is eshell's, and no file hook, even one that fails.
  ;; A mode two libraries deep through an alias of its parent is a shell's.
  (let* ((dir (make-temp-file "romacs-wr-wake-" t))
         (file (expand-file-name "session.eshlog" dir))
         (real (expand-file-name "wr-test-real-parent.el" dir))
         (child (expand-file-name "wr-test-alias-child.el" dir))
         (load-path (cons dir load-path))
         (auto-mode-alist (cons '("\\.eshlog\\'" . eshell-mode) auto-mode-alist))
         (find-file-hook (list (lambda () (error "A file hook that fails")))))
    (write-region "$ (setq warm-restart-tests--ran 'woken)" nil file nil 'silent)
    (with-temp-file real
      (insert "(require 'eshell)\n(define-derived-mode wr-test-real-parent-mode eshell-mode \"R\")\n(provide 'wr-test-real-parent)\n"))
    (with-temp-file child
      (insert "(autoload 'wr-test-real-parent-mode \"wr-test-real-parent\" nil t)\n"
              "(defalias 'wr-test-alias-parent-mode 'wr-test-real-parent-mode)\n"
              "(define-derived-mode wr-test-alias-child-mode wr-test-alias-parent-mode \"A\")\n(provide 'wr-test-alias-child)\n"))
    (unwind-protect
        (progn
          (warm-restart-tests--restore-older
           (list (list :id "f" :name "session.eshlog" :strategy 'file :file file :mode 'eshell-mode :point 1 :directory dir)
                 (list :id "a" :name "wr-aliased" :strategy 'text :mode 'wr-test-alias-child-mode
                       :library (file-name-sans-extension child) :blob 0 :point 1 :directory dir))
           (vector "$ aliased")
           t)
          (with-current-buffer "session.eshlog (transcript)"
            (warm-restart--wake (current-buffer))
            (should (eq major-mode 'fundamental-mode))
            (goto-char (point-max))
            (call-interactively (key-binding (kbd "RET"))))
          (should-not warm-restart-tests--ran)
          (with-current-buffer "wr-aliased (transcript)"
            (warm-restart--wake (current-buffer))
            (should (eq major-mode 'fundamental-mode))
            (should (equal (buffer-string) "$ aliased")))
          (should-not (get-buffer "wr-aliased")))
      (when (get-buffer "wr-aliased (transcript)") (kill-buffer "wr-aliased (transcript)"))
      (when (get-file-buffer file) (with-current-buffer (get-file-buffer file) (set-buffer-modified-p nil)) (kill-buffer (get-file-buffer file)))
      (setq warm-restart-tests--ran nil)
      (delete-directory dir t))))

(defun warm-restart-tests--restore-image (image startup)
  "Restore IMAGE, eagerly, or as at STARTUP, unseen buffers left asleep,
and wait for it to end."
  (let ((romacs-progress-state nil))
    (if (not startup)
        (warm-restart-restore-image image)
      (warm-restart-restore-image image t)
      (with-timeout (20 (ert-fail "the restore did not end"))
        (while (not (eq (plist-get (alist-get 'restore romacs-progress-state) :status) 'done))
          (accept-process-output nil 0.05))))))

(ert-deftest warm-restart-a-transcript-stays-one-across-restarts ()
  ;; Restored, a transcript is fundamental-mode text, written as that at
  ;; the next image, under the same name, never renamed again, restored
  ;; eagerly or unseen, written asleep or woken.
  (require 'eshell)
  (dolist (startup '(nil t))
    (let* ((warm-restart-directory (make-temp-file "romacs-wr-twice-" t))
           (eshell-buffer-name (generate-new-buffer-name "*wr-twice*"))
           (eshell-history-file-name nil)
           (transcript (concat eshell-buffer-name " (transcript)"))
           (shell (eshell)))
      (unwind-protect
          (save-window-excursion
            (with-current-buffer shell (goto-char (point-max)) (insert "echo typed"))
            (set-window-buffer nil (get-buffer-create "*scratch*"))
            (dotimes (pass 3)
              (let ((image (warm-restart-write)))
                ;; The shell's companion first; then the plain text it came back as.
                (let ((record (seq-find (lambda (r) (equal (plist-get r :name) transcript))
                                        (plist-get (car (warm-restart--read image)) :buffers))))
                  (should (eq (plist-get record :mode) 'fundamental-mode))
                  (should (eq (and (plist-get record :companion) t) (= pass 0))))
                (let ((kill-buffer-query-functions nil))
                  (dolist (name (list eshell-buffer-name transcript)) (when (get-buffer name) (kill-buffer name))))
                (warm-restart-tests--restore-image image startup)
                (with-current-buffer transcript
                  (should (eq (and warm-restart--deferred t) startup)))
                ;; Woken before the last image, asleep before the one between.
                (when (and startup (/= pass 1))
                  (set-window-buffer nil transcript)
                  (run-hook-with-args 'window-buffer-change-functions (selected-frame))
                  (set-window-buffer nil "*scratch*"))
                (with-current-buffer transcript
                  (should (eq major-mode 'fundamental-mode))
                  (should (string-search "echo typed" (buffer-string))))
                (should-not (get-buffer (concat transcript " (transcript)"))))))
        (let ((kill-buffer-query-functions nil))
          (dolist (name (list eshell-buffer-name transcript)) (when (get-buffer name) (kill-buffer name))))
        (delete-directory warm-restart-directory t)))))

(defun warm-restart-tests--transcript-record (name)
  "The record the next image writes of the buffer NAME."
  (seq-find (lambda (r) (equal (plist-get r :name) name))
            (plist-get (car (warm-restart--read (warm-restart-write))) :buffers)))


(ert-deftest warm-restart-a-transcript-written-to-a-file-unseen-stays-the-file ()
  ;; Restored unseen and written to a file before it is shown: the save
  ;; wakes nothing that would make it a transcript again.
  (require 'eshell)
  (let* ((dir (make-temp-file "romacs-wr-unseen-" t))
         (warm-restart-directory dir)
         (eshell-buffer-name (generate-new-buffer-name "*wr-unseen*"))
         (eshell-history-file-name nil)
         (transcript (concat eshell-buffer-name " (transcript)"))
         (file (expand-file-name "kept-plain" dir))
         (shell (eshell)))
    (unwind-protect
        (save-window-excursion
          (with-current-buffer shell (goto-char (point-max)) (insert "echo typed"))
          (set-window-buffer nil (get-buffer-create "*scratch*"))
          (let ((image (warm-restart-write)))
            (let ((kill-buffer-query-functions nil)) (kill-buffer shell))
            (warm-restart-tests--restore-image image t))
          (with-current-buffer transcript
            (should warm-restart--deferred)
            (write-file file))
          (let ((record (warm-restart-tests--transcript-record "kept-plain")))
            (should (equal (plist-get record :file) file))
            (should (eq (plist-get record :strategy) 'file))))
      (let ((kill-buffer-query-functions nil))
        (dolist (name (list eshell-buffer-name transcript "kept-plain")) (when (get-buffer name) (kill-buffer name))))
      (delete-directory dir t))))

(ert-deftest warm-restart-a-shell-named-like-a-transcript-is-named-apart ()
  ;; A live shell whose name looks like a transcript's still gets a name
  ;; of its own: a new shell of its name never lands in its transcript.
  (require 'eshell)
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-lookalike-" t))
         (eshell-buffer-name (concat (generate-new-buffer-name "*wr-look*") " (transcript)"))
         (eshell-history-file-name nil)
         (transcript (concat eshell-buffer-name " (transcript)"))
         (shell (eshell)))
    (unwind-protect
        (save-window-excursion
          (with-current-buffer shell (goto-char (point-max)) (insert "echo typed"))
          (set-window-buffer nil (get-buffer-create "*scratch*"))
          (let ((image (warm-restart-write)))
            (should (seq-find (lambda (r) (and (plist-get r :companion) (equal (plist-get r :name) transcript)))
                              (plist-get (car (warm-restart--read image)) :buffers)))
            (let ((kill-buffer-query-functions nil)) (kill-buffer shell))
            (warm-restart-tests--restore-image image nil))
          (with-current-buffer (eshell)
            (should-not (eq (current-buffer) (get-buffer transcript)))
            (should-not (string-search "echo typed" (buffer-string))))
          (with-current-buffer transcript
            (should (eq major-mode 'fundamental-mode))
            (should (string-search "echo typed" (buffer-string)))))
      (let ((kill-buffer-query-functions nil))
        (dolist (name (list eshell-buffer-name transcript)) (when (get-buffer name) (kill-buffer name))))
      (delete-directory warm-restart-directory t))))

(defmacro warm-restart-tests--failing-record (names &rest body)
  "BODY with `warm-restart--record' signalling for the buffers NAMES."
  (declare (indent 1))
  `(cl-letf* ((real (symbol-function 'warm-restart--record))
              ((symbol-function 'warm-restart--record)
               (lambda (entry blobs)
                 (if (member (plist-get entry :name) ,names) (error "A record that cannot be saved")
                   (funcall real entry blobs)))))
     ,@body))

(ert-deftest warm-restart-a-record-that-fails-sends-its-text-in-a-companion ()
  ;; Degrade per entry: a buffer whose record fails, its text typed, comes
  ;; back as a companion under its id; the next buffer's text is its own.
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-companion-" t))
         (failing (get-buffer-create "wr-fails"))
         (draft (get-buffer-create "wr-draft"))
         image id)
    (unwind-protect
        (progn
          (with-current-buffer failing
            (insert "typed and at risk, end")
            (setq id (warm-restart--buffer-id)))
          (with-current-buffer draft (insert "a draft of its own"))
          (warm-restart-tests--failing-record '("wr-fails")
            (setq image (warm-restart-write)))
          (let ((record (seq-find (lambda (r) (equal (plist-get r :companion) "wr-fails"))
                                  (plist-get (car (warm-restart--read image)) :buffers))))
            (should (equal (plist-get record :id) id))
            (should (equal (plist-get record :name) "wr-fails (carried text)")))
          (kill-buffer failing) (kill-buffer draft)
          (let* ((romacs-progress-state nil) (report (warm-restart-restore-image image)))
            (should (equal (plist-get report :companions)
                           '((:buffer "wr-fails" :carried-in "wr-fails (carried text)")))))
          (with-current-buffer "wr-fails (carried text)"
            (should (eq major-mode 'fundamental-mode))
            (should (equal (buffer-string) "typed and at risk, end"))
            (should (string-search "could not be saved" (format "%s" header-line-format))))
          (with-current-buffer "wr-draft" (should (equal (buffer-string) "a draft of its own"))))
      (dolist (name '("wr-fails" "wr-draft" "wr-fails (carried text)"))
        (when (get-buffer name) (with-current-buffer name (set-buffer-modified-p nil)) (kill-buffer name)))
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-a-record-that-fails-blocks-only-when-its-text-cannot-go ()
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-companion-" t))
         (file (expand-file-name "saved.txt" warm-restart-directory))
         (saved nil) (typed (get-buffer-create "wr-typed")))
    (unwind-protect
        (progn
          (write-region "on the disk" nil file nil 'silent)
          (setq saved (find-file-noselect file))
          (with-current-buffer typed (insert "typed"))
          ;; Nothing at risk: listed lost, the image written.
          (warm-restart-tests--failing-record '("saved.txt")
            (let ((form (car (warm-restart--read (warm-restart-write)))))
              (should (seq-find (lambda (e) (equal (plist-get e :buffer) "saved.txt")) (plist-get form :lost)))
              (should-not (seq-find (lambda (r) (equal (plist-get r :companion) "saved.txt")) (plist-get form :buffers)))))
          ;; Text at risk and no companion either: the restart stops.
          (warm-restart-tests--failing-record '("wr-typed")
            (cl-letf (((symbol-function 'warm-restart--companion) (lambda (&rest _) (error "No room"))))
              (should-error (warm-restart-write) :type 'warm-restart-blocked)))
          (should-not (cl-some (lambda (b) (string-prefix-p " *warm-restart staged*" (buffer-name b))) (buffer-list))))
      (when (buffer-live-p saved) (kill-buffer saved))
      (with-current-buffer typed (set-buffer-modified-p nil)) (kill-buffer typed)
      (delete-directory warm-restart-directory t))))

(define-derived-mode warm-restart-tests--drafting-mode text-mode "Drafting")

(ert-deftest warm-restart-a-handler-s-unportable-data-sends-typed-text-in-a-companion ()
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-companion-" t))
         (buffer (get-buffer-create "wr-handled-draft")))
    (unwind-protect
        (progn
          (let ((desktop-buffer-mode-handlers (cons (cons 'warm-restart-tests--drafting-mode #'ignore) desktop-buffer-mode-handlers)))
            (with-current-buffer buffer
              (warm-restart-tests--drafting-mode)
              (setq-local desktop-save-buffer (lambda (_dir) (list (point-marker))))
              (insert "a draft its handler cannot save"))
            (let ((record (seq-find (lambda (r) (equal (plist-get r :companion) "wr-handled-draft"))
                                    (plist-get (car (warm-restart--read (warm-restart-write))) :buffers))))
              (should record)
              (should (string-search "not portable" (format "%s" (plist-get record :locals)))))))
      (with-current-buffer buffer (set-buffer-modified-p nil)) (kill-buffer buffer)
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-a-record-that-fails-to-restore-stops-no-other ()
  ;; A failure outside the record's dispatch (here, finding the buffer it
  ;; would reuse) is noted and the next record restores.
  (let (problems)
    (unwind-protect
        (progn
          (cl-letf* ((real (symbol-function 'warm-restart--made-buffer))
                     ((symbol-function 'warm-restart--made-buffer)
                      (lambda (record) (if (equal (plist-get record :name) "wr-broken") (error "Broken lookup")
                                         (funcall real record)))))
            (setq problems (warm-restart-tests--restore-older
                            (list (list :id "b" :name "wr-broken" :strategy 'text :mode 'text-mode :blob 0 :point 1 :directory "/")
                                  (list :id "c" :name "wr-next" :strategy 'text :mode 'fundamental-mode :blob 1 :point 1 :directory "/"))
                            (vector "broken" "carried"))))
          (should (seq-find (lambda (p) (equal (plist-get p :buffer) "wr-broken")) problems))
          (with-current-buffer "wr-next" (should (equal (buffer-string) "carried"))))
      (warm-restart-tests--kill "wr-broken" "wr-next"))))

(defun warm-restart-tests--image-has (image text)
  "Whether IMAGE's bytes hold TEXT anywhere."
  (with-temp-buffer
    (insert-file-contents-literally image)
    (and (search-forward text nil t) t)))

(defun warm-restart-tests--kill (&rest names)
  "Kill the buffers NAMES that are live, unasked."
  (dolist (name names)
    (when (get-buffer name) (with-current-buffer name (set-buffer-modified-p nil)) (kill-buffer name))))

(ert-deftest warm-restart-a-companion-is-made-from-read-only-text ()
  ;; A chat's sealed transcript is read-only text, its writable draft
  ;; after it holds a secret: the companion carries both, the secret starred.
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-companion-" t))
         (chat (get-buffer-create "wr-sealed"))
         image)
    (unwind-protect
        (progn
          (with-current-buffer chat
            (insert (propertize "sealed transcript\n" 'read-only t 'rear-nonsticky '(read-only)) "draft " (propertize "hunter2" 'romacs-secret t)))
          (warm-restart-tests--failing-record '("wr-sealed")
            (setq image (warm-restart-write)))
          (should-not (warm-restart-tests--image-has image "hunter2"))
          (warm-restart-tests--kill "wr-sealed")
          (let ((romacs-progress-state nil)) (warm-restart-restore-image image))
          (with-current-buffer "wr-sealed (carried text)"
            (should (equal (buffer-string) "sealed transcript\ndraft *******"))))
      (warm-restart-tests--kill "wr-sealed" "wr-sealed (carried text)")
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-a-record-failing-late-leaves-no-text-in-the-image ()
  ;; A record fails after its text was taken: the image holds that text
  ;; once, in its companion, never the blob taken.
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-companion-" t))
         (late (get-buffer-create "wr-late"))
         (neighbour (get-buffer-create "wr-late-neighbour"))
         image)
    (unwind-protect
        (progn
          (with-current-buffer late (insert "typed late"))
          (with-current-buffer neighbour (insert "the neighbour's own"))
          (cl-letf* ((real (symbol-function 'warm-restart--text-record))
                     ((symbol-function 'warm-restart--text-record)
                      (lambda (strategy blobs)
                        (prog1 (funcall real strategy blobs)
                          (when (equal (buffer-name) "wr-late") (error "Late"))))))
            (setq image (warm-restart-write)))
          (pcase-let ((`(,form . ,blobs) (warm-restart--read image)))
            (should (= (length blobs) (cl-count-if (lambda (r) (plist-get r :blob)) (plist-get form :buffers)))))
          (warm-restart-tests--kill "wr-late" "wr-late-neighbour")
          (let ((romacs-progress-state nil)) (warm-restart-restore-image image))
          (with-current-buffer "wr-late (carried text)" (should (equal (buffer-string) "typed late")))
          (with-current-buffer "wr-late-neighbour" (should (equal (buffer-string) "the neighbour's own"))))
      (warm-restart-tests--kill "wr-late" "wr-late-neighbour" "wr-late (carried text)")
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-a-failure-s-data-never-reaches-the-image ()
  ;; A saver that signals with the draft it rejected, a secret in it, and
  ;; a record failing with one: the image names each failure by its kind.
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-companion-" t))
         (file (expand-file-name "saved.txt" warm-restart-directory))
         (draft (get-buffer-create "wr-rejecting"))
         saved image)
    (unwind-protect
        (let ((desktop-buffer-mode-handlers (cons (cons 'warm-restart-tests--drafting-mode #'ignore) desktop-buffer-mode-handlers)))
          (write-region "on the disk" nil file nil 'silent)
          (setq saved (find-file-noselect file))
          (with-current-buffer draft
            (warm-restart-tests--drafting-mode)
            (insert "draft " (propertize "hunter2" 'romacs-secret t))
            (setq-local desktop-save-buffer (lambda (_dir) (error "Rejected draft: %s" (buffer-string)))))
          (cl-letf* ((real (symbol-function 'warm-restart--record))
                     ((symbol-function 'warm-restart--record)
                      (lambda (entry blobs)
                        (if (equal (plist-get entry :name) "saved.txt") (error "Cannot save hunter3")
                          (funcall real entry blobs)))))
            (setq image (warm-restart-write)))
          (should-not (warm-restart-tests--image-has image "hunter2"))
          (should-not (warm-restart-tests--image-has image "hunter3"))
          (let ((form (car (warm-restart--read image))))
            (should (seq-find (lambda (r) (equal (plist-get r :companion) "wr-rejecting")) (plist-get form :buffers)))
            (should (plist-get (seq-find (lambda (e) (equal (plist-get e :buffer) "saved.txt")) (plist-get form :lost))
                               :failed))))
      (when (buffer-live-p saved) (kill-buffer saved))
      (warm-restart-tests--kill "wr-rejecting")
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-a-view-whose-data-is-not-portable-is-named-at-restore ()
  ;; A read-only view, nothing typed, whose handler's data is not data:
  ;; lost, and the restore says so by name.
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-companion-" t))
         (view (get-buffer-create "wr-view"))
         image said)
    (unwind-protect
        (let ((desktop-buffer-mode-handlers (cons (cons 'warm-restart-tests--drafting-mode #'ignore) desktop-buffer-mode-handlers)))
          (with-current-buffer view
            (warm-restart-tests--drafting-mode)
            (insert "generated")
            (set-buffer-modified-p nil)
            (setq buffer-read-only t)
            (setq-local desktop-save-buffer (lambda (_dir) (list (point-marker)))))
          (setq image (warm-restart-write))
          (should (plist-get (seq-find (lambda (e) (equal (plist-get e :buffer) "wr-view"))
                                       (plist-get (car (warm-restart--read image)) :lost))
                             :failed))
          (kill-buffer view)
          (cl-letf (((symbol-function 'message) (lambda (&rest args) (when (car args) (push (apply #'format args) said))))
                    ((symbol-function 'display-warning) (lambda (_type text &rest _) (push text said))))
            (let ((romacs-progress-state nil)) (warm-restart-restore-image image)))
          (should (seq-find (lambda (m) (string-search "could not be saved: wr-view" m)) said)))
      (warm-restart-tests--kill "wr-view")
      (delete-directory warm-restart-directory t))))


(ert-deftest warm-restart-a-file-that-cannot-be-checked-is-taken-for-at-risk ()
  ;; Its record fails and its file's existence cannot be checked either:
  ;; its text goes in a companion, and the image is written.
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-companion-" t))
         (file (expand-file-name "remote.txt" warm-restart-directory))
         saved)
    (unwind-protect
        (progn
          (write-region "on the disk" nil file nil 'silent)
          (setq saved (find-file-noselect file))
          (cl-letf* ((exists (symbol-function 'file-exists-p))
                     ((symbol-function 'file-exists-p)
                      (lambda (name) (if (equal name file) (error "Handler down") (funcall exists name)))))
            (warm-restart-tests--failing-record '("remote.txt")
              (should (seq-find (lambda (r) (equal (plist-get r :companion) "remote.txt"))
                                (plist-get (car (warm-restart--read (warm-restart-write))) :buffers))))))
      (when (buffer-live-p saved) (kill-buffer saved))
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-the-restore-names-failed-captures-and-companions ()
  (let ((report (list :buffers 2 :records 2 :seconds 0.1 :file "img"
                      :lost (list (list :buffer "wr-lost" :reason "cannot be saved: error" :failed t)
                                  (list :buffer "wr-view" :reason "view; reopen it"))
                      :companions (list (list :buffer "wr-draft" :carried-in "wr-draft (carried text)"))))
        said)
    (cl-letf (((symbol-function 'message) (lambda (&rest args) (setq said (apply #'format args)))))
      (warm-restart--announce report))
    (should (string-search "could not be saved: wr-lost" said))
    (should-not (string-search "wr-view" said))
    (should (string-search "text of wr-draft carried in wr-draft (carried text)" said))
    (let ((warm-restart-last-report report))
      (save-window-excursion (warm-restart-report))
      (with-current-buffer "*Warm Restart*"
        (should (string-search "buffer wr-draft: its text is in wr-draft (carried text)" (buffer-string))))
      (kill-buffer "*Warm Restart*"))))


(ert-deftest warm-restart-a-register-in-a-left-out-shell-file-goes-by-its-file ()
  ;; A shell's file buffer the image leaves out: its register names the
  ;; file, not an id no record has.
  (let* ((dir (make-temp-file "romacs-wr-register-" t))
         (warm-restart-directory dir)
         (file (expand-file-name "session.log" dir))
         (register-alist nil)
         (buffer (progn (write-region "on disk\n" nil file nil 'silent) (find-file-noselect file))))
    (unwind-protect
        (with-current-buffer buffer
          (warm-restart-tests--plain-shell-mode)
          (setq-local warm-restart-left-out "left out")
          (point-to-register ?w)
          (should (equal (alist-get ?w (plist-get (car (warm-restart--read (warm-restart-write))) :registers))
                         (list 'file-query file 1))))
      (with-current-buffer buffer (set-buffer-modified-p nil))
      (kill-buffer buffer)
      (delete-directory dir t))))


(defvar warm-restart-tests--secret-local nil "A local a test fills with a secret.")
(defvar warm-restart-tests--secret-history nil "A history a test fills with a secret.")
(define-derived-mode warm-restart-tests--handled-mode text-mode "Handled")

(defun warm-restart-tests--secret (text)
  "TEXT marked a secret, as the password manager marks one."
  (propertize text 'romacs-secret t))

(ert-deftest warm-restart-no-image-holds-a-secret ()
  ;; A secret pasted or typed into a buffer, deleted but in its undo, in a
  ;; modified file, in a handler's data, a buffer-local or a history: none
  ;; of its text is in the image's bytes.  Text holding one comes back as
  ;; a companion, its secrets stars one for one, never in its file's
  ;; buffer; the rest as it was, each secret starred.
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-secrets-" t))
         (file (expand-file-name "notes.txt" warm-restart-directory))
         (desktop-locals-to-save (cons 'warm-restart-tests--secret-local desktop-locals-to-save))
         (desktop-buffer-mode-handlers (cons (cons 'warm-restart-tests--handled-mode #'ignore) desktop-buffer-mode-handlers))
         (warm-restart-history-variables (cons 'warm-restart-tests--secret-history warm-restart-history-variables))
         (warm-restart-tests--secret-history (list "plain" (warm-restart-tests--secret "hunter7")))
         (secrets '("hunter2" "hunter3" "hunter4" "hunter5" "hunter6" "hunter7"))
         draft undone visiting handled image)
    (unwind-protect
        (progn
          (write-region "on the disk\n" nil file nil 'silent)
          (setq draft (get-buffer-create "wr-secret-draft")
                undone (get-buffer-create "wr-secret-undone")
                visiting (find-file-noselect file)
                handled (get-buffer-create "wr-secret-handled"))
          (with-current-buffer draft
            (insert "pasted " (warm-restart-tests--secret "hunter2") " typed"))
          ;; No secret in its text: carried as itself, its undo and local starred.
          (with-current-buffer undone
            (buffer-enable-undo)
            (insert "kept ")
            (undo-boundary)
            (insert (warm-restart-tests--secret "hunter3"))
            (undo-boundary)
            (delete-region (- (point) 7) (point))
            (setq-local warm-restart-tests--secret-local (list "a" (warm-restart-tests--secret "hunter6"))))
          (with-current-buffer visiting
            (goto-char (point-max))
            (insert "token " (warm-restart-tests--secret "hunter4")))
          (with-current-buffer handled
            (warm-restart-tests--handled-mode)
            (setq-local desktop-save-buffer
                        (lambda (_dir) (list :draft (concat "my " (warm-restart-tests--secret "hunter5"))))))
          (setq image (warm-restart-write))
          (with-temp-buffer
            (insert-file-contents-literally image)
            (dolist (secret secrets)
              (goto-char (point-min))
              (should-not (search-forward secret nil t))))
          (let* ((records (plist-get (car (warm-restart--read image)) :buffers))
                 (of (lambda (name) (seq-find (lambda (r) (equal (plist-get r :companion) name)) records))))
            (should (equal (plist-get (funcall of "wr-secret-draft") :name) "wr-secret-draft (carried text)"))
            ;; The file's text is one record, under its id, visiting no file.
            (should-not (seq-find (lambda (r) (equal (plist-get r :file) file)) records))
            (should (equal (plist-get (funcall of "notes.txt") :id) (with-current-buffer visiting (warm-restart--buffer-id))))
            (should (equal (plist-get (seq-find (lambda (r) (equal (plist-get r :name) "wr-secret-handled")) records) :misc)
                           '(:draft "my *******"))))
          ;; No staging buffer outlives the write.
          (should-not (seq-find (lambda (b) (string-prefix-p " *warm-restart staged*" (buffer-name b))) (buffer-list)))
          (dolist (b (list draft undone visiting handled))
            (with-current-buffer b (set-buffer-modified-p nil))
            (kill-buffer b))
          (let ((romacs-progress-state nil)) (warm-restart-restore-image image))
          (with-current-buffer "wr-secret-draft (carried text)"
            (should (equal (buffer-string) "pasted ******* typed"))
            (should (string-search "secret" header-line-format)))
          (with-current-buffer "wr-secret-undone"
            (should (equal (buffer-string) "kept "))
            (should (equal warm-restart-tests--secret-local '("a" "*******"))))
          (should-not (find-buffer-visiting file))
          (with-current-buffer "notes.txt (carried text)"
            (should-not buffer-file-name)
            (should (equal (buffer-string) "on the disk\ntoken *******")))
          (with-temp-buffer (insert-file-contents file) (should (equal (buffer-string) "on the disk\n"))))
      (dolist (name (list "wr-secret-draft" "wr-secret-undone" "wr-secret-handled"
                          "wr-secret-draft (carried text)" "notes.txt (carried text)"))
        (when (get-buffer name) (with-current-buffer name (set-buffer-modified-p nil)) (kill-buffer name)))
      (when-let* ((b (find-buffer-visiting file))) (with-current-buffer b (set-buffer-modified-p nil)) (kill-buffer b))
      (delete-directory warm-restart-directory t))))

(defun warm-restart-tests--image-holds (image text)
  "Whether IMAGE's bytes hold TEXT."
  (with-temp-buffer
    (insert-file-contents-literally image)
    (and (search-forward text nil t) t)))

(defun warm-restart-tests--record-named (records name)
  "The record of RECORDS named NAME."
  (seq-find (lambda (r) (equal (plist-get r :name) name)) records))

(ert-deftest warm-restart-a-clone-whose-base-is-not-carried-carries-its-typed-text ()
  ;; A view its package filled is not carried; a writable view of its text
  ;; with typed text goes as a companion of the whole text under its own
  ;; id, the view the blob.  A view of a memory-only file's text never goes.
  (let ((warm-restart-directory (make-temp-file "romacs-wr-clones-" t)) base clone image)
    (unwind-protect
        (progn
          (setq base (get-buffer-create "wr-obase"))
          (with-current-buffer base (special-mode) (let ((inhibit-read-only t)) (insert "filled by its package")))
          (setq clone (make-indirect-buffer base "wr-oclone"))
          (with-current-buffer clone (goto-char (point-max)) (insert ", typed") (narrow-to-region 1 6))
          (setq image (warm-restart-write))
          (let ((carried (seq-find (lambda (r) (equal (plist-get r :companion) "wr-oclone"))
                                   (plist-get (car (warm-restart--read image)) :buffers))))
            (should (equal (plist-get carried :id) (with-current-buffer clone (warm-restart--buffer-id)))))
          ;; Left out by the user, the base keeps every view of its text out.
          (with-current-buffer base (setq-local warm-restart-left-out "kept off the disk"))
          (let ((form (car (warm-restart--read (warm-restart-write nil (expand-file-name "left-out.image" warm-restart-directory))))))
            (should-not (seq-find (lambda (r) (equal (plist-get r :companion) "wr-oclone")) (plist-get form :buffers)))
            (should (seq-find (lambda (e) (equal (plist-get e :buffer) "wr-oclone")) (plist-get form :lost))))
          (warm-restart-tests--kill "wr-oclone" "wr-obase")
          (let ((romacs-progress-state nil)) (should-not (plist-get (warm-restart-restore-image image) :problems)))
          (with-current-buffer "wr-oclone (carried text)"
            (should-not (buffer-base-buffer))
            (should (equal (buffer-string) "filled by its package, typed"))))
      (warm-restart-tests--kill "wr-oclone" "wr-obase" "wr-oclone (carried text)")
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-a-companion-s-clone-goes-with-it ()
  ;; A shell goes as its transcript; its clone is left out, its text in
  ;; the transcript, never indirect on it.
  (let ((warm-restart-directory (make-temp-file "romacs-wr-clones-" t)) base clone)
    (unwind-protect
        (progn
          (setq base (get-buffer-create "wr-sbase"))
          (with-current-buffer base (warm-restart-tests--plain-shell-mode) (insert "$ typed"))
          (setq clone (with-current-buffer base (clone-indirect-buffer "wr-sclone" nil)))
          (let ((form (car (warm-restart--read (warm-restart-write)))))
            (should (seq-find (lambda (r) (equal (plist-get r :companion) "wr-sbase")) (plist-get form :buffers)))
            (should-not (seq-find (lambda (r) (eq (plist-get r :strategy) 'indirect)) (plist-get form :buffers)))
            (should (string-search "wr-sbase" (plist-get (seq-find (lambda (e) (equal (plist-get e :buffer) "wr-sclone"))
                                                                   (plist-get form :lost))
                                                         :reason)))))
      (warm-restart-tests--kill "wr-sclone" "wr-sbase")
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-a-companion-takes-no-carried-buffer-s-name ()
  ;; Shells A and "A (transcript)": A's transcript takes neither name, so
  ;; a shell reopened under either never lands in a transcript.
  (let ((named (car (warm-restart--name-companions
                     (list (list :id "1" :name "A (transcript)" :companion "A")
                           (list :id "2" :name "A (transcript) (transcript)" :companion "A (transcript)")
                           (list :id "3" :name "notes"))))))
    (should (equal (mapcar (lambda (r) (plist-get r :name)) named)
                   '("A (transcript)<2>" "A (transcript) (transcript)" "notes")))))

(ert-deftest warm-restart-a-failed-base-keeps-its-clone-on-its-companion ()
  ;; A base whose record fails, its text typed, and a clone of it: the
  ;; clone is indirect on the base's id, which its companion keeps.
  (let ((warm-restart-directory (make-temp-file "romacs-wr-clones-" t)) image)
    (unwind-protect
        (progn
          (with-current-buffer (get-buffer-create "wr-fbase") (insert "typed in the base"))
          (with-current-buffer "wr-fbase" (clone-indirect-buffer "wr-fclone" nil))
          (warm-restart-tests--failing-record '("wr-fbase")
            (setq image (warm-restart-write)))
          (let* ((records (plist-get (car (warm-restart--read image)) :buffers))
                 (carried (seq-find (lambda (r) (equal (plist-get r :companion) "wr-fbase")) records)))
            (should (equal (plist-get (warm-restart-tests--record-named records "wr-fclone") :base) (plist-get carried :id))))
          (warm-restart-tests--kill "wr-fclone" "wr-fbase")
          (let ((romacs-progress-state nil)) (warm-restart-restore-image image))
          (with-current-buffer "wr-fclone"
            (should (equal (buffer-name (buffer-base-buffer)) "wr-fbase (carried text)"))
            (should (equal (buffer-string) "typed in the base"))))
      (warm-restart-tests--kill "wr-fclone" "wr-fbase" "wr-fbase (carried text)")
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-a-lost-base-s-clone-leaves-the-image-whole ()
  ;; A base whose record fails with nothing at risk, its file having its
  ;; text, is lost: its clone, sharing that text, is lost too, and the
  ;; image is read whole.
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-clones-" t))
         (file (expand-file-name "lbase.txt" warm-restart-directory))
         base clone image)
    (unwind-protect
        (progn
          (write-region "on the disk" nil file nil 'silent)
          (setq base (find-file-noselect file))
          (setq clone (with-current-buffer base (clone-indirect-buffer "wr-lclone" nil)))
          (warm-restart-tests--failing-record '("lbase.txt")
            (setq image (warm-restart-write)))
          (let* ((form (car (warm-restart--read image)))
                 (lost (lambda (name) (seq-find (lambda (e) (equal (plist-get e :buffer) name)) (plist-get form :lost)))))
            (should-not (seq-find (lambda (r) (eq (plist-get r :strategy) 'indirect)) (plist-get form :buffers)))
            (should (plist-get (funcall lost "lbase.txt") :failed))
            (should (funcall lost "wr-lclone"))))
      (when (buffer-live-p clone) (kill-buffer clone))
      (when (buffer-live-p base) (kill-buffer base))
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-an-image-s-starred-copies-come-back-as-companions ()
  ;; An image of a build that set a file's starred copy apart (`:starred')
  ;; and named it lost for older readers: it comes back as a companion,
  ;; visiting no file, and is not named lost.
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-starred-" t))
         (image (expand-file-name "older.image" warm-restart-directory))
         (stage (get-buffer-create " wr-stage")))
    (unwind-protect
        (progn
          (with-current-buffer stage (insert "on the disk\ntoken *******"))
          (romacs--session-image-write
           image
           (warm-restart--print
            (list :schema warm-restart--schema :transcripts t :buffers nil
                  :starred (list (list :id "s1" :name "notes.txt <starred>" :strategy 'starred :copy-of "/x/notes.txt"
                                       :mode 'text-mode :minor-modes '(auto-fill-mode) :directory "/" :point 1 :modified nil :blob 0
                                       :locals '((buffer-offer-save . nil) (fill-column . 60))
                                       :hash (with-current-buffer stage (buffer-hash)) :size (buffer-size stage)))
                  :lost (list (list :buffer "notes.txt <starred>" :unsaved t :starred t :reason "set apart"))))
           (list stage))
          (let* ((romacs-progress-state nil) (report (warm-restart-restore-image image)))
            (should-not (plist-get report :lost))
            (should-not (plist-get report :problems)))
          ;; Inert, as its own reader made it, and offered at exit.
          (with-current-buffer "notes.txt <starred>"
            (should-not buffer-file-name)
            (should (eq major-mode 'fundamental-mode))
            (should-not auto-fill-function)
            (should buffer-offer-save)
            (should (buffer-modified-p))
            (should (= fill-column 60))
            (should (equal (buffer-string) "on the disk\ntoken *******"))
            (should (string-search "starred" header-line-format))))
      (warm-restart-tests--kill " wr-stage" "notes.txt <starred>")
      (delete-directory warm-restart-directory t))))


(ert-deftest warm-restart-a-clean-buffer-s-secret-goes-starred ()
  ;; An unmodified buffer with no file, carried as text, holds a secret:
  ;; nothing typed is at risk, and it goes as a starred companion all the same.
  (let ((warm-restart-directory (make-temp-file "romacs-wr-secrets-" t)) image)
    (unwind-protect
        (progn
          (with-current-buffer (get-buffer-create "wr-s-clean")
            (text-mode) (insert "kept " (warm-restart-tests--secret "hunter25")) (set-buffer-modified-p nil))
          (setq image (warm-restart-write))
          (should-not (warm-restart-tests--image-has image "hunter25"))
          (warm-restart-tests--kill "wr-s-clean")
          (let ((romacs-progress-state nil)) (warm-restart-restore-image image))
          (with-current-buffer "wr-s-clean (carried text)" (should (equal (buffer-string) "kept ********"))))
      (warm-restart-tests--kill "wr-s-clean" "wr-s-clean (carried text)")
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-a-cached-credential-is-in-no-image ()
  ;; A cache of credentials listed as a saved global or a history is never
  ;; written: a secret auth-source remembered, a proxy's Basic credentials,
  ;; a mail source's password are in no image.
  (require 'auth-source)
  (defvar url-http-proxy-basic-auth-storage)
  (defvar mail-source-password-cache)
  (let ((warm-restart-directory (make-temp-file "romacs-wr-secrets-" t))
        (warm-restart-globals (append '(password-data auth-source-netrc-cache url-http-proxy-basic-auth-storage
                                        mail-source-password-cache)
                                      warm-restart-globals))
        (url-http-proxy-basic-auth-storage (list (list "proxy:8080" (cons "realm" (base64-encode-string "user:hunter23")))))
        (mail-source-password-cache (list (cons "pop:me@mail.example" "hunter24")))
        (warm-restart-history-variables (cons 'password-data warm-restart-history-variables))
        (password-cache t) (auth-source-do-cache t))
    (unwind-protect
        (progn
          (auth-source-remember '(:host "wr.example" :user "me") '((:secret "hunter22")))
          (should (password-in-cache-p (auth-source-format-cache-entry '(:host "wr.example" :user "me"))))
          (let ((image (warm-restart-write)))
            (dolist (text (list "hunter22" (base64-encode-string "user:hunter23") "hunter24"))
              (should-not (warm-restart-tests--image-has image text)))))
      (auth-source-forget '(:host "wr.example" :user "me"))
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-a-long-undo-with-a-secret-is-written ()
  ;; A buffer's undo 5000 entries long, one of them a secret's deletion:
  ;; the image is written, without it.
  (let ((warm-restart-directory (make-temp-file "romacs-wr-secrets-" t)) image)
    (unwind-protect
        (progn
          (with-current-buffer (get-buffer-create "wr-s-long")
            (buffer-enable-undo)
            (let ((undo-limit most-positive-fixnum) (undo-strong-limit most-positive-fixnum) (undo-outer-limit nil))
              (dotimes (i 2500)
                (insert (if (= i 1200) (warm-restart-tests--secret "hunter20") "x"))
                (undo-boundary))
              (delete-region (point-min) (point-max))))
          (setq image (warm-restart-write))
          (should-not (warm-restart-tests--image-holds image "hunter20")))
      (when (get-buffer "wr-s-long") (with-current-buffer "wr-s-long" (set-buffer-modified-p nil)) (kill-buffer "wr-s-long"))
      (delete-directory warm-restart-directory t))))

;;;; Image parts and fresh images

(defvar warm-restart-tests--part nil "What the test part's reader was handed, and when.")

(defun warm-restart-tests--part-reader (data done)
  ;; Through only later, from a timer: no buffer may come back before.
  (run-at-time 0.2 nil (lambda ()
                         (setq warm-restart-tests--part (list data (and (get-buffer "part-ordered.txt") t)))
                         (funcall done))))

(ert-deftest warm-restart-a-part-comes-back-before-the-buffers ()
  ;; A package's part (romacs-live's ledger) is handed to its reader as the
  ;; image is read, before any buffer comes back: a reader that changes a
  ;; mode's code does so before a restored buffer takes the mode.
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-" t))
         (file (expand-file-name "part-ordered.txt" warm-restart-directory))
         (warm-restart-image-part-functions
          (list (lambda () (cons 'warm-restart-tests--part-reader '(:ledger 1)))
                (lambda () nil)
                (lambda () (cons 'warm-restart-tests--undefined-reader 2))))
         (warm-restart-tests--part nil)
         image)
    (unwind-protect
        (progn
          (with-temp-file file (insert "text\n"))
          (with-current-buffer (find-file-noselect file)
            (setq image (warm-restart-write))
            (should (equal (plist-get (car (warm-restart--read image)) :parts)
                           '((warm-restart-tests--part-reader :ledger 1) (warm-restart-tests--undefined-reader . 2))))
            (kill-buffer))
          (let ((report (warm-restart-restore-image image)))
            (should (equal warm-restart-tests--part '((:ledger 1) nil)))
            (should (cl-some (lambda (p) (eq (plist-get p :part) 'warm-restart-tests--undefined-reader))
                             (plist-get report :problems)))))
      (when-let* ((b (get-file-buffer file))) (kill-buffer b))
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-a-fresh-image-carries-unsaved-text-only ()
  ;; A reset's image: no part, kill ring, history or window; the unsaved
  ;; buffer always, the saved file buffer only when buffers are kept.
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-" t))
         (saved (expand-file-name "fresh-saved.txt" warm-restart-directory))
         (edited (expand-file-name "fresh-edited.txt" warm-restart-directory))
         (warm-restart-image-part-functions (list (lambda () (cons 'ignore 1))))
         (kill-ring (list "a kill")) (kill-ring-yank-pointer nil)
         buffers)
    (unwind-protect
        (progn
          (with-temp-file saved (insert "saved\n"))
          (with-temp-file edited (insert "edited\n"))
          (push (find-file-noselect saved) buffers)
          (push (find-file-noselect edited) buffers)
          (with-current-buffer (car buffers) (goto-char (point-max)) (insert "more\n"))
          (let* ((names (lambda (form) (mapcar (lambda (r) (plist-get r :name)) (plist-get form :buffers))))
                 (unsaved (car (warm-restart--read (let ((warm-restart-fresh 'unsaved)) (warm-restart-write)))))
                 (kept (car (warm-restart--read (let ((warm-restart-fresh 'buffers)) (warm-restart-write)))))
                 (whole (car (warm-restart--read (warm-restart-write)))))
            (should (member "fresh-edited.txt" (funcall names unsaved)))
            (should-not (member "fresh-saved.txt" (funcall names unsaved)))
            (should (member "fresh-saved.txt" (funcall names kept)))
            ;; A file gone from the disk: its buffer is the only copy.
            (delete-file saved)
            (should (member "fresh-saved.txt"
                            (funcall names (car (warm-restart--read (let ((warm-restart-fresh 'unsaved))
                                                                     (warm-restart-write)))))))
            (dolist (form (list unsaved kept))
              (should-not (plist-get form :parts))
              (should-not (plist-get form :kill-ring)))
            (should-not (plist-get unsaved :frames))
            (should (plist-get kept :frames))
            (should (plist-get whole :parts))
            (should (equal (plist-get whole :kill-ring) '("a kill")))))
      (dolist (b buffers) (with-current-buffer b (set-buffer-modified-p nil)) (kill-buffer b))
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-a-part-that-never-finishes-restores-no-buffer ()
  ;; Past `warm-restart-part-wait' the restore stops before any buffer:
  ;; none comes back under code its part did not finish changing.
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-" t))
         (file (expand-file-name "part-stuck.txt" warm-restart-directory))
         (warm-restart-image-part-functions (list (lambda () (cons 'ignore 1))))
         (warm-restart-part-wait 0.3)
         image)
    (unwind-protect
        (progn
          (with-temp-file file (insert "text\n"))
          (with-current-buffer (find-file-noselect file)
            (setq image (warm-restart-write))
            (kill-buffer))
          (let ((report (warm-restart-restore-image image)))
            (should (string-match-p "not through" (or (plist-get report :error) "")))
            (should-not (get-file-buffer file))))
      (when-let* ((b (get-file-buffer file))) (kill-buffer b))
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-this-executable-keeps-this-runtime ()
  ;; A restart onto this session's own executable (a reset's fallback)
  ;; keeps its runtime, though the plan removes the variables a restart
  ;; command's own build would choose.
  (let ((process-environment (append '("ROMACS_RUNTIME_ROOT=/tmp/romacs-runtime-here" "ROMACS_LISP_DIR=/tmp/romacs-lisp-here")
                                     process-environment)))
    (let ((environment (cdr (warm-restart--target (expand-file-name invocation-name invocation-directory)))))
      (should (member "ROMACS_RUNTIME_ROOT=/tmp/romacs-runtime-here" environment))
      (should (member "ROMACS_LISP_DIR=/tmp/romacs-lisp-here" environment)))))

(ert-deftest warm-restart-a-part-may-finish-from-a-process ()
  ;; A reader told it is through by a subprocess's sentinel.
  (let* ((warm-restart-part-wait 10) (problems :none)
         (form (list :parts (list (cons (lambda (_ done)
                                          (make-process :name "wr-part" :command '("true") :noquery t
                                                        :sentinel (lambda (_p _e) (funcall done))))
                                        nil)))))
    (setq problems (warm-restart--restore-parts-now form))
    (should (null problems))))

(ert-deftest warm-restart-gnosis-closes-db-only-after-spawn-and-reopens-lazily ()
  ;; `warm-restart--gnosis-close-db' runs from `kill-emacs-hook' after the
  ;; successor spawns, never before confirmation or spawn: an aborted or
  ;; failed restart leaves `gnosis-db', open drafts, and launches intact.
  (require 'gnosis)
  (require 'gnosis-agent)
  (require 'gnosis-inbox)
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-gnosis-db-" t))
         (gnosis-dir (file-name-as-directory (make-temp-file "romacs-wr-gdir-db-" t)))
         (gnosis-db nil)
         (gnosis-agent--launches nil)
         (pdf (expand-file-name "Lecture.pdf" gnosis-dir))
         (romacs-server-name nil))
    (unwind-protect
        (save-window-excursion
          (write-region "%PDF-1.4\n" nil pdf nil 'silent)
          (let* ((opened (gnosis--ensure-db))
                 (timer (run-with-timer 60 nil #'ignore))
                 (record (list :db opened :timer timer)))
            (push record gnosis-agent--launches)
            (gnosis-inbox-add
             (list (list :type "basic" :keimenon "Keep open?" :answer '("Yes")
                         :kind "lecture" :source pdf :page 1 :agent "test" :reason "r")))
            (gnosis-inbox)
            (gnosis-inbox-edit)
            (should (sqlitep gnosis-db))
            (should-not (memq #'warm-restart--gnosis-close-db warm-restart-before-handover-functions))
            (should (memq #'warm-restart--gnosis-close-db kill-emacs-hook))
            ;; Aborted restart leaves `gnosis-db' and launches untouched.
            (let ((blocker (generate-new-buffer "wr-gnosis-abort-blocker")))
              (unwind-protect
                  (progn
                    (with-current-buffer blocker
                      (setq-local warm-restart-blocker-functions (list (lambda () "busy"))))
                    (should-error (romacs-restart t) :type 'user-error)
                    (should (eq gnosis-db opened))
                    (should (memq record gnosis-agent--launches)))
                (kill-buffer blocker)))
            ;; Failed spawn leaves `gnosis-db', launches, and open draft savable.
            (cl-letf (((symbol-function 'romacs-restart--spawn)
                       (lambda (_image) (error "spawn failed"))))
              (should-error (romacs-restart t) :type 'user-error))
            (should (eq gnosis-db opened))
            (should (memq record gnosis-agent--launches))
            (with-current-buffer "*Gnosis Inbox Draft*"
              (gnosis-inbox-draft-save))
            (should (= 1 (length (gnosis-select 'id 'themata nil t))))
            ;; Successful spawn runs `kill-emacs-hook', closing `gnosis-db' and launches.
            (let ((spawned nil) (killed nil) (db-at-spawn nil))
              (cl-letf (((symbol-function 'romacs-restart--spawn)
                         (lambda (image)
                           (setq spawned image db-at-spawn gnosis-db)))
                        ((symbol-function 'kill-emacs)
                         (lambda (&optional code) (setq killed code))))
                (romacs-restart t))
              (should spawned)
              (should (eq db-at-spawn opened))
              (should (eql killed 0))
              (should-not gnosis-db)
              (should-not gnosis-agent--launches)
              ;; Serialized snapshot never carried a live `gnosis-db' handle.
              (should (listp (car (warm-restart--read spawned)))))
            (let ((reopened (gnosis--ensure-db)))
              (should (sqlitep reopened))
              (should-not (eq opened reopened)))))
      (dolist (name '("*Gnosis Inbox*" "*Gnosis Inbox Draft*"))
        (when-let* ((b (get-buffer name))) (kill-buffer b)))
      (dolist (r (copy-sequence gnosis-agent--launches))
        (ignore-errors (gnosis-agent--release r)))
      (when gnosis-db (ignore-errors (gnosis-sqlite-close gnosis-db)))
      (delete-directory gnosis-dir t)
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-gnosis-views-save-and-restore-passively ()
  ;; Dashboard, Exams, and Inbox save lightweight descriptors without
  ;; closing `gnosis-db' first, and restore passively without touching
  ;; `gnosis-db' during placeholder creation; active review buffers
  ;; (`gnosis-mode') are never snapshotted.
  (require 'gnosis)
  (require 'gnosis-dashboard)
  (require 'gnosis-exam)
  (require 'gnosis-inbox)
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-gnosis-" t))
         (gnosis-dir (file-name-as-directory (make-temp-file "romacs-wr-gdir-" t)))
         (gnosis-db nil)
         (pdf (expand-file-name "Lecture.pdf" gnosis-dir))
         (review-buf nil)
         image)
    (unwind-protect
        (save-window-excursion
          (write-region "%PDF-1.4\n" nil pdf nil 'silent)
          (gnosis--ensure-db)
          (gnosis-inbox-add
           (list (list :type "basic" :keimenon "Q1" :answer '("A1")
                       :kind "lecture" :source pdf :page 1 :agent "test" :reason "r1")
                 (list :type "basic" :keimenon "Q2" :answer '("A2")
                       :kind "lecture" :source pdf :page 2 :agent "test" :reason "r2")))
          ;; Open Dashboard (without popup), Exams, Inbox (at 2nd item), and an active review buffer.
          (cl-letf (((symbol-function 'keymap-popup) #'ignore))
            (gnosis-dashboard))
          (gnosis-exam)
          (gnosis-inbox)
          (gnosis-inbox-skip)
          (let ((second-key (with-current-buffer "*Gnosis Inbox*" gnosis-inbox--current)))
            (setq review-buf (generate-new-buffer "*gnosis*"))
            (with-current-buffer review-buf (gnosis-mode))
            (let ((plan (warm-restart-plan)))
              (dolist (name '("*Gnosis Dashboard*" "*Gnosis Exams*" "*Gnosis Inbox*"))
                (let ((entry (cl-find name (plist-get plan :buffers)
                                      :key (lambda (e) (plist-get e :name)) :test #'equal)))
                  (should entry)
                  (should (eq 'handler (plist-get entry :strategy)))))
              (let ((rev (cl-find "*gnosis*" (plist-get plan :buffers)
                                  :key (lambda (e) (plist-get e :name)) :test #'equal)))
                (should rev)
                (should (eq 'dropped (plist-get rev :strategy)))))
            ;; Image writes cleanly while `gnosis-db' is open; DB closes on exit.
            (setq image (warm-restart-write))
            (warm-restart--gnosis-close-db)
            (should-not gnosis-db)
            (dolist (name '("*Gnosis Dashboard*" "*Gnosis Exams*" "*Gnosis Inbox*" "*gnosis*"))
              (when-let* ((b (get-buffer name))) (kill-buffer b)))
            ;; Passive restore must not open DB before activation runs.
            (let ((db-during-restore :unset)
                  (real-activate (symbol-function 'warm-restart--activate)))
              (cl-letf (((symbol-function 'warm-restart--activate)
                         (lambda ()
                           (setq db-during-restore gnosis-db)
                           (funcall real-activate))))
                (warm-restart-restore-image image))
              (should-not db-during-restore))
            ;; After activation, DB reopened lazily and all three views live again.
            (should (sqlitep gnosis-db))
            (should-not (get-buffer "*gnosis*"))
            (with-current-buffer "*Gnosis Dashboard*"
              (should (eq major-mode 'gnosis-dashboard-mode))
              (should (eq gnosis-dashboard--buffer-owner 'dashboard))
              (should (eq gnosis-dashboard--database gnosis-db)))
            (with-current-buffer "*Gnosis Exams*"
              (should (eq major-mode 'gnosis-exam-mode))
              (should-not gnosis-exam--retired))
            (with-current-buffer "*Gnosis Inbox*"
              (should (gnosis-inbox--live-p))
              (should (equal gnosis-inbox--current second-key))
              (should (eq gnosis-inbox--db gnosis-db)))))
      (dolist (name '("*Gnosis Dashboard*" "*Gnosis Exams*" "*Gnosis Inbox*" "*gnosis*"))
        (when-let* ((b (get-buffer name)))
          (with-current-buffer b
            (when (and (boundp 'gnosis-dashboard--timer) (timerp gnosis-dashboard--timer))
              (cancel-timer gnosis-dashboard--timer)))
          (kill-buffer b)))
      (when gnosis-db (ignore-errors (gnosis-sqlite-close gnosis-db)))
      (delete-directory gnosis-dir t)
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-gnosis-weak-mode-saves-and-restores-passively ()
  ;; Weak Notes (`gnosis-dashboard-weak-mode') is registered with the dashboard
  ;; warm-restart handler and restores cleanly across a warm restart.
  (require 'gnosis)
  (require 'gnosis-dashboard)
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-gnosis-weak-" t))
         (gnosis-dir (file-name-as-directory (make-temp-file "romacs-wr-gdir-weak-" t)))
         (gnosis-db nil)
         image)
    (unwind-protect
        (save-window-excursion
          (gnosis--ensure-db)
          (gnosis-dashboard-output-weak)
          (with-current-buffer "*Gnosis Dashboard*"
            (should (eq major-mode 'gnosis-dashboard-weak-mode))
            (should (equal '(:view dashboard) (warm-restart--gnosis-view-descriptor))))
          (let* ((plan (warm-restart-plan))
                 (entry (cl-find "*Gnosis Dashboard*" (plist-get plan :buffers)
                                 :key (lambda (e) (plist-get e :name)) :test #'equal)))
            (should entry)
            (should (eq 'handler (plist-get entry :strategy))))
          (setq image (warm-restart-write))
          (warm-restart--gnosis-close-db)
          (when-let* ((b (get-buffer "*Gnosis Dashboard*"))) (kill-buffer b))
          (warm-restart-restore-image image)
          (should (sqlitep gnosis-db))
          (with-current-buffer "*Gnosis Dashboard*"
            (should (eq major-mode 'gnosis-dashboard-mode))
            (should (eq gnosis-dashboard--buffer-owner 'dashboard))
            (should (eq gnosis-dashboard--database gnosis-db))))
      (when-let* ((b (get-buffer "*Gnosis Dashboard*")))
        (with-current-buffer b
          (when (and (boundp 'gnosis-dashboard--timer) (timerp gnosis-dashboard--timer))
            (cancel-timer gnosis-dashboard--timer)))
        (kill-buffer b))
      (when gnosis-db (ignore-errors (gnosis-sqlite-close gnosis-db)))
      (delete-directory gnosis-dir t)
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-gnosis-restore-preserves-occupied-buffer-and-guards-placeholder ()
  ;; Restoring a Gnosis view never overwrites an existing unrelated buffer
  ;; sharing its name, and deferred activation requires the exact placeholder
  ;; token and no visited file.
  (require 'gnosis)
  (require 'gnosis-inbox)
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-gnosis-c4-" t))
         (gnosis-dir (file-name-as-directory (make-temp-file "romacs-wr-gdir-c4-" t)))
         (gnosis-db nil)
         (pdf (expand-file-name "Lecture.pdf" gnosis-dir))
         (note-file (expand-file-name "note.txt" gnosis-dir))
         (occupied nil)
         (restored nil)
         image)
    (unwind-protect
        (save-window-excursion
          (write-region "%PDF-1.4\n" nil pdf nil 'silent)
          (gnosis--ensure-db)
          (gnosis-inbox-add
           (list (list :type "basic" :keimenon "Safe restore?" :answer '("Yes")
                       :kind "lecture" :source pdf :page 1 :agent "test" :reason "r")))
          (gnosis-inbox)
          (setq image (warm-restart-write))
          (kill-buffer "*Gnosis Inbox*")
          (warm-restart--gnosis-close-db)
          ;; Occupy "*Gnosis Inbox*" with a user buffer before restore.
          (setq occupied (generate-new-buffer "*Gnosis Inbox*"))
          (with-current-buffer occupied
            (insert "User note that must survive"))
          (warm-restart-restore-image image)
          (with-current-buffer occupied
            (should (equal (buffer-string) "User note that must survive"))
            (should-not (gnosis-inbox--live-p)))
          (setq restored (cl-find-if (lambda (b)
                                       (and (not (eq b occupied))
                                            (with-current-buffer b (gnosis-inbox--live-p))))
                                     (buffer-list)))
          (should restored)
          (kill-buffer restored)
          ;; Deferred activation refuses if placeholder acquires a file or changes mode.
          (let ((warm-restart-passive t)
                (warm-restart-activate-functions nil)
                (misc (list :view 'inbox :file (gnosis-inbox-file)
                            :db-path (gnosis-inbox--canonical-db-path))))
            (let ((b-file (warm-restart--gnosis-restore-view nil "*Gnosis Inbox*" misc))
                  (b-mode (warm-restart--gnosis-restore-view nil "*Gnosis Exams*" '(:view exam))))
              (unwind-protect
                  (progn
                    (should (buffer-local-value 'warm-restart--gnosis-placeholder b-file))
                    (should (buffer-local-value 'warm-restart--gnosis-placeholder b-mode))
                    (with-current-buffer b-file
                      (set-visited-file-name note-file t)
                      (auto-save-mode -1)
                      (let ((inhibit-read-only t))
                        (erase-buffer)
                        (insert "File text"))
                      ;; Even after detaching the file name, ownership is retired.
                      (set-visited-file-name nil)
                      (set-buffer-modified-p nil))
                    (with-current-buffer b-mode
                      (text-mode)
                      (let ((inhibit-read-only t))
                        (erase-buffer)
                        (insert "Switched mode text")))
                    (mapc #'funcall warm-restart-activate-functions)
                    (with-current-buffer b-file
                      (should (equal (buffer-string) "File text"))
                      (should-not (gnosis-inbox--live-p)))
                    (with-current-buffer b-mode
                      (should (equal (buffer-string) "Switched mode text"))
                      (should (eq major-mode 'text-mode))))
                (dolist (b (list b-file b-mode))
                  (when (buffer-live-p b)
                    (with-current-buffer b
                      (set-visited-file-name nil)
                      (set-buffer-modified-p nil))
                    (kill-buffer b)))))))
      (when (buffer-live-p occupied) (kill-buffer occupied))
      (when (buffer-live-p restored) (kill-buffer restored))
      (when gnosis-db (ignore-errors (gnosis-sqlite-close gnosis-db)))
      (delete-directory gnosis-dir t)
      (delete-directory warm-restart-directory t))))

(ert-deftest warm-restart-gnosis-inbox-refuses-cross-database-restore ()
  ;; An inbox saved under collection A must not bind to collection B when
  ;; `gnosis-dir' changes between sessions.
  (require 'gnosis)
  (require 'gnosis-inbox)
  (let* ((warm-restart-directory (make-temp-file "romacs-wr-gnosis-c5-" t))
         (dir-a (file-name-as-directory (make-temp-file "romacs-wr-gdir-a-" t)))
         (dir-b (file-name-as-directory (make-temp-file "romacs-wr-gdir-b-" t)))
         (gnosis-dir dir-a)
         (gnosis-db nil)
         (pdf-a (expand-file-name "LectureA.pdf" dir-a))
         image)
    (unwind-protect
        (save-window-excursion
          (write-region "%PDF-1.4\n" nil pdf-a nil 'silent)
          (gnosis--ensure-db)
          (gnosis-inbox-add
           (list (list :type "basic" :keimenon "From collection A?" :answer '("A")
                       :kind "lecture" :source pdf-a :page 1 :agent "test" :reason "r")))
          (gnosis-inbox)
          (setq image (warm-restart-write))
          ;; Verify the saved descriptor records collection A's canonical DB path.
          (let* ((rec (cl-find "*Gnosis Inbox*"
                               (plist-get (car (warm-restart--read image)) :buffers)
                               :key (lambda (r) (plist-get r :name)) :test #'equal))
                 (misc (plist-get rec :misc)))
            (should (equal (plist-get misc :db-path) (gnosis-inbox--canonical-db-path dir-a))))
          (kill-buffer "*Gnosis Inbox*")
          (warm-restart--gnosis-close-db)
          ;; Switch to collection B before restoring.
          (setq gnosis-dir dir-b)
          (warm-restart-restore-image image)
          ;; Restoring mismatched inbox must not open collection B's DB or bind A's inbox.
          (should-not gnosis-db)
          (with-current-buffer "*Gnosis Inbox*"
            (should buffer-read-only)
            (should-not (gnosis-inbox--live-p))
            (should-not (derived-mode-p 'gnosis-inbox-mode))
            (should (string-match-p "Gnosis inbox not restored" (buffer-string)))
            (should (string-match-p "does not match" (buffer-string)))
            (should-error (gnosis-inbox-accept) :type 'user-error))
          ;; Collection A's inbox remains pending and collection B has zero cards.
          (let ((gnosis-dir dir-a))
            (should (= 1 (gnosis-inbox-count))))
          (gnosis--ensure-db)
          (should (= 0 (length (gnosis-select 'id 'themata nil t)))))
      (when-let* ((b (get-buffer "*Gnosis Inbox*"))) (kill-buffer b))
      (when gnosis-db (ignore-errors (gnosis-sqlite-close gnosis-db)))
      (delete-directory dir-a t)
      (delete-directory dir-b t)
      (delete-directory warm-restart-directory t))))

(define-derived-mode warm-restart-tests--skip-mode fundamental-mode "Skip")

(ert-deftest warm-restart-handler-skip-declines-without-rescue ()
  (let* ((dir (make-temp-file "romacs-wr-skip-" t))
         (buffers (make-hash-table :test #'equal))
         (warm-restart--problems nil))
    (unwind-protect
        (progn
          (let ((desktop-buffer-mode-handlers
                 (cons (cons 'warm-restart-tests--skip-mode
                             (lambda (_file _name _misc)
                               (when (eq warm-restart-handler-skipped 'armed)
                                 (setq warm-restart-handler-skipped t))
                               nil))
                       desktop-buffer-mode-handlers)))
            (warm-restart--restore-buffer
             (list :id "s1" :name "wr-skipped-chat" :strategy 'handler :mode 'warm-restart-tests--skip-mode
                   :misc '(:session "s1" :draft "") :point 1 :directory dir)
             [] buffers)
            (should-not (gethash "s1" buffers :missing))
            (should (warm-restart--keep-p '(:buffers 0 :skipped 1 :records 2)))
            (should-not (get-buffer "wr-skipped-chat"))
            (should-not warm-restart--problems)
            (should-not warm-restart-handler-skipped))
          (let ((desktop-buffer-mode-handlers
                 (cons (cons 'warm-restart-tests--skip-mode #'ignore) desktop-buffer-mode-handlers)))
            (warm-restart--restore-buffer
             (list :id "s2" :name "wr-failed-chat" :strategy 'handler :mode 'warm-restart-tests--skip-mode
                   :misc '(:session "s2" :draft "unsaved") :point 1 :directory dir)
             [] buffers)
            (should (buffer-live-p (get-buffer "wr-failed-chat")))
            (should warm-restart--problems)))
      (when-let* ((b (get-buffer "wr-skipped-chat")))
        (with-current-buffer b (set-buffer-modified-p nil))
        (kill-buffer b))
      (when-let* ((b (get-buffer "wr-failed-chat")))
        (with-current-buffer b (set-buffer-modified-p nil))
        (kill-buffer b))
      (delete-directory dir t))))

(defvar romacs-org-chrome--heading-overlays)

(defun warm-restart-tests--write-view (file name)
  "Write an image with edits to FILE and an indirect view NAME, then kill both."
  (with-temp-file file (insert "disk\n"))
  (with-current-buffer (find-file-noselect file)
    (buffer-enable-undo)
    (goto-char (point-max))
    (insert "line  \n")
    (undo-boundary)
    (goto-char 4)
    (with-current-buffer (clone-indirect-buffer name nil) (text-mode) (goto-char 2)))
  (prog1 (warm-restart-write)
    (with-current-buffer (get-file-buffer file) (set-buffer-modified-p nil) (kill-buffer))))

(ert-deftest warm-restart-indirect-modes-preserve-base-edits-even-after-wake ()
  (dolist (startup '(nil t))
    (let* ((warm-restart-directory (make-temp-file "warm-base-" t))
           (file (expand-file-name "base.el" warm-restart-directory))
           (name (generate-new-buffer-name "wr-view"))
           (expected (if startup "disk\nline  \nnew  \n" "disk\nline  \n"))
           (trimmed nil))
      (unwind-protect
          (save-window-excursion
            (let* ((image (warm-restart-tests--write-view file name))
                   (text-mode-hook (list #'delete-trailing-whitespace (lambda () (setq trimmed (buffer-string))))))
              (warm-restart-tests--restore-image image startup)
              (when startup
                (with-current-buffer (get-file-buffer file)
                  (save-excursion (goto-char (point-max)) (insert "new  \n") (undo-boundary))))
              (with-current-buffer name
                (should (eq (and warm-restart--deferred t) startup))
                (warm-restart--wake (current-buffer))
                (should (eq major-mode 'text-mode))
                (should (eq (get-file-buffer file) (buffer-base-buffer)))
                (should (= (point) 2))
                (should (equal trimmed (if startup "disk\nline\nnew\n" "disk\nline\n")))
                (should (equal (buffer-string) expected))))
            (with-current-buffer (get-file-buffer file)
              (should (equal (buffer-string) expected))
              (should (buffer-modified-p))
              (should (= (point) 4))
              (undo-only)
              (should (equal (buffer-string) (if startup "disk\nline  \n" "disk\n")))))
        (when-let* ((base (get-file-buffer file)))
          (with-current-buffer base (set-buffer-modified-p nil) (kill-buffer)))
        (delete-directory warm-restart-directory t)))))

(ert-deftest warm-restart-a-deferred-mode-must-not-replace-carried-text-or-undo ()
  (let* ((warm-restart--defer t)
         (text-mode-hook (list (lambda () (erase-buffer) (insert "template"))))
         (record (list :id "text" :mode 'text-mode :strategy 'text :name "wr-delayed"
                       :blob 0 :point 2 :modified t :directory temporary-file-directory))
         (buffers (make-hash-table :test #'equal)))
    (unwind-protect
        (progn
          (warm-restart--restore-buffer record ["draft"] buffers)
          (with-current-buffer (gethash "text" buffers)
            (should warm-restart--deferred)
            (buffer-enable-undo)
            (goto-char (point-max))
            (insert "!")
            (undo-boundary)
            (warm-restart--wake (current-buffer))
            (should (eq major-mode 'text-mode))
            (should (equal (buffer-string) "draft!"))
            (should (buffer-modified-p))
            (undo-only)
            (should (equal (buffer-string) "draft"))))
      (when-let* ((buffer (gethash "text" buffers)))
        (with-current-buffer buffer (set-buffer-modified-p nil))
        (kill-buffer buffer)))))

(ert-deftest warm-restart-a-carried-hexl-view-is-already-encoded ()
  (require 'hexl)
  (let* ((view "00000000: 5a62 6364                                Zbcd\n")
         (record (list :id "hex" :mode 'hexl-mode :strategy 'text :name "wr-hex"
                       :blob 0 :point 1 :modified t :directory temporary-file-directory))
         (buffers (make-hash-table :test #'equal)))
    (unwind-protect
        (progn
          (warm-restart--restore-buffer record (vector view) buffers)
          (with-current-buffer (gethash "hex" buffers)
            (should (eq major-mode 'hexl-mode))
            (should (= hexl-max-address 15))
            (should (equal (buffer-string) view))))
      (when-let* ((buffer (gethash "hex" buffers)))
        (with-current-buffer buffer (set-buffer-modified-p nil))
        (kill-buffer buffer)))))

(ert-deftest warm-restart-a-modified-file-keeps-mode-overlays-on-carried-text ()
  ;; Carried text must be inserted before file and major modes run so
  ;; evaporating mode overlays (Org chrome, tables) are built on the final
  ;; text rather than erased by `warm-restart--put-text'.
  (require 'org-display)
  (require 'org-table-display)
  (let* ((dir (make-temp-file "romacs-wr-org-" t))
         (file (expand-file-name "notes.org" dir))
         (carried "#+title: Notes\n\n* Section\n\n| A | B |\n|---+---|\n| 1 | 2 |\n")
         (record (list :id "org-f" :name "notes.org" :strategy 'file :file file
                       :mode 'org-mode :point 1 :blob 0 :modified t :directory dir))
         (org-presentation t))
    (unwind-protect
        (progn
          (write-region "#+title: Old\n\n* Disk\n" nil file nil 'silent)
          (let ((warm-restart--defer nil) (warm-restart--problems nil))
            (warm-restart--restore-buffer record (vector carried) (make-hash-table :test #'equal)))
          (save-window-excursion
            (switch-to-buffer (get-file-buffer file))
            (romacs-org-table--windows-changed (selected-frame))
            (should (equal (buffer-string) carried))
            (should (buffer-modified-p))
            (should org-display--active)
            (let ((ovs (overlays-in (point-min) (point-max))))
              (font-lock-ensure)
              (should (eq (get-text-property 10 'face) 'org-document-title))
              (should (cl-some (lambda (o) (eq (overlay-get o 'romacs-org-chrome) 'heading)) ovs))
              (should (cl-some (lambda (o) (overlay-get o 'romacs-org-table)) ovs)))
            (should (cl-every #'overlay-buffer romacs-org-chrome--heading-overlays))))
      (when-let* ((b (get-file-buffer file)))
        (with-current-buffer b (set-buffer-modified-p nil))
        (kill-buffer b))
      (delete-directory dir t))))

(ert-deftest warm-restart-a-text-buffer-keeps-mode-overlays-on-carried-text ()
  ;; Non-file text buffers (including ones reusing an existing buffer already
  ;; in the target major mode) initialize their mode after inserting carried text.
  (require 'org-display)
  (require 'org-table-display)
  (let* ((dir (make-temp-file "romacs-wr-org-txt-" t))
         (name "*wr-org-text*")
         (carried "#+title: Scratch\n\n* Topic\n\n| K | V |\n|---+---|\n| x | y |\n")
         (record (list :id "org-t" :name name :strategy 'text :mode 'org-mode
                       :point 1 :blob 0 :modified t :directory dir))
         (org-presentation t))
    (unwind-protect
        (progn
          (with-current-buffer (get-buffer-create name) (org-mode))
          (let ((warm-restart--defer nil) (warm-restart--problems nil))
            (warm-restart--restore-buffer record (vector carried) (make-hash-table :test #'equal)))
          (save-window-excursion
            (switch-to-buffer name)
            (romacs-org-table--windows-changed (selected-frame))
            (should (equal (buffer-string) carried))
            (should (buffer-modified-p))
            (let ((ovs (overlays-in (point-min) (point-max))))
              (should (cl-some (lambda (o) (eq (overlay-get o 'romacs-org-chrome) 'heading)) ovs))
              (should (cl-some (lambda (o) (overlay-get o 'romacs-org-table)) ovs)))))
      (when-let* ((b (get-buffer name)))
        (with-current-buffer b (set-buffer-modified-p nil))
        (kill-buffer b))
      (delete-directory dir t))))
