;;; romacs-org-motion.el --- Tactile GPU motion and newline transitions for Org  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Leaf GPU-motion primitives and newline commit classifier for styled Org
;; buffers, built on `romacs-ui-motion':
;;
;; - Active level-1 section beacon with timed settle callback;
;; - One-shot GPU washes (`flash') over heading or title ranges;
;; - One-shot GPU `rule-sweep' gliding along a newly committed `-----' rule;
;; - Pure newline commit classifier (`title', `heading', `rule').
;;
;; Holds zero upward references to `org-display-headings': callers pass narrow
;; arguments and callbacks so the module dependency graph stays strictly one-way.

;;; Code:

(require 'romacs-ui-motion)

(defvar-local romacs-org-motion--beacon-id nil
  "Animation ID of the active section's breathing GPU beacon, or nil.")

(defvar-local romacs-org-motion--beacon-timer nil
  "Timer settling the active-section beacon into a static haloed orb.")

(defvar-local romacs-org-motion--sweep-id nil
  "Animation ID of a one-shot horizontal rule GPU sweep, or nil.")

(defvar-local romacs-org-motion--sweep-timer nil
  "Timer stopping a one-shot horizontal rule GPU sweep once settled.")

(defvar-local romacs-org-motion--sweep-span nil
  "Cons (BEG-MARKER . END-MARKER) of the rule currently sweeping, or nil.")

(defvar-local romacs-org-motion--pending nil
  "Cons (KIND . MARKER) queued by a newline commit for `post-command-hook'.")

(defun romacs-org-motion-active-p (enabled)
  "Return non-nil when ENABLED and display GPU motion is active."
  (and enabled
       (fboundp 'romacs-animate-motion-p)
       (romacs-animate-motion-p)))

;;;; Active-section GPU beacon

(defun romacs-org-motion-stop-beacon ()
  "Stop this buffer's active-section GPU beacon and its settle timer."
  (when (timerp romacs-org-motion--beacon-timer)
    (cancel-timer romacs-org-motion--beacon-timer))
  (setq romacs-org-motion--beacon-timer nil)
  (when romacs-org-motion--beacon-id
    (romacs-ui-motion-stop romacs-org-motion--beacon-id)
    (setq romacs-org-motion--beacon-id nil)))

(defun romacs-org-motion-start-beacon (pos face settle-seconds anchor-fn on-settle)
  "Start the breathing GPU beacon in FACE at POS.
ANCHOR-FN receives the anchor marker; ON-SETTLE runs after SETTLE-SECONDS."
  (romacs-org-motion-stop-beacon)
  (when (display-graphic-p)
    (let ((id (list 'romacs-org-beacon (current-buffer)))
          (marker (copy-marker pos nil))
          (buf (current-buffer)))
      (setq romacs-org-motion--beacon-id id)
      (romacs-ui-motion-start
       id marker 1 1
       (lambda (epoch) (list 'beacon epoch face))
       anchor-fn)
      (when (and (numberp settle-seconds) on-settle)
        (setq romacs-org-motion--beacon-timer
              (run-at-time
               settle-seconds nil
               (lambda ()
                 (when (buffer-live-p buf)
                   (with-current-buffer buf
                     (setq romacs-org-motion--beacon-timer nil)
                     (funcall on-settle pos))))))))))

;;;; One-shot flashes & horizontal rule sweep

(defun romacs-org-motion-flash-range (beg end enabled &optional face duration-ms)
  "Wash buffer range BEG..END in FACE when ENABLED and motion is active."
  (when (and (romacs-org-motion-active-p enabled) (< beg end))
    (romacs-ui-flash beg end
                     :face (or face 'romacs-ui-flash)
                     :duration-ms (or duration-ms 240))))

(defun romacs-org-motion-flash-line (enabled &optional face duration-ms)
  "Wash the current line in FACE when ENABLED and motion is active."
  (romacs-org-motion-flash-range (line-beginning-position) (line-end-position)
                                 enabled face (or duration-ms 260)))

(defun romacs-org-motion-stop-sweep ()
  "Stop any active horizontal rule GPU sweep and restore its display."
  (when (timerp romacs-org-motion--sweep-timer)
    (cancel-timer romacs-org-motion--sweep-timer))
  (setq romacs-org-motion--sweep-timer nil)
  (when romacs-org-motion--sweep-id
    (romacs-ui-motion-stop romacs-org-motion--sweep-id)
    (setq romacs-org-motion--sweep-id nil))
  (when romacs-org-motion--sweep-span
    (pcase-let ((`(,mb . ,me) romacs-org-motion--sweep-span))
      (when (and (marker-buffer mb) (marker-buffer me))
        (let ((b (marker-position mb)) (e (marker-position me)))
          (when (< b e) (font-lock-flush b (min (point-max) (1+ e))))))
      (set-marker mb nil)
      (set-marker me nil))
    (setq romacs-org-motion--sweep-span nil)))

(defun romacs-org-motion-sweep-rule (pos enabled anchor-fn)
  "Run a one-shot GPU `rule-sweep' across the horizontal rule at POS."
  (when (and (romacs-org-motion-active-p enabled) (display-graphic-p))
    (romacs-org-motion-stop-sweep)
    (save-excursion
      (goto-char pos)
      (let* ((bol (line-beginning-position))
             (eol (line-end-position))
             (win (or (get-buffer-window (current-buffer) t) (selected-window)))
             (cols (max 16 (if (and win (window-live-p win)) (1- (window-body-width win)) 72)))
             (id (list 'romacs-org-rule-sweep (current-buffer)))
             (buf (current-buffer))
             (mb (copy-marker bol nil))
             (me (copy-marker eol t)))
        (when (< bol eol)
          (with-silent-modifications
            (remove-text-properties bol eol '(display nil))
            (put-text-property bol (min (point-max) (1+ eol)) 'fontified t))
          (setq romacs-org-motion--sweep-id id
                romacs-org-motion--sweep-span (cons mb me))
          (romacs-ui-motion-start
           id mb cols 1
           (lambda (epoch) (list 'rule-sweep epoch 'romacs-ui-rule 'romacs-ui-rule-accent nil))
           anchor-fn)
          (setq romacs-org-motion--sweep-timer
                (run-at-time 0.85 nil
                             (lambda ()
                               (when (buffer-live-p buf)
                                 (with-current-buffer buf (romacs-org-motion-stop-sweep)))))))))))

;;;; Indirect clones

(defun romacs-org-motion-forget ()
  "Drop motion handles an indirect clone copied from its base buffer.
Leave the base's timers, animations and markers running."
  (setq romacs-org-motion--beacon-id nil romacs-org-motion--beacon-timer nil
        romacs-org-motion--sweep-id nil romacs-org-motion--sweep-timer nil
        romacs-org-motion--sweep-span nil romacs-org-motion--pending nil))

;;;; Newline commit classifier & queue

(defun romacs-org-motion-classify-newline (beg end old-len)
  "Classify a single newline commit in BEG..END (replacing OLD-LEN chars).
Return `title', `heading', `rule', or nil."
  (when (and (zerop old-len)
             (save-excursion (goto-char beg) (search-forward "\n" end t)))
    (save-excursion
      (goto-char beg)
      (beginning-of-line)
      (let ((case-fold-search t))
        (cond
         ((looking-at-p "^[ \t]*#\\+title:[ \t]*\\S-") 'title)
         ((looking-at-p "^\\*+ +\\S-") 'heading)
         ((looking-at-p "^[ \t]*-\\{5,\\}[ \t]*$") 'rule))))))

(defun romacs-org-motion-queue-newline (beg end old-len)
  "Queue a commit transition when BEG..END inserts a newline ending a structure."
  (when-let* ((kind (romacs-org-motion-classify-newline beg end old-len)))
    (when (and romacs-org-motion--pending (markerp (cdr romacs-org-motion--pending)))
      (set-marker (cdr romacs-org-motion--pending) nil))
    (let ((bol (save-excursion (goto-char beg) (line-beginning-position))))
      (setq romacs-org-motion--pending (cons kind (copy-marker bol nil)))
      kind)))

(defun romacs-org-motion-take-pending ()
  "Pop and return any queued `(KIND . POS)' newline transition, or nil."
  (when romacs-org-motion--pending
    (pcase-let ((`(,kind . ,marker) romacs-org-motion--pending))
      (setq romacs-org-motion--pending nil)
      (let ((pos (and (marker-buffer marker) (marker-position marker))))
        (set-marker marker nil)
        (and pos (cons kind pos))))))

(defun romacs-org-motion-teardown ()
  "Stop all Org GPU motion timers, beacons, sweeps, and pending markers."
  (romacs-org-motion-stop-beacon)
  (romacs-org-motion-stop-sweep)
  (when (and romacs-org-motion--pending (markerp (cdr romacs-org-motion--pending)))
    (set-marker (cdr romacs-org-motion--pending) nil))
  (setq romacs-org-motion--pending nil))

(provide 'romacs-org-motion)
;;; romacs-org-motion.el ends here
