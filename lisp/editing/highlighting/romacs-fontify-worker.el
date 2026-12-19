;;; romacs-fontify-worker.el --- Reuse a parser across Font Lock jobs  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; A bounded set of buffers can keep a private tree-sitter parser between
;; jobs.  A revision identifies the text that the next edit may replace.

;;; Code:

(require 'romacs-fontify-setup)

(defvar-local romacs-fontify--worker nil "Private isolate for this buffer's parser.")
(defvar-local romacs-fontify--edit nil
  "Pending replacement as [BASE-TOKEN BEGIN UNCHANGED-SUFFIX TICK GENERATION].")
(defvar romacs-fontify--leases nil "Buffers with a private parser worker.")
(defvar-local romacs-fontify--expiry nil "Idle retirement timer for this buffer.")

(defun romacs-fontify--release ()
  "Release this buffer's private worker, leaving completed blocks usable."
  (when (timerp romacs-fontify--expiry)
    (cancel-timer romacs-fontify--expiry)
    (setq romacs-fontify--expiry nil))
  (let ((worker romacs-fontify--worker))
    (setq romacs-fontify--worker nil romacs-fontify--edit nil
          romacs-fontify--leases (delq (current-buffer) romacs-fontify--leases))
    (when (and worker (isolate-live-p worker))
      ;; Preparation and the job can settle in either order when a
      ;; queued job is cancelled.  Only the final callback can retire.
      (unless (isolate-retire worker)
        (dolist (entry (aref worker 5))
          (isolate-on-done (cdr entry) (lambda (_) (isolate-retire worker))))))))

(defun romacs-fontify--idle ()
  "Reset the retirement deadline after a completed parser job."
  (when (timerp romacs-fontify--expiry) (cancel-timer romacs-fontify--expiry))
  (setq romacs-fontify--expiry
        (run-at-time 30 nil #'romacs-fontify--expire (current-buffer) romacs-fontify--worker)))

(defun romacs-fontify--expire (buffer worker)
  "Retire idle WORKER if BUFFER still owns it."
  (when (and (buffer-live-p buffer) (zerop (isolate-pending worker)))
    (with-current-buffer buffer
      (when (eq worker romacs-fontify--worker)
        (romacs-fontify--release)))))

(defun romacs-fontify--acquire (features)
  "Reserve a bounded parser worker prepared with FEATURES, if available."
  (when (and (bound-and-true-p treesit-font-lock-settings)
             (< (length romacs-fontify--leases) (min 2 (isolate--pool-size)))
             (or (null isolate-queue-limit) (> isolate-queue-limit 1)))
    (when-let* ((worker (condition-case nil
                            (isolate-create :name "Font Lock" :require features)
                          (isolate-error nil))))
      (push (current-buffer) romacs-fontify--leases)
      (setq romacs-fontify--worker worker))))

(defun romacs-fontify--snapshot ()
  "Snapshot the replacement text, or the full text for a fresh worker."
  (save-restriction
    (widen)
    (when romacs-fontify--edit
      (narrow-to-region (aref romacs-fontify--edit 1)
                        (- (point-max) (aref romacs-fontify--edit 2))))
    (buffer-snapshot)))

(defconst romacs-fontify--mirror
  '(lambda (snapshot edit token)
     (let ((buffer (if edit (get-buffer "*Font Lock parser*")
                     (generate-new-buffer "*Font Lock parser*"))))
       (unless (buffer-live-p buffer) (error "Missing worker buffer"))
       (with-current-buffer buffer
         (if edit
             (let ((inhibit-read-only t))
               (unless (eql (aref edit 0) (bound-and-true-p romacs-fontify--revision))
                 (error "Stale worker revision"))
               (goto-char (snapshot-begin snapshot))
               (delete-region (point) (- (point-max) (aref edit 2)))
               (insert (snapshot-string snapshot)))
           (buffer-disable-undo)
           (insert (snapshot-string snapshot))
           (set-buffer-modified-p nil)
           (goto-char (snapshot-point snapshot))
           (setq default-directory (aref snapshot 8))
           (let ((tick (buffer-chars-modified-tick)))
             (funcall (snapshot-mode snapshot))
             (unless (= tick (buffer-chars-modified-tick))
               (error "Mode modified worker text")))
           (setq buffer-read-only t))
         (set (make-local-variable 'romacs-fontify--revision) token))
       buffer))
  "Worker form applying one versioned replacement to its private parser buffer.")

(defconst romacs-fontify--job-shippable
  '(lambda (plist)
     (let ((ok t)
           (plain (lambda (v)
                    (or (symbolp v) (numberp v)
                        (and (stringp v) (null (text-properties-at 0 v))
                             (null (next-property-change 0 v)))))))
       (while (and ok plist)
         (let ((value (nth 1 plist)) (n 0))
           (when (or (keymapp value) (and (consp value) (functionp value)))
             (setq ok nil value nil))
           (if (consp value)
               (while (and ok value)
                 (if (and (consp value) (< n 32))
                     (setq ok (funcall plain (car value)) value (cdr value) n (1+ n))
                   (setq ok (funcall plain value) value nil)))
             (setq ok (and ok (funcall plain value)))))
         (setq plist (nthcdr 2 plist)))
       ok))
  "Worker form: non-nil when PLIST holds only plain shippable property values.")

(defconst romacs-fontify--job-scan
  '(lambda (from to)
     (let ((pos from))
       (while (and pos (< pos to))
         (setq pos (text-property-not-all pos to 'fontified t))
         (when pos (jit-lock-function pos)))))
  "Worker form: fontify unfontified chunks in FROM..TO via `jit-lock-function'.")

(defconst romacs-fontify--job-top-info
  '(lambda (end limit block)
     (when (memq major-mode '(emacs-lisp-mode lisp-data-mode lisp-interaction-mode))
       (let* ((ppss (syntax-ppss end)) (top (or (nth 8 ppss) (car (nth 9 ppss)))))
         (when top
           (cons top
                 (and (null (nth 8 ppss))
                      (save-excursion
                        (let* ((bound (min limit (+ end block)))
                               (target (- (car ppss) (length (nth 9 ppss))))
                               (_ (syntax-propertize bound))
                               (res (parse-partial-sexp end bound target nil ppss)))
                          (and (null (nth 9 res)) (null (nth 8 res)) (point))))))))))
  "Worker form: enclosing (TOP-START . TOP-END) crossing END in Lisp modes.")

(provide 'romacs-fontify-worker)
;;; romacs-fontify-worker.el ends here
