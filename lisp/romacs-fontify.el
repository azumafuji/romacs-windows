;;; romacs-fontify.el --- Font Lock of large buffers in a worker isolate  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:

;; A large buffer a window shows is fontified ahead of redisplay in a
;; worker isolate (lisp/vm/isolate.el) from a snapshot of its text, once
;; the session idles after a window first shows it: the worker
;; runs the buffer's major mode on its own copy, turns on Font Lock and
;; calls `jit-lock-function' over it chunk by chunk, as this session's
;; redisplay would, starting where the window's text ends.  It
;; streams the text properties that left, block by block, as frozen
;; messages.  When redisplay here asks Font Lock for a region the worker
;; has covered, `font-lock-fontify-region' puts the worker's properties
;; on it instead of fontifying it again, which costs a fraction of a
;; millisecond where fontifying costs a hundred or more.  Regions the
;; worker has not reached are fontified here as usual, so nothing ever
;; waits for the worker.  The worker is retired once its job is done:
;; fontifying a large buffer leaves it hundreds of megabytes of private
;; memory, and a new one starts in a fraction of a second.
;;
;; Results apply only while the snapshot is current
;; (`buffer-snapshot-current-p': the text, the mode, the generation) and
;; the worker's Font Lock setup is the session's (a fingerprint of the
;; keywords and region functions, so a user's mode hooks that add
;; keywords make the buffer fontify here).  In proved Lisp modes
;; (`romacs-fontify--incremental-modes', without semantic highlighting or
;; custom region extenders), an edit retains finalized prefix blocks
;; strictly before the edit's backward-safe boundary (backing over lines,
;; line continuations, `font-lock-multiline', literals, and holes so no
;; multiline span crosses the prefix boundary) and the idle refill job
;; fontifies only the dirty tail.  Classic C/C++ modes and any other mode
;; fall back to full invalidation: `c-found-types' and
;; `c-fontify-new-found-type' mutate highlighting retroactively across
;; the whole buffer and a fresh worker lacks prior `c-found-types'
;; provenance.  A buffer no window shows is never snapshotted: redisplay
;; fontifies it once shown, as GNU's jit-lock does, and its job starts
;; then.  GNU's stealth fontification, a user's opt-in
;; (`jit-lock-stealth-time'), still fontifies hidden buffers in the
;; session.  Property values that are not plain data (keymaps, functions,
;; nested lists) are not sent: such a run stays a hole the session
;; fontifies itself.  ledger/divergences VM2-FONTIFY-ISOLATE.

;;; Code:

(defgroup romacs-fontify nil
  "Font Lock of large buffers in a worker isolate."
  :group 'font-lock)

(defcustom romacs-fontify-isolate t
  "Whether large buffers a window shows are fontified in a worker.
The worker runs ahead of redisplay, and only when this session restored
from a world, so a worker adopts it."
  :type 'boolean)

(defcustom romacs-fontify-isolate-modes
  '((emacs-lisp-mode) (lisp-data-mode) (lisp-interaction-mode)
    (c-mode cc-mode) (c++-mode cc-mode))
  "Major modes fontified in a worker, each with the features its worker
loads before its first job (a worker whose job loads more is retired)."
  :type '(alist :key-type symbol :value-type (repeat symbol)))

(defcustom romacs-fontify-isolate-size 65536
  "Buffers with fewer characters than this are fontified in the session only."
  :type 'natnum)

(defcustom romacs-fontify-isolate-delay 2.0
  "Idle seconds after an edit before a buffer is snapshotted again."
  :type 'number)

(defcustom romacs-fontify-isolate-variables
  '(jit-lock-chunk-size font-lock-maximum-decoration
    c-default-style c-doc-comment-style c-font-lock-extra-types c++-font-lock-extra-types)
  "Variables whose session values the worker fontifies with."
  :type '(repeat symbol))

(defconst romacs-fontify--block 8192
  "Characters per block of results: what a message from the worker covers.")
(defconst romacs-fontify--backward-limit (* 2 romacs-fontify--block)
  "Max characters backward an edit scans before falling back to a full drop.")
(defconst romacs-fontify--backward-steps 16
  "Max backward scan iterations per edit before falling back to a full drop.")
(defconst romacs-fontify--incremental-modes
  '(emacs-lisp-mode lisp-data-mode lisp-interaction-mode)
  "Modes whose finalized prefix blocks may survive tail edits.
Classic C/C++ modes fall back to full invalidation because CC Mode's
`c-found-types' and `c-fontify-new-found-type' invalidate earlier blocks
retroactively and a fresh worker lacks prior type provenance.")
(defconst romacs-fontify--safe-extend-functions
  '(font-lock-extend-region-wholelines font-lock-extend-region-multiline
    elisp-extend-region-to-whole-defuns)
  "Extend-region functions safe for prefix reuse when semantic font-lock is off.")
(defconst romacs-fontify--literal-faces
  '(font-lock-string-face font-lock-doc-face font-lock-doc-markup-face
    font-lock-comment-face font-lock-comment-delimiter-face)
  "Faces marking syntactic strings, docstrings, or comments.")

(defvar romacs-fontify--tokens 0 "The last job token this session issued.")
(defvar romacs-fontify--jobs (make-hash-table :test 'eql) "Job tokens to their buffers.")
(defvar romacs-fontify-last-error nil "The last worker error, (BUFFER-NAME . ERROR).")

(defvar-local romacs-fontify-after-frame nil
  "Non-nil if a typed character shows before its fontification.
After `self-insert-command', redisplay draws the edit's frame with the
faces the text has, the character's inherited from its neighbour, and
fontifies in the frame after it, unless more keys come first: their
frames are drawn the same way while their edits stay within
`romacs-treesit-show-before-parse' bytes.  Classic C modes set it
(`c-common-init'), whose fontification of a typed character takes longer
than a frame.")

(defvar-local romacs-fontify--state nil
  "This buffer's worker job: [TOKEN SNAPSHOT FUTURE FINGERPRINT BLOCKS DONE
SETUP VALID CHARS-TICK FROM-BLOCK BEFORE-OK].
TOKEN is nil when retaining VALID finalized prefix blocks after an edit;
BLOCKS holds nil or (PLISTS RUNS HOLES NAMES TOP-INFO) per block;
BEFORE-OK records that `before-change-functions' saw CHARS-TICK intact.")
(defvar-local romacs-fontify--refused nil
  "Non-nil once the worker's Font Lock setup differed from this buffer's.")
(defvar-local romacs-fontify--timer nil "The idle timer that snapshots this buffer again.")

;;;; The job, run in the worker

;; A lambda form, not a symbol: the worker's world does not hold this
;; module (ledger/divergences VM2-ISOLATE-GLOBALS).

(defconst romacs-fontify--fingerprint
  '(lambda ()
     (let ((print-length nil) (print-level nil) (print-circle t)
           (keywords (if (eq (car-safe font-lock-keywords) t) (nth 1 font-lock-keywords) font-lock-keywords))
           (syntax (lambda (table)
                     (and table (let ((c 0) entries)
                                  (while (< c 256) (push (aref table c) entries) (setq c (1+ c)))
                                  entries)))))
       (secure-hash 'sha1 (prin1-to-string
                           (list keywords font-lock-keywords-case-fold-search font-lock-keywords-only
                                 font-lock-fontify-region-function font-lock-extend-region-functions
                                 font-lock-extra-managed-props syntax-propertize-function
                                 font-lock-syntactic-face-function jit-lock-chunk-size
                                 (bound-and-true-p elisp-fontify-semantically)
                                 (funcall syntax (syntax-table)) (funcall syntax font-lock-syntax-table))))))
  "A digest of what decides a buffer's Font Lock results: its keywords, as
written, the functions that find and fontify regions and the syntax of
the first 256 characters.  A form, so the worker computes it as the
session does.")

(defun romacs-fontify--syntax (table)
  "TABLE's entries for the characters 0..255, a vector; nil without TABLE."
  (when table
    (let ((entries (make-vector 256 nil)) (c 0))
      (while (< c 256) (aset entries c (aref table c)) (setq c (1+ c)))
      entries)))

(defun romacs-fontify--syntax-same-p (cached table)
  "Whether TABLE's entries for 0..255 equal CACHED (a 256-vector or nil)."
  (cond ((null table) (null cached))
        ((null cached) nil)
        (t (let ((c 0) (same t))
             (while (and same (< c 256))
               (unless (equal (aref cached c) (aref table c)) (setq same nil))
               (setq c (1+ c)))
             same))))

(defun romacs-fontify--setup ()
  "The current buffer's Font Lock setup as objects and syntax tables."
  (vector font-lock-keywords font-lock-keywords-case-fold-search font-lock-keywords-only
          font-lock-fontify-region-function font-lock-extend-region-functions
          font-lock-extra-managed-props syntax-propertize-function
          font-lock-syntactic-face-function jit-lock-chunk-size
          (romacs-fontify--syntax (syntax-table)) (romacs-fontify--syntax font-lock-syntax-table)
          (bound-and-true-p elisp-fontify-semantically)))

(defconst romacs-fontify--job
  `(lambda (snapshot token block start &optional from-block)
     (with-snapshot-buffer snapshot
       ;; Font Lock through jit-lock, as the session's redisplay runs it;
       ;; a batch VM would refuse to turn it on.
       (let ((noninteractive nil)) (font-lock-mode 1))
       (unless jit-lock-mode (error "No jit-lock in %s" major-mode))
       (let* ((limit (point-max))
              (count (/ (+ (- limit 1) block -1) block))
              (base (min (max 0 (or from-block 0)) count))
              (fingerprint (funcall ,romacs-fontify--fingerprint))
              (plain (lambda (value)
                       (or (symbolp value) (numberp value)
                           (and (stringp value) (null (text-properties-at 0 value))
                                (null (next-property-change 0 value))))))
              (shippable (lambda (plist)
                           (let ((ok t))
                             (while (and ok plist)
                               (let ((value (nth 1 plist)) (n 0))
                                 (if (consp value)
                                     (while (and ok value)
                                       (if (and (consp value) (< n 32))
                                           (setq ok (funcall plain (car value)) value (cdr value) n (1+ n))
                                         (setq ok (funcall plain value) value nil)))
                                   (setq ok (funcall plain value))))
                               (setq plist (nthcdr 2 plist)))
                             ok)))
              ;; Redisplay's walk: fontify the first unfontified chunk, again.
              (scan (lambda (from to)
                      (let ((pos from))
                        (while (and pos (< pos to))
                          (setq pos (text-property-not-all pos to 'fontified t))
                          (when pos (jit-lock-function pos))))))
              (emit (lambda (i)
                      (let ((beg (1+ (* i block))) (table (make-hash-table :test 'equal))
                            end pos plists runs holes)
                        (setq end (min limit (+ beg block)) pos beg)
                        (while (< pos end)
                          (let ((next (next-property-change pos nil end))
                                (props (text-properties-at pos)) kept)
                            (while props
                              (unless (eq (car props) 'fontified)
                                (push (car props) kept) (push (nth 1 props) kept))
                              (setq props (nthcdr 2 props)))
                            (setq kept (nreverse kept))
                            (when kept
                              (if (funcall shippable kept)
                                  (let ((index (gethash kept table)))
                                    (unless index
                                      (setq index (hash-table-count table))
                                      (puthash kept index table)
                                      (push kept plists))
                                    (push pos runs) (push next runs) (push index runs))
                                (push (cons pos next) holes)))
                            (setq pos next)))
                        (let ((top-info
                               (when (memq major-mode '(emacs-lisp-mode lisp-data-mode lisp-interaction-mode))
                                 (let* ((ppss (syntax-ppss end))
                                        (top (or (nth 8 ppss) (car (nth 9 ppss)))))
                                   (when top
                                     (cons top
                                           (and (null (nth 8 ppss))
                                                (save-excursion
                                                  (let* ((bound (min limit (+ end block)))
                                                         (target (- (car ppss) (length (nth 9 ppss))))
                                                         (_ (syntax-propertize bound))
                                                         (res (parse-partial-sexp end bound target nil ppss)))
                                                    (and (null (nth 9 res)) (null (nth 8 res)) (point)))))))))))
                          (isolate-send 'parent (list 'romacs-fontify token fingerprint beg end
                                                      (vconcat (nreverse plists)) (vconcat (nreverse runs))
                                                      (nreverse holes) top-info))))))
              ;; A block is final once the chunk after it is fontified: a
              ;; chunk's fontification reaches back to its line's start.
              (finish (lambda (i)
                        (funcall scan (1+ (* i block)) (min limit (+ 1 (* (1+ i) block) jit-lock-chunk-size)))
                        (funcall emit i))))
         (when (< base count)
           (let* ((first (min (max base (/ (- start 1) block)) (1- count)))
                  (i first))
             (while (< i count) (funcall finish i) (setq i (1+ i)))
             (setq i base)
             (while (< i first) (funcall finish i) (setq i (1+ i)))
             ;; The block where the walk began saw the wrap last.
             (when (> first base) (funcall emit first))
             ;; What fontification found later unfontifies text it already
             ;; fontified (cc-mode's new types): redisplay would come back to it.
             (let ((round 0) again)
               (while (and (< round 3)
                           (progn
                             (setq again nil i base)
                             (while (< i count)
                               (when (text-property-not-all (1+ (* i block)) (min limit (+ 1 (* (1+ i) block))) 'fontified t)
                                 (push i again))
                               (setq i (1+ i)))
                             again))
                 (dolist (j (nreverse again)) (funcall finish j))
                 (setq round (1+ round))))))
         (list token fingerprint count)))))

(defun romacs-fontify-fingerprint ()
  "A digest of what decides the current buffer's Font Lock results."
  (funcall (eval romacs-fontify--fingerprint t)))

;;;; Starting and dropping

(defun romacs-fontify--wanted-p ()
  "Whether the current buffer should be fontified in a worker now: a
window shows it, and it is large, in a mode of
`romacs-fontify-isolate-modes', with jit-lock on and no active job."
  (and romacs-fontify-isolate
       (fboundp 'isolate-spawn)
       (eq isolate-boot 'world) isolate-world
       (not (and romacs-fontify--state (aref romacs-fontify--state 0)))
       (not romacs-fontify--refused)
       (get-buffer-window nil t)
       (not (buffer-base-buffer))
       font-lock-mode (bound-and-true-p jit-lock-mode)
       (assq major-mode romacs-fontify-isolate-modes)
       (>= (buffer-size) romacs-fontify-isolate-size)))

(defun romacs-fontify--bindings ()
  "`romacs-fontify-isolate-variables' as the session has them, the freezable ones."
  (let (bindings)
    (dolist (variable romacs-fontify-isolate-variables (nreverse bindings))
      (when (boundp variable)
        (let ((value (default-value variable)))
          (when (condition-case nil (progn (freeze value) t) (error nil))
            (push (cons variable value) bindings)))))))

(defun romacs-fontify--start (&optional buffer)
  "Fontify BUFFER in a worker, if it is one that wants it; the job's
state, or nil.  Nothing for a buffer killed meanwhile."
  (when (buffer-live-p (or buffer (current-buffer)))
    (with-current-buffer (or buffer (current-buffer))
      (setq romacs-fontify--timer nil)
      (when (romacs-fontify--wanted-p)
        (let* ((require (cdr (assq major-mode romacs-fontify-isolate-modes)))
               (worker (isolate-pooled-worker require 'busy)))
          (cond ((eq worker 'busy)
                 (romacs-fontify--later))
                (worker (romacs-fontify--submit worker require))))))))

(defun romacs-fontify--later ()
  "Wait a full delay from now, then check whether the session is idle."
  (setq romacs-fontify--timer
        (run-at-time romacs-fontify-isolate-delay nil #'romacs-fontify--retry (current-buffer))))

(defun romacs-fontify--retry (buffer)
  "Fontify BUFFER again after a delay, once the session
has been idle `romacs-fontify-isolate-delay' seconds: at once if it already
has, never in a pause between keys."
  (when (buffer-live-p buffer)
    (with-current-buffer buffer
      (setq romacs-fontify--timer
            (run-with-idle-timer romacs-fontify-isolate-delay nil #'romacs-fontify--start buffer)))))

(defun romacs-fontify--block-count ()
  "Number of blocks covering the current buffer."
  (/ (+ (buffer-size) romacs-fontify--block -1) romacs-fontify--block))

(defun romacs-fontify--reusable-prefix (state new-count)
  "Reusable (BLOCKS . VALID) from dirty STATE for NEW-COUNT blocks, or nil."
  (when (and state (null (aref state 0)) (> (aref state 7) 0)
             (romacs-fontify--can-retain-p state)
             (= (buffer-chars-modified-tick) (aref state 8))
             (equal (romacs-fontify-fingerprint) (aref state 3)))
    (let* ((old (aref state 4)) (valid (min (aref state 7) (length old) new-count)))
      (when (and (> valid 0) (< valid new-count)
                 (< (* valid romacs-fontify--block) (save-restriction (widen) (point-max))))
        (let ((blocks (make-vector new-count nil)) (i 0))
          (while (< i valid) (aset blocks i (aref old i)) (setq i (1+ i)))
          (cons blocks valid))))))

(defun romacs-fontify--submit (worker require)
  "Snapshot this buffer and submit its fontification to WORKER with REQUIRE."
  (let* ((buffer (current-buffer))
         (window (get-buffer-window buffer t))
         ;; Redisplay has fontified what the window shows: the walk begins where it ends.
         (start (if window (window-end window) (point)))
         (count (romacs-fontify--block-count))
         (reused (romacs-fontify--reusable-prefix romacs-fontify--state count))
         (from-block (if reused (cdr reused) 0))
         (token (setq romacs-fontify--tokens (1+ romacs-fontify--tokens)))
         (snapshot (save-restriction (widen) (buffer-snapshot)))
         (future (condition-case nil
                     (isolate-spawn romacs-fontify--job snapshot token romacs-fontify--block start from-block
                                    :isolate worker :require require
                                    :bindings (romacs-fontify--bindings))
                   (isolate-error nil))))
    (when future
      (puthash token buffer romacs-fontify--jobs)
      (add-hook 'before-change-functions #'romacs-fontify--before-change nil t)
      (add-hook 'after-change-functions #'romacs-fontify--changed 90 t)
      (add-hook 'kill-buffer-hook #'romacs-fontify--drop nil t)
      (add-hook 'change-major-mode-hook #'romacs-fontify--drop nil t)
      (isolate-on-done future (lambda (future) (romacs-fontify--done buffer token future)))
      (setq romacs-fontify--state
            (romacs-fontify--new-state token snapshot future (car reused) from-block from-block)))))

(defun romacs-fontify--new-state (token snapshot future &optional blocks valid from-block)
  "The current buffer's state for job TOKEN of SNAPSHOT, FUTURE."
  (vector token snapshot future (romacs-fontify-fingerprint)
          (or blocks (make-vector (romacs-fontify--block-count) nil))
          nil (romacs-fontify--setup) (or valid 0)
          (snapshot-chars-tick snapshot) (or from-block 0) nil))

(defun romacs-fontify--stop-job (state)
  "Unregister STATE's active job and schedule its future's cancellation."
  (let ((token (aref state 0)) (future (aref state 2)))
    (when token
      (remhash token romacs-fontify--jobs)
      (aset state 0 nil))
    (aset state 2 nil)
    (aset state 5 nil)
    ;; Not here: this runs inside isolate delivery and redisplay's
    ;; fontification, and a cancel pumps the isolates.
    (when (and future (not (isolate-future-done-p future)))
      (run-at-time 0 nil #'romacs-fontify--cancel future))))

(defun romacs-fontify--schedule-retry ()
  "Cancel any pending timer and schedule a fresh idle refill."
  (when (timerp romacs-fontify--timer) (cancel-timer romacs-fontify--timer))
  (setq romacs-fontify--timer nil)
  ;; A filter or timer can edit while already idle.  Never count time
  ;; before the edit or add it to the delay for the next idle spell.
  (if (current-idle-time)
      (romacs-fontify--later)
    (romacs-fontify--retry (current-buffer))))

(defun romacs-fontify--drop (&optional again)
  "Forget the current buffer's worker results and stop its job; with
AGAIN, snapshot it again once the session has idled
`romacs-fontify-isolate-delay' seconds."
  (let ((state romacs-fontify--state))
    (when state
      (setq romacs-fontify--state nil)
      (romacs-fontify--stop-job state)))
  (remove-hook 'before-change-functions #'romacs-fontify--before-change t)
  (when (timerp romacs-fontify--timer) (cancel-timer romacs-fontify--timer))
  (setq romacs-fontify--timer nil)
  (when again (romacs-fontify--schedule-retry)))

(defun romacs-fontify--cancel (future)
  "Stop FUTURE's job, unless it has finished."
  (unless (isolate-future-done-p future)
    (condition-case nil (isolate-future-cancel future) (error nil))))

(defun romacs-fontify--refuse ()
  "Leave the current buffer to the session: its Font Lock setup is not the
worker's."
  (romacs-fontify--drop)
  (setq romacs-fontify--refused t))

(defun romacs-fontify--setup-current-p (state)
  "Whether the current buffer's Font Lock setup is still the one STATE's
fingerprint matched: the same objects and syntax, or ones with the same
digest."
  (or (let ((then (aref state 6)))
        (and (eq (aref then 0) font-lock-keywords)
             (eq (aref then 1) font-lock-keywords-case-fold-search)
             (eq (aref then 2) font-lock-keywords-only)
             (eq (aref then 3) font-lock-fontify-region-function)
             (eq (aref then 4) font-lock-extend-region-functions)
             (eq (aref then 5) font-lock-extra-managed-props)
             (eq (aref then 6) syntax-propertize-function)
             (eq (aref then 7) font-lock-syntactic-face-function)
             (eq (aref then 8) jit-lock-chunk-size)
             (eq (aref then 11) (bound-and-true-p elisp-fontify-semantically))
             (romacs-fontify--syntax-same-p (aref then 9) (syntax-table))
             (romacs-fontify--syntax-same-p (aref then 10) font-lock-syntax-table)))
      (and (equal (romacs-fontify-fingerprint) (aref state 3))
           (progn (aset state 6 (romacs-fontify--setup)) t))))

;;;; Incremental prefix retention

(defun romacs-fontify--literal-face-p (face)
  "Non-nil if FACE (a symbol or list of faces) includes a string or comment face."
  (if (consp face)
      (let ((found nil))
        (while (and (consp face) (not found))
          (when (memq (car face) romacs-fontify--literal-faces) (setq found t))
          (setq face (cdr face)))
        found)
    (and (memq face romacs-fontify--literal-faces) t)))

(defun romacs-fontify--plist-spanning-p (plist)
  "Non-nil if PLIST marks a `font-lock-multiline' or literal span."
  (or (plist-get plist 'font-lock-multiline)
      (romacs-fontify--literal-face-p (plist-get plist 'face))))

(defun romacs-fontify--block-run-at (block pos)
  "In BLOCK, (BEG END PLIST) covering POS, `(hole . BEG)', or nil."
  (let ((holes (nth 2 block)) (in-hole nil))
    (while (and holes (not in-hole))
      (let ((hole (car holes)))
        (when (and (<= (car hole) pos) (< pos (cdr hole))) (setq in-hole (car hole))))
      (setq holes (cdr holes)))
    (if in-hole
        (cons 'hole in-hole)
      (let* ((plists (nth 0 block)) (runs (nth 1 block))
             (low 0) (high (/ (length runs) 3)))
        (while (< low high)
          (let ((mid (/ (+ low high) 2)))
            (if (<= (aref runs (+ (* 3 mid) 1)) pos)
                (setq low (1+ mid))
              (setq high mid))))
        (let ((i (* 3 low)))
          (when (and (< i (length runs)) (<= (aref runs i) pos))
            (list (aref runs i) (aref runs (1+ i)) (aref plists (aref runs (+ i 2))))))))))

(defun romacs-fontify--walk-buffer-span (pos floor)
  "Walk POS backward to FLOOR over live multiline/literal runs; 0 on overrun."
  (let ((prev nil) (steps romacs-fontify--backward-steps))
    (while (and (> pos floor) (not (eql pos prev)) (> steps 0))
      (setq prev pos steps (1- steps))
      (when (get-text-property (1- pos) 'font-lock-multiline)
        (setq pos (or (previous-single-property-change pos 'font-lock-multiline nil floor) floor)))
      (when (and (> pos floor) (romacs-fontify--literal-face-p (get-text-property (1- pos) 'face)))
        (setq pos (or (previous-single-property-change pos 'face nil floor) floor))))
    (if (or (and (> pos floor) (not (eql pos prev)))
            (and (> floor 1) (= pos floor)
                 (or (get-text-property (1- pos) 'font-lock-multiline)
                     (romacs-fontify--literal-face-p (get-text-property (1- pos) 'face)))))
        0 pos)))

(defun romacs-fontify--walk-worker-span (blocks valid pos floor)
  "Walk POS backward to FLOOR over spanning runs/holes below VALID; 0 on overrun."
  (let ((going t) (steps romacs-fontify--backward-steps))
    (while (and going (> pos 1) (>= pos floor) (> steps 0))
      (let* ((idx (/ (- pos 2) romacs-fontify--block))
             (blk (and (< idx valid) (aref blocks idx)))
             (hit (and blk (romacs-fontify--block-run-at blk (1- pos)))))
        (cond ((eq (car-safe hit) 'hole) (setq pos (cdr hit) steps (1- steps)))
              ((and hit (romacs-fontify--plist-spanning-p (nth 2 hit))) (setq pos (nth 0 hit) steps (1- steps)))
              (t (setq going nil)))))
    (if (and going (or (< pos floor) (zerop steps))) 0 pos)))

(defun romacs-fontify--backward-pos (blocks valid beg)
  "Earliest position <= BEG an edit at BEG may affect, or 1 on bound overrun."
  (let* ((start (max 1 (1- (min beg (point-max)))))
         (floor (max 1 (- start romacs-fontify--backward-limit)))
         (pos start) (prev nil) (steps romacs-fontify--backward-steps))
    (while (and (> pos 1) (not (eql pos prev)) (> steps 0))
      (setq prev pos steps (1- steps) pos (romacs-fontify--walk-buffer-span pos floor))
      (when (> pos 1) (setq pos (romacs-fontify--walk-worker-span blocks valid pos floor)))
      (when (> pos 1)
        (goto-char pos) (setq pos (line-beginning-position))
        (when (and (> floor 1) (< pos floor)) (setq pos 0)))
      (when (> pos 1)
        (let ((cont romacs-fontify--backward-steps))
          (while (and (> pos 2) (> cont 0) (>= pos floor)
                      (eq (char-before pos) ?\n) (eq (char-before (1- pos)) ?\\))
            (goto-char (1- pos)) (setq pos (line-beginning-position) cont (1- cont)))
          (when (and (> pos 2) (eq (char-before pos) ?\n) (eq (char-before (1- pos)) ?\\))
            (setq pos 0)))))
    (if (or (<= pos 1) (and (not (eql pos prev)) (zerop steps))) 1 pos)))

(defun romacs-fontify--clean-boundary (blocks valid edit-pos)
  "Reduce VALID so no literal, multiline, hole, escape, or enclosing form
crosses block VALID-1 into EDIT-POS; fall back to 0 past two step-backs."
  (let ((tries 2) (pos edit-pos))
    (while (and (> valid 0)
                (let* ((boundary (* valid romacs-fontify--block))
                       (blk (and (< (1- valid) (length blocks)) (aref blocks (1- valid))))
                       (top (nth 4 blk))
                       (hit (and blk (< boundary (point-max)) (romacs-fontify--block-run-at blk boundary))))
                  (or (<= (point-max) boundary) (null blk)
                      (and top (or (null (cdr top)) (< pos (cdr top))))
                      (eq (car-safe hit) 'hole)
                      (and hit (romacs-fontify--plist-spanning-p (nth 2 hit)))
                      (get-text-property boundary 'font-lock-multiline)
                      (romacs-fontify--literal-face-p (get-text-property boundary 'face))
                      (eq (char-after boundary) ?\\))))
      (if (zerop tries) (setq valid 0)
        (let* ((boundary (* valid romacs-fontify--block))
               (top (car-safe (nth 4 (aref blocks (1- valid)))))
               (anchor (if (and top (< top boundary)) top boundary)))
          (setq tries (1- tries))
          (if (and top (> (- pos top) romacs-fontify--backward-limit))
              (setq valid 0)
            (setq pos (romacs-fontify--backward-pos blocks valid anchor)
                  valid (min (1- valid) (/ (1- pos) romacs-fontify--block)))))))
    valid))

(defun romacs-fontify--incremental-mode-p ()
  "Non-nil if the current buffer's mode and Font Lock hooks allow prefix reuse."
  (and (memq major-mode romacs-fontify--incremental-modes)
       (not (bound-and-true-p elisp-fontify-semantically))
       (null font-lock-extend-after-change-region-function)
       (let ((ok t) (fns font-lock-extend-region-functions))
         (while (and ok fns)
           (unless (memq (car fns) romacs-fontify--safe-extend-functions) (setq ok nil))
           (setq fns (cdr fns)))
         ok)))

(defun romacs-fontify--can-retain-p (state)
  "Non-nil if STATE holds finalized prefix blocks eligible for retention."
  (let ((snapshot (aref state 1)))
    (and (> (aref state 7) 0)
         (romacs-fontify--incremental-mode-p)
         (= (snapshot-begin snapshot) 1)
         (eq major-mode (snapshot-mode snapshot))
         (eql buffer-snapshot-generation (snapshot-generation snapshot))
         (romacs-fontify--setup-current-p state))))

(defun romacs-fontify--clear-tail (blocks from)
  "Set entries of BLOCKS at indices >= FROM to nil."
  (let ((i from) (n (length blocks)))
    (while (< i n) (aset blocks i nil) (setq i (1+ i)))))

(defun romacs-fontify--contiguous-blocks (blocks start)
  "Count contiguous non-nil entries in BLOCKS starting from START."
  (let ((i start) (n (length blocks)))
    (while (and (< i n) (aref blocks i)) (setq i (1+ i)))
    i))

(defun romacs-fontify--invalidate-tail (state beg)
  "Keep STATE's valid prefix before BEG, stop any active job, and schedule
a refill."
  (let* ((old-valid (aref state 7))
         (blocks (aref state 4))
         (new-valid (save-restriction
                      (widen)
                      (save-excursion
                        (let* ((pos (romacs-fontify--backward-pos blocks old-valid beg))
                               (dirty (min old-valid (/ (1- pos) romacs-fontify--block))))
                          (romacs-fontify--clean-boundary blocks dirty pos))))))
    (if (zerop new-valid)
        (romacs-fontify--drop t)
      (romacs-fontify--stop-job state)
      (aset state 7 new-valid)
      (aset state 8 (buffer-chars-modified-tick))
      (romacs-fontify--schedule-retry))))

(defun romacs-fontify--before-change (&rest _)
  "Verify no untracked text change occurred before this edit."
  (let ((state romacs-fontify--state))
    (when state
      (if (= (buffer-chars-modified-tick) (aref state 8))
          (aset state 10 t)
        (romacs-fontify--drop t)))))

(defun romacs-fontify--changed (&optional beg _end _old-len)
  "After a change at BEG: retain safe prefix blocks or drop, and refill later."
  (let ((state romacs-fontify--state))
    (when state
      (let ((before-ok (aref state 10)))
        (aset state 10 nil)
        (when (/= (buffer-chars-modified-tick) (aref state 8))
          (if (and before-ok (integerp beg) (romacs-fontify--can-retain-p state))
              (romacs-fontify--invalidate-tail state beg)
            (romacs-fontify--drop t)))))))

(defun romacs-fontify--done (buffer token future)
  "FUTURE, BUFFER's job TOKEN, has resolved: note it, or its error."
  (when (buffer-live-p buffer)
    (with-current-buffer buffer
      (let ((state romacs-fontify--state))
        (when (and state (eql (aref state 0) token))
          ;; The future holds the job, the snapshot's second copy.
          (aset state 2 nil)
          (remhash token romacs-fontify--jobs)
          (condition-case err
              (progn
                (isolate-await future 0)
                (if (buffer-snapshot-current-p (aref state 1) buffer)
                    (let* ((blocks (aref state 4))
                           (valid (romacs-fontify--contiguous-blocks blocks (aref state 7))))
                      (aset state 7 valid)
                      (when (= valid (length blocks)) (aset state 5 t)))
                  (romacs-fontify--drop t)))
            (error
             (romacs-fontify--clear-tail (aref state 4) (aref state 9))
             (setq romacs-fontify-last-error (cons (buffer-name) err)))))))))

;;;; Receiving and applying

(defun romacs-fontify--receive (_sender message)
  "Keep a block of results MESSAGE from a worker, if its buffer still wants it."
  (when (eq (car-safe message) 'romacs-fontify)
    (let ((buffer (gethash (nth 1 message) romacs-fontify--jobs)))
      (when (buffer-live-p buffer)
        (with-current-buffer buffer
          (let ((state romacs-fontify--state))
            (cond ((not (and state (eql (aref state 0) (nth 1 message)))))
                  ((not (buffer-snapshot-current-p (aref state 1) buffer))
                   (romacs-fontify--drop t))
                  ((not (and (equal (nth 2 message) (aref state 3)) (romacs-fontify--setup-current-p state)))
                   (romacs-fontify--refuse))
                  (t (romacs-fontify--keep state message)))))))))

(defun romacs-fontify--keep (state message)
  "Keep MESSAGE's block in STATE; a block sent again makes redisplay apply
it again where it already did."
  (let* ((offset (1- (snapshot-begin (aref state 1))))
         (beg (+ offset (nth 3 message))) (end (+ offset (nth 4 message)))
         (index (/ (- (nth 3 message) 1) romacs-fontify--block))
         (blocks (aref state 4)))
    (when (and (>= index (aref state 9)) (< index (length blocks))
               (= (nth 3 message) (1+ (* index romacs-fontify--block))))
      ;; Private copies: a kept region would hold one of the VM's
      ;; region ids for as long as the buffer keeps its results.
      (let ((plists (thaw (nth 5 message)))
            (runs (thaw (nth 6 message)))
            (names (append '(face font-lock-multiline) font-lock-extra-managed-props)))
        (dotimes (i (length plists))
          (let ((plist (aref plists i)))
            (while plist
              (unless (memq (car plist) names) (push (car plist) names))
              (setq plist (nthcdr 2 plist)))))
        (save-restriction
          (widen)
          (when (and (aref blocks index) (text-property-any beg end 'fontified t))
            (with-silent-modifications (put-text-property beg end 'fontified nil))))
        (aset blocks index (list plists runs (thaw (nth 7 message)) names (thaw (nth 8 message))))))))

(defun romacs-fontify--state-current-p (state)
  "Whether STATE can serve cached blocks for the current buffer now."
  (if (aref state 0)
      (and (buffer-snapshot-current-p (aref state 1) (current-buffer))
           (or (romacs-fontify--setup-current-p state)
               (progn (romacs-fontify--refuse) nil)))
    (let ((snapshot (aref state 1)))
      (and (> (aref state 7) 0)
           (cond ((not (and (= (buffer-chars-modified-tick) (aref state 8))
                            (eq major-mode (snapshot-mode snapshot))
                            (eql buffer-snapshot-generation (snapshot-generation snapshot))
                            (= (snapshot-begin snapshot) 1)))
                  (romacs-fontify--drop t) nil)
                 ((not (romacs-fontify--setup-current-p state))
                  (romacs-fontify--refuse) nil)
                 ((not (romacs-fontify--incremental-mode-p))
                  (romacs-fontify--drop t) nil)
                 (t t))))))

(defun romacs-fontify--covering (beg end)
  "The blocks of results covering BEG..END in the current buffer, in order,
each (BLOCK-BEG PLISTS RUNS HOLES NAMES), or nil unless all of it is
covered and current."
  (let ((state romacs-fontify--state))
    (when (and state (< beg end) (romacs-fontify--state-current-p state))
      (let* ((offset (1- (snapshot-begin (aref state 1))))
             (from (- beg offset)) (to (- end offset))
             (blocks (aref state 4))
             (limit-blocks (if (aref state 0) (length blocks) (aref state 7)))
             (first (/ (- from 1) romacs-fontify--block))
             (last (/ (- to 2) romacs-fontify--block))
             (i first) (covered (>= from 1)) result)
        (while (and covered (<= i last))
          (let ((block (and (< i limit-blocks) (aref blocks i))))
            (if (null block)
                (setq covered nil)
              (dolist (hole (nth 2 block))
                (when (and (< (car hole) to) (> (cdr hole) from)) (setq covered nil)))
              (push (cons (+ offset 1 (* i romacs-fontify--block)) block) result)))
          (setq i (1+ i)))
        (and covered (nreverse result))))))

(defun romacs-fontify--apply (beg end blocks)
  "Put BLOCKS' properties on BEG..END: each block's properties replace the
ones it names there."
  (let ((offset (1- (snapshot-begin (aref romacs-fontify--state 1)))))
    (with-silent-modifications
      (dolist (block blocks)
        (let* ((block-beg (car block))
               (from (max beg block-beg))
               (to (min end (+ block-beg romacs-fontify--block)))
               (plists (nth 1 block)) (runs (nth 2 block))
               (low 0) (high (/ (length runs) 3)))
          (remove-list-of-text-properties from to (nth 4 block))
          ;; The first run ending after FROM.
          (while (< low high)
            (let ((mid (/ (+ low high) 2)))
              (if (<= (+ offset (aref runs (+ (* 3 mid) 1))) from) (setq low (1+ mid)) (setq high mid))))
          (let ((i (* 3 low)))
            (while (and (< i (length runs)) (< (+ offset (aref runs i)) to))
              (add-text-properties (max from (+ offset (aref runs i))) (min to (+ offset (aref runs (1+ i))))
                                   (aref plists (aref runs (+ i 2))))
              (setq i (+ i 3)))))))))

(defun romacs-fontify--region (original beg end &optional loudly)
  "Around `font-lock-fontify-region': the worker's results where they
cover BEG..END, else ORIGINAL with LOUDLY."
  (let ((blocks (and romacs-fontify--state (romacs-fontify--covering beg (min end (point-max))))))
    (if blocks
        (progn (romacs-fontify--apply beg (min end (point-max)) blocks) nil)
      (funcall original beg end loudly))))

(defun romacs-fontify--arm ()
  "Fontify the current buffer in a worker once the session idles, if it
wants it and no start is due.  A major mode change (`normal-mode' on a
revert) drops the timer and any job: the new mode arms again."
  (when (and (not (timerp romacs-fontify--timer)) (romacs-fontify--wanted-p))
    (add-hook 'change-major-mode-hook #'romacs-fontify--drop nil t)
    (setq romacs-fontify--timer (run-with-idle-timer 0.2 nil #'romacs-fontify--start (current-buffer)))))

(defun romacs-fontify--shown (frame)
  "After FRAME's windows changed buffers (FRAME a window when the hook
is buffer-local): arm each buffer they show."
  (dolist (window (cond ((frame-live-p frame) (window-list frame 'nomini))
                        ((window-live-p frame) (list frame))))
    (with-current-buffer (window-buffer window)
      (romacs-fontify--arm))))

(when (fboundp 'advice-add)
  (advice-add 'font-lock-fontify-region :around #'romacs-fontify--region)
  (add-hook 'isolate-message-functions #'romacs-fontify--receive)
  (add-hook 'window-buffer-change-functions #'romacs-fontify--shown)
  ;; A shown buffer's mode or Font Lock changed in place (a revert, M-x MODE).
  (add-hook 'font-lock-mode-hook #'romacs-fontify--arm))

(provide 'romacs-fontify)
;;; romacs-fontify.el ends here
