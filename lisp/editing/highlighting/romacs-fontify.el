;;; romacs-fontify.el --- Font Lock of large buffers in a worker isolate  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:

;; A large shown buffer is fontified ahead of redisplay in a worker isolate
;; (lisp/vm/isolate.el) from a snapshot of its text once the session idles.
;; The worker runs the major mode and `jit-lock-function' chunk by chunk from
;; where the window ends, streaming text properties block by block.  When
;; redisplay asks for a covered region, `font-lock-fontify-region' applies the
;; worker's properties instead of fontifying again; uncovered regions and
;; non-plain property values (holes) fontify in the session as usual.  The
;; pooled worker retires after one job.  A bounded number of tree-sitter
;; workers retain their parser and receive versioned replacement text
;; until idle retirement.  A replacement refills only the nearby blocks.
;;
;; Results apply only while the snapshot/tick is current and the Font Lock
;; setup matches the fingerprint.  In proved Lisp modes
;; (`romacs-fontify--incremental-modes', without semantic highlighting or
;; custom region extenders), an edit keeps finalized prefix blocks strictly
;; before the backward-safe boundary (lines, escapes, `font-lock-multiline',
;; literals, holes, and crossing top-level forms), releases the obsolete
;; frozen snapshot, drops below `romacs-fontify-isolate-size', and refills
;; only the dirty tail.  Classic C/C++ modes and any other mode fall back to
;; full invalidation because `c-found-types' and `c-fontify-new-found-type'
;; invalidate earlier blocks retroactively and fresh workers lack prior type
;; provenance.  Unshown buffers are never snapshotted (`jit-lock-stealth-time'
;; still runs in the session).  ledger/divergences VM2-FONTIFY-ISOLATE.

;;; Code:

(defgroup romacs-fontify nil
  "Font Lock of large buffers in a worker isolate."
  :group 'font-lock)

(defcustom romacs-fontify-isolate t
  "Whether large buffers a window shows are fontified in a worker.
The worker runs ahead of redisplay, and only when this session restored
from a world, so a worker adopts it."
  :type 'boolean)

(defcustom romacs-fontify-isolate-modes t
  "Use workers for programming, text, configuration and tree-sitter modes.
An alist limits work to its major modes and names features to load for each."
  :type '(choice (const t) (alist :key-type symbol :value-type (repeat symbol))))

(require 'romacs-fontify-worker)

(defcustom romacs-fontify-isolate-size 65536
  "Buffers with fewer characters than this are fontified in the session only."
  :type 'natnum)

(defcustom romacs-fontify-isolate-delay 2.0
  "Idle seconds after an edit before a buffer is snapshotted again."
  :type 'number)

(defcustom romacs-fontify-isolate-variables
  '(jit-lock-chunk-size font-lock-maximum-decoration treesit-font-lock-level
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
  "Worker job: [TOKEN SNAPSHOT FUTURE FINGERPRINT BLOCKS DONE SETUP VALID
CHARS-TICK FROM-BLOCK BEFORE-MODIFF REFILL-BASE].
When TOKEN is nil (dirty), SNAPSHOT is replaced by (MODE . GENERATION) so
the obsolete frozen snapshot is released; BLOCKS holds nil or (PLISTS RUNS
HOLES NAMES TOP-INFO); BEFORE-MODIFF is `buffer-modified-tick' before edit.")
(defvar-local romacs-fontify--refused nil
  "Non-nil once the worker's Font Lock setup differed from this buffer's.")
(defvar-local romacs-fontify--timer nil "The idle timer that snapshots this buffer again.")

(defconst romacs-fontify--job-emit
  '(lambda (token fingerprint limit block shippable top-info i)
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
               (push pos holes) (push next holes)))
           (setq pos next)))
       (isolate-send 'parent (list 'romacs-fontify token fingerprint beg end
                                   (vconcat (nreverse plists)) (vconcat (nreverse runs))
                                   (and holes (vconcat (nreverse holes))) (funcall top-info end limit block)))))
  "Worker form: collect and stream block I's text properties to parent.")

(defconst romacs-fontify--walk
  `(lambda (token block start from-block edit)
     (let ((tick (buffer-chars-modified-tick)))
       (unless jit-lock-mode (let ((noninteractive nil)) (font-lock-mode 1)))
       (unless jit-lock-mode (error "No jit-lock in %s" major-mode))
       (let* ((limit (point-max))
              (count (/ (+ (- limit 1) block -1) block))
              (base (min (max 0 (or from-block 0)) count))
              (fingerprint (funcall ,romacs-fontify--fingerprint))
              (shippable ,romacs-fontify--job-shippable)
              (top-info ,romacs-fontify--job-top-info)
              (scan ,romacs-fontify--job-scan)
              (emit ,romacs-fontify--job-emit)
              (finish (lambda (i)
                        (funcall scan (1+ (* i block)) (min limit (+ 1 (* (1+ i) block) jit-lock-chunk-size)))
                        (funcall emit token fingerprint limit block shippable top-info i))))
         (when (< base count)
           (let* ((first (min (max base (/ (- start 1) block)) (1- count))) (i first))
             (if edit
                 (let ((stop (min count (+ first 3))))
                   (jit-lock-refontify (1+ (* first block)) (min limit (1+ (* stop block))))
                   (while (< i stop) (funcall finish i) (setq i (1+ i))))
               (while (< i count) (funcall finish i) (setq i (1+ i)))
               (setq i base)
               (while (< i first) (funcall finish i) (setq i (1+ i)))
               (when (> first base)
                 (funcall emit token fingerprint limit block shippable top-info first))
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
                   (setq round (1+ round)))))))
         (unless (= tick (buffer-chars-modified-tick)) (error "Worker text changed"))
         (list token fingerprint count))))
  "Worker form to stream initial results or refill near the visible window.")

(defconst romacs-fontify--job
  `(lambda (snapshot token block start &optional from-block private edit)
     (let ((walk ,romacs-fontify--walk))
       (if private
           (with-current-buffer (funcall ,romacs-fontify--mirror snapshot edit token)
             (funcall walk token block start from-block edit))
         (with-snapshot-buffer snapshot
           (funcall walk token block start from-block nil)))))
  "Worker entry point for both pooled and incremental jobs.")

;;;; Starting and dropping

(defun romacs-fontify--mode-p ()
  "Whether the active editing mode participates in worker Font Lock."
  (if (eq romacs-fontify-isolate-modes t)
      (or (bound-and-true-p treesit-font-lock-settings)
          (derived-mode-p '(prog-mode text-mode conf-mode)))
    (assq major-mode romacs-fontify-isolate-modes)))

(defun romacs-fontify--features ()
  "Features needed to recreate the current mode in a worker."
  (if (listp romacs-fontify-isolate-modes)
      (cdr (assq major-mode romacs-fontify-isolate-modes))
    (when-let* ((file (symbol-file major-mode 'defun))
                (feature (intern-soft (file-name-base file)))
                ((featurep feature)))
      (list feature))))

(defun romacs-fontify--dispatch ()
  "Prefer this buffer's parser, falling back to the ordinary pool."
  (when (and romacs-fontify--worker
             (not (and (isolate-live-p romacs-fontify--worker)
                       (not (aref romacs-fontify--worker 6))
                       romacs-fontify--edit
                       (= (aref romacs-fontify--edit 3) (buffer-chars-modified-tick))
                       (eql (aref romacs-fontify--edit 4) buffer-snapshot-generation)
                       (romacs-fontify--setup-current-p romacs-fontify--state))))
    (romacs-fontify--release))
  (let* ((features (romacs-fontify--features))
         (worker (or romacs-fontify--worker (romacs-fontify--acquire features)
                     (isolate-pooled-worker features 'busy))))
    (cond ((eq worker 'busy) (romacs-fontify--later))
          (worker
           (let (submitted)
             (unwind-protect
                 (setq submitted (romacs-fontify--submit worker features))
               (unless submitted (romacs-fontify--release))))))))

(defun romacs-fontify--record-edit (state beg end)
  "Coalesce a tracked edit of BEG..END into STATE's unchanged prefix and suffix."
  (when (and romacs-fontify--worker
             (or romacs-fontify--edit (and (aref state 5) (aref state 0)))
             (not undo--combining-change-calls)
             (>= (buffer-size) romacs-fontify-isolate-size)
             (if (and (aref state 11) (not romacs-fontify--edit))
                 (eql (snapshot-generation (aref state 1)) buffer-snapshot-generation)
               (romacs-fontify--meta-current-p (aref state 1))))
    (let ((edit romacs-fontify--edit) (suffix (- (1+ (buffer-size)) end)))
      (setq romacs-fontify--edit
            (vector (if edit (aref edit 0) (aref state 0))
                    (if edit (min beg (aref edit 1)) beg)
                    (if edit (min suffix (aref edit 2)) suffix)
                    (buffer-chars-modified-tick) buffer-snapshot-generation))
      (aset state 0 nil)
      (aset state 1 (cons major-mode buffer-snapshot-generation))
      (aset state 4 [])
      (aset state 5 nil)
      (aset state 7 0)
      (aset state 8 (buffer-chars-modified-tick))
      (romacs-fontify--schedule-retry)
      t)))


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
       (isolate-main-p) (not (buffer-base-buffer))
       font-lock-mode (bound-and-true-p jit-lock-mode)
       (romacs-fontify--mode-p)
       (>= (buffer-size) romacs-fontify-isolate-size)))

(defun romacs-fontify--bindings ()
  "`romacs-fontify-isolate-variables' as the session has them, the freezable ones."
  (let (bindings)
    (dolist (variable romacs-fontify-isolate-variables (nreverse bindings))
      (when (boundp variable)
        (let ((value (symbol-value variable)))
          (when (condition-case nil (progn (freeze value) t) (error nil))
            (push (cons variable value) bindings)))))))

(defun romacs-fontify--start (&optional buffer)
  "Fontify BUFFER in a worker, if it is one that wants it; the job's
state, or nil.  Nothing for a buffer killed meanwhile."
  (when (buffer-live-p (or buffer (current-buffer)))
    (with-current-buffer (or buffer (current-buffer))
      (setq romacs-fontify--timer nil)
      (when (romacs-fontify--wanted-p)
        (romacs-fontify--dispatch)))))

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
         (start (cond ((null window) (point))
                      (romacs-fontify--edit (window-start window))
                      (t (or (window-end window) (point)))))
         (count (save-restriction (widen) (romacs-fontify--block-count)))
         (base (and romacs-fontify--edit (max 0 (min (1- count) (/ (1- start) romacs-fontify--block)))))
         (reused (romacs-fontify--reusable-prefix romacs-fontify--state count))
         (from-block (if reused (cdr reused) 0))
         (token (setq romacs-fontify--tokens (1+ romacs-fontify--tokens)))
         (snapshot (romacs-fontify--snapshot))
         (future (condition-case nil
                     (isolate-spawn romacs-fontify--job snapshot token romacs-fontify--block start from-block
                                    (and romacs-fontify--worker t) romacs-fontify--edit
                                    :isolate worker :require require
                                    :bindings (romacs-fontify--bindings))
                   (isolate-error nil))))
    (when future
      (setq romacs-fontify--edit nil)
      (puthash token buffer romacs-fontify--jobs)
      (add-hook 'before-change-functions #'romacs-fontify--before-change 90 t)
      (add-hook 'after-change-functions #'romacs-fontify--changed 90 t)
      (add-hook 'kill-buffer-hook #'romacs-fontify--drop nil t)
      (add-hook 'change-major-mode-hook #'romacs-fontify--drop nil t)
      (setq romacs-fontify--state
            (romacs-fontify--new-state token snapshot future
                                       (or (car reused) (make-vector (if base (min 3 (- count base)) count) nil))
                                       from-block from-block base))
      (isolate-on-done future (lambda (future) (romacs-fontify--done buffer token future)))
      romacs-fontify--state)))

(defun romacs-fontify--new-state (token snapshot future &optional blocks valid from-block base)
  "The current buffer's state for job TOKEN of SNAPSHOT, FUTURE."
  (vector token snapshot future (romacs-fontify-fingerprint)
          (or blocks (make-vector (romacs-fontify--block-count) nil))
          nil (romacs-fontify--setup) (or valid 0)
          (snapshot-chars-tick snapshot) (or from-block 0) nil base))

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
  (romacs-fontify--release)
  (remove-hook 'before-change-functions #'romacs-fontify--before-change t)
  (remove-hook 'after-change-functions #'romacs-fontify--changed t)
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

(defun romacs-fontify--pack-holes (holes)
  "Pack sorted HOLES into a flat vector of bounds, or nil."
  (cond ((null holes) nil)
        ((vectorp holes) (and (> (length holes) 0) holes))
        (t (let ((vec (make-vector (* 2 (length holes)) 0)) (i 0))
             (dolist (h holes vec) (aset vec i (car h)) (aset vec (1+ i) (cdr h)) (setq i (+ i 2)))))))

(defun romacs-fontify--span-index (spans stride pos)
  "Flat offset of the first STRIDE-tuple in SPANS ending after POS."
  (let ((low 0) (high (/ (length spans) stride)))
    (while (< low high)
      (let ((mid (/ (+ low high) 2)))
        (if (<= (aref spans (1+ (* stride mid))) pos) (setq low (1+ mid)) (setq high mid))))
    (* stride low)))

(defun romacs-fontify--hole-in (holes from to)
  "Start of the first hole in HOLES overlapping FROM..TO, or nil."
  (when holes
    (let* ((vec (if (vectorp holes) holes (romacs-fontify--pack-holes holes)))
           (i (and vec (romacs-fontify--span-index vec 2 from))))
      (and i (< i (length vec)) (< (aref vec i) to) (aref vec i)))))

(defun romacs-fontify--block-run-at (block pos)
  "In BLOCK, (BEG END PLIST) covering POS, `(hole . BEG)', or nil."
  (let ((in-hole (romacs-fontify--hole-in (nth 2 block) pos (1+ pos))))
    (if in-hole (cons 'hole in-hole)
      (let* ((plists (nth 0 block)) (runs (nth 1 block)) (i (romacs-fontify--span-index runs 3 pos)))
        (when (and (< i (length runs)) (<= (aref runs i) pos))
          (list (aref runs i) (aref runs (1+ i)) (aref plists (aref runs (+ i 2)))))))))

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

(defun romacs-fontify--meta-current-p (ref)
  "Non-nil if REF (a buffer snapshot or (MODE . GENERATION)) matches this buffer."
  (if (buffer-snapshot-p ref)
      (and (= (snapshot-begin ref) 1)
           (eq major-mode (snapshot-mode ref))
           (eql buffer-snapshot-generation (snapshot-generation ref)))
    (and (consp ref)
         (eq major-mode (car ref))
         (eql buffer-snapshot-generation (cdr ref)))))

(defun romacs-fontify--can-retain-p (state)
  "Non-nil if STATE holds finalized prefix blocks eligible for retention."
  (and (> (aref state 7) 0)
       (not undo--combining-change-calls)
       (<= (length (aref state 4)) (* 2 (romacs-fontify--block-count)))
       (>= (buffer-size) romacs-fontify-isolate-size)
       (romacs-fontify--incremental-mode-p)
       (romacs-fontify--meta-current-p (aref state 1))
       (romacs-fontify--setup-current-p state)))

(defun romacs-fontify--clear-tail (blocks from)
  "Set entries of BLOCKS at indices >= FROM to nil."
  (let ((i from) (n (length blocks)))
    (while (< i n) (aset blocks i nil) (setq i (1+ i)))))

(defun romacs-fontify--contiguous-blocks (blocks start)
  "Count contiguous non-nil entries in BLOCKS starting from START."
  (let ((i start) (n (length blocks)))
    (while (and (< i n) (aref blocks i)) (setq i (1+ i)))
    i))

(defun romacs-fontify--expected-tick (before-modiff beg end old-len)
  "Expected `buffer-chars-modified-tick' after one edit from BEFORE-MODIFF."
  (when (and (integerp before-modiff) (integerp beg) (integerp end) (integerp old-len)
             (>= end beg) (>= old-len 0))
    (let ((len (+ old-len (- end beg))))
      (+ before-modiff (if (zerop len) 1 (1+ (logb len)))))))

(defun romacs-fontify--invalidate-tail (state beg)
  "Keep STATE's valid prefix before BEG, release obsolete snapshot, and refill."
  (let* ((old-valid (aref state 7))
         (blocks (aref state 4))
         (new-valid (save-restriction
                      (widen)
                      (save-excursion
                        (let* ((pos (romacs-fontify--backward-pos blocks old-valid beg))
                               (dirty (min old-valid (/ (1- pos) romacs-fontify--block))))
                          (romacs-fontify--clean-boundary blocks dirty pos))))))
    (if (or (zerop new-valid) (< (buffer-size) romacs-fontify-isolate-size))
        (romacs-fontify--drop t)
      (romacs-fontify--stop-job state)
      (let ((ref (aref state 1)))
        (when (buffer-snapshot-p ref)
          (aset state 1 (cons (snapshot-mode ref) (snapshot-generation ref)))))
      (aset state 7 new-valid)
      (aset state 8 (buffer-chars-modified-tick))
      (romacs-fontify--schedule-retry))))

(defun romacs-fontify--before-change (&rest _)
  "Record `buffer-modified-tick' if no untracked change occurred, else drop."
  (let ((state romacs-fontify--state))
    (when state
      (if (= (buffer-chars-modified-tick) (aref state 8))
          (aset state 10 (buffer-modified-tick))
        (romacs-fontify--drop t)))))

(defun romacs-fontify--changed (&optional beg end old-len)
  "After a change at BEG..END (OLD-LEN): retain safe prefix or drop."
  (let ((state romacs-fontify--state))
    (when state
      (let ((before-modiff (aref state 10))
            (tick (buffer-chars-modified-tick)))
        (aset state 10 nil)
        (when (/= tick (aref state 8))
          (cond ((not (eql tick (romacs-fontify--expected-tick before-modiff beg end old-len)))
                 (romacs-fontify--drop t))
                ((romacs-fontify--record-edit state beg end))
                ((romacs-fontify--can-retain-p state) (romacs-fontify--invalidate-tail state beg))
                (t (romacs-fontify--drop t))))))))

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
                (when romacs-fontify--worker
                  (aset state 5 t)
                  (romacs-fontify--idle))
                (if (buffer-snapshot-current-p (aref state 1) buffer)
                    (let* ((blocks (aref state 4))
                           (valid (romacs-fontify--contiguous-blocks blocks (aref state 7))))
                      (aset state 7 valid)
                      (when (= valid (length blocks)) (aset state 5 t)))
                  (romacs-fontify--drop t)))
            (error
             (romacs-fontify--release)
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
  (let* ((offset (romacs-fontify--state-offset state))
         (beg (+ offset (nth 3 message))) (end (+ offset (nth 4 message)))
         (index (/ (- (nth 3 message) 1) romacs-fontify--block))
         (slot (- index (or (aref state 11) 0)))
         (blocks (aref state 4)))
    (when (and (>= slot 0) (>= index (aref state 9)) (< slot (length blocks))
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
          (when (and (aref blocks slot) (text-property-any beg end 'fontified t))
            (with-silent-modifications (put-text-property beg end 'fontified nil))))
        (aset blocks slot (list plists runs (romacs-fontify--pack-holes (thaw (nth 7 message))) names (thaw (nth 8 message))))))))

(defun romacs-fontify--state-offset (state)
  "Position offset of STATE's snapshot (0 when released or starting at 1)."
  (let ((ref (aref state 1)))
    (if (and (buffer-snapshot-p ref) (not (aref state 11))) (1- (snapshot-begin ref)) 0)))

(defun romacs-fontify--state-current-p (state)
  "Whether STATE can serve cached blocks for the current buffer now."
  (if (aref state 0)
      (and (buffer-snapshot-current-p (aref state 1) (current-buffer))
           (or (romacs-fontify--setup-current-p state)
               (progn (romacs-fontify--refuse) nil)))
    (and (> (aref state 7) 0)
         (cond ((not (and (>= (buffer-size) romacs-fontify-isolate-size)
                          (= (buffer-chars-modified-tick) (aref state 8))
                          (romacs-fontify--meta-current-p (aref state 1))))
                (romacs-fontify--drop t) nil)
               ((not (romacs-fontify--setup-current-p state))
                (romacs-fontify--refuse) nil)
               ((not (romacs-fontify--incremental-mode-p))
                (romacs-fontify--drop t) nil)
               (t t)))))

(defun romacs-fontify--covering (beg end)
  "The blocks of results covering BEG..END in the current buffer, in order,
each (BLOCK-BEG PLISTS RUNS HOLES NAMES), or nil unless all of it is
covered and current."
  (let ((state romacs-fontify--state))
    (when (and state (< beg end) (romacs-fontify--state-current-p state))
      (let* ((offset (romacs-fontify--state-offset state))
             (from (- beg offset)) (to (- end offset))
             (blocks (aref state 4))
             (limit-blocks (if (aref state 0) (length blocks) (aref state 7)))
             (first (/ (- from 1) romacs-fontify--block))
             (last (/ (- to 2) romacs-fontify--block))
             (base (or (aref state 11) 0))
             (i first) (covered (and (>= from 1) (>= first base)
                                     (< (- last base) (min limit-blocks (length blocks))))) result)
        (while (and covered (<= i last))
          (let* ((slot (- i base))
                 (block (and (<= 0 slot) (< slot limit-blocks) (aref blocks slot))))
            (if (or (null block) (romacs-fontify--hole-in (nth 2 block) from to))
                (setq covered nil)
              (push (cons (+ offset 1 (* i romacs-fontify--block)) block) result)))
          (setq i (1+ i)))
        (and covered (nreverse result))))))

(defun romacs-fontify--apply (beg end blocks)
  "Put BLOCKS' properties on BEG..END: each block's properties replace the
ones it names there."
  (let ((offset (romacs-fontify--state-offset romacs-fontify--state)))
    (with-silent-modifications
      (dolist (block blocks)
        (let* ((block-beg (car block))
               (from (max beg block-beg)) (to (min end (+ block-beg romacs-fontify--block)))
               (plists (nth 1 block)) (runs (nth 2 block))
               (i (romacs-fontify--span-index runs 3 (- from offset))))
          (remove-list-of-text-properties from to (nth 4 block))
          (while (and (< i (length runs)) (< (+ offset (aref runs i)) to))
            (add-text-properties (max from (+ offset (aref runs i))) (min to (+ offset (aref runs (1+ i))))
                                 (aref plists (aref runs (+ i 2))))
            (setq i (+ i 3))))))))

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
