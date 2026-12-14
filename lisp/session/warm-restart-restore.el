;;; warm-restart-restore.el --- Apply a session image and report recovery  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
;; Derived from warm-restart.el (a GNU Emacs package for the same hand-off
;; between two Emacs processes) by Thanos Apollo, version 0.4.1.

;;; Commentary:
;; Apply the image in stages and account for each recovered buffer.
;; See warm-restart-buffer.el for the work on a single record.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'warm-restart-image)
(require 'warm-restart-paths)
(require 'warm-restart-buffer)
(require 'warm-restart-text)
(require 'warm-restart-windows)

(declare-function romacs-startup-progress "animate.rs" (stage &optional label state))

(declare-function romacs-keeper-attached-p "romacs-keeper")
(declare-function romacs-keeper-close-orphans "romacs-keeper")

(defvar warm-restart--steps nil
  "What the restore from the command loop spent, newest first: per part
(:part READER :seconds S), per record (:name NAME :mode MODE :wait W
:seconds S), W how long it waited for its turn after the step before.")

(defvar warm-restart--step-end nil
  "When the restore's last step ended, as `float-time'; nil when no
restore from the command loop is running.")

(defun warm-restart--timed (entry start)
  "Note ENTRY, a step begun at START, in `warm-restart--steps', while a
restore from the command loop runs."
  (when warm-restart--step-end
    (let ((now (float-time)))
      (push (append entry (list :wait (- start warm-restart--step-end) :seconds (- now start)))
            warm-restart--steps)
      (setq warm-restart--step-end now))))

(defun warm-restart--restore-parts (form then)
  "Hand each part of FORM to its reader, one after another, and call THEN
with the problems once every reader is through: one a reader that is
undefined or signalled."
  (let ((parts (plist-get form :parts)) (problems nil))
    (cl-labels ((next ()
                  (if (null parts)
                      (funcall then (nreverse problems))
                    (pcase-let ((`(,reader . ,data) (pop parts)) (called nil) (start (float-time)))
                      (cl-flet ((through ()
                                  (unless called
                                    (setq called t)
                                    (warm-restart--timed (list :part reader) start)
                                    (next))))
                        (condition-case err
                            (funcall reader data #'through)
                          (error (push (list :part reader :reason (error-message-string err)) problems)
                                 (through))))))))
      (next))))

(defun warm-restart--restore-globals (form buffers &optional part)
  "Restore FORM's kill ring, registers, histories and globals; PART
`early' all but the registers, which point into BUFFERS, `registers'
those alone."
  (unless (eq part 'registers)
    (setq kill-ring (plist-get form :kill-ring)
          kill-ring-yank-pointer (nthcdr (or (plist-get form :yank-index) 0) kill-ring))
    (pcase-dolist (`(,var . ,value) (append (plist-get form :histories) (plist-get form :globals)))
      (set-default var value)))
  (unless (eq part 'early)
    (warm-restart--restore-registers form buffers)))

(defun warm-restart--restore-registers (form buffers)
  "Restore FORM's registers, positions in BUFFERS."
  (pcase-dolist (`(,char . ,value) (plist-get form :registers))
    (set-register char (pcase value
                         (`(warm-restart-position ,id ,pos) (warm-restart--marker (gethash id buffers) pos))
                         (`(file-query ,file ,pos) (or (warm-restart--marker (find-buffer-visiting file) pos) value))
                         (_ value)))))

(defun warm-restart--load-userlock ()
  "Load userlock.el so its functions never autoload over a binding."
  (dolist (function '(ask-user-about-lock ask-user-about-supersession-threat
                      userlock--ask-user-about-supersession-threat))
    (when (autoloadp (symbol-function function))
      (autoload-do-load (symbol-function function) function))))

(defun warm-restart--lock (buffers)
  "Lock the files of the modified BUFFERS, as their next edit would.
Nothing asks here.  A lock another editor holds is left, named, and
asked about at the next edit of the buffer or of a view of its text
\(`warm-restart-lock-pending').
A file changed on disk since it was read is named: saving asks."
  (warm-restart--load-userlock)
  (let (problems)
    (cl-letf (((symbol-function 'ask-user-about-lock)
               (lambda (_file opponent)
                 (push (list :lock opponent :reason "file locked by another editor; asks at the next edit") problems)
                 (setq-local warm-restart-lock-pending t)
                 nil))
              ((symbol-function 'ask-user-about-supersession-threat)
               (lambda (file)
                 (push (list :lock file :reason "changed on disk since it was read; saving asks first") problems))))
      (dolist (buffer buffers)
        (when (buffer-live-p buffer)
          (with-current-buffer buffer
            (when (and buffer-file-name (buffer-modified-p) (not (buffer-base-buffer)))
              (condition-case err (lock-buffer)
                (error (push (list :lock buffer-file-name :reason (error-message-string err)) problems))))))))
    (when problems
      (setq warm-restart-last-report (plist-put warm-restart-last-report :locks problems)))))

(defun warm-restart--activate ()
  "Run and clear `warm-restart-activate-functions'; return their problems."
  (let ((functions warm-restart-activate-functions) problems)
    (setq warm-restart-activate-functions nil)
    (dolist (function functions)
      (condition-case err (funcall function)
        (error (push (list :activate function :reason (error-message-string err)) problems))))
    (nreverse problems)))

(defun warm-restart--applied (form records buffers problems &optional laid-out)
  "The restore's state once FORM's RECORDS are back in BUFFERS with
PROBLEMS: its globals restored, and the text checked.  LAID-OUT: its
windows and all but its registers were already (`warm-restart--lay-out')."
  (let ((warm-restart-passive t)) (warm-restart--restore-globals form buffers (and laid-out 'registers)))
  (list :form form :records records :buffers buffers :laid-out laid-out
        :problems (append (warm-restart--verify records buffers) problems)))

(defun warm-restart--lay-out (form records buffers)
  "Show FORM's windows with the buffers of RECORDS restored so far in
BUFFERS, first in the buffer list, and its kill ring, histories and
globals; its registers wait for every buffer.  The problems."
  (let ((warm-restart--problems nil))
    (setq warm-restart--histories nil warm-restart--history-names nil)
    (let ((warm-restart-passive t)) (warm-restart--restore-globals form buffers 'early))
    (warm-restart--show-windows form records buffers)
    warm-restart--problems))

;;;; Startup restore

(defun warm-restart--restore-later (file)
  "Restore image FILE from the command loop, a record a turn: a session's
socket and window come first, and no large buffer holds them back or
freezes the session.  The buffers its windows show come first, then its
windows are laid out, then the rest come back while no key waits, their
modes waiting for each to be shown (`warm-restart--defer').  Its progress
is the `restore' stage of `romacs-startup-progress'."
  (let ((start (float-time)))
    (setq warm-restart--steps nil warm-restart--step-end start)
    (condition-case err
        (pcase-let* ((`(,form . ,blobs) (progn (warm-restart--claim-pending file) (warm-restart--read file)))
                     (records (warm-restart--prepare form)))
          (romacs-startup-progress 'restore (format "Restoring buffers 0/%d" (length records))
                                   (list :status 'running :done 0 :of (length records) :seconds 0))
          ;; Every part first: a reader that changes a mode's code does
          ;; so before a restored buffer takes the mode.
          (warm-restart--restore-parts
           form (lambda (problems)
                  (condition-case err
                      (pcase-let ((`(,shown . ,unseen) (warm-restart--split form records)))
                        (warm-restart--step file start form blobs records shown unseen 0 (make-hash-table :test #'equal)
                                            problems))
                    ((error quit) (warm-restart--report-later file start (list :error (error-message-string err))))))))
      ((error quit) (warm-restart--report-later file start (list :error (error-message-string err)))))))

(defun warm-restart--step (file start form blobs records pending unseen done buffers problems)
  "Restore the first of PENDING, the records of FORM's RECORDS shown in
its windows after the DONE restored, then the rest from the next turns of
the command loop; with none left, lay out its windows and go on with the
UNSEEN (`warm-restart--step-unseen') for the restore of FILE begun at
START."
  (condition-case err
      (if (null pending)
          (warm-restart--step-unseen file start form blobs records unseen done buffers
                                     (nconc (warm-restart--lay-out form records buffers) problems))
        (warm-restart--restored-one start blobs records (car pending) done buffers problems nil
                                    (lambda (done problems)
                                      (run-at-time 0 nil #'warm-restart--step file start form blobs records
                                                   (cdr pending) unseen done buffers problems))))
    ((error quit) (warm-restart--stopped file start records done err))))

(defun warm-restart--step-unseen (file start form blobs records pending done buffers problems)
  "As `warm-restart--step', for PENDING, records no window shows: each once
no key waits (else when the editor is next idle), its modes waiting for
it to be shown; with none left, finish the restore."
  (condition-case err
      (cond ((null pending)
             (prog1 (warm-restart--report-later file start (warm-restart--applied form records buffers problems t))
               (warm-restart--wake-soon)))
            ((input-pending-p)
             (run-with-idle-timer 0.1 nil #'warm-restart--step-unseen file start form blobs records pending done buffers problems))
            (t (warm-restart--restored-one start blobs records (car pending) done buffers problems t
                                           (lambda (done problems)
                                             (run-at-time 0 nil #'warm-restart--step-unseen file start form blobs records
                                                          (cdr pending) done buffers problems)))))
    ((error quit) (warm-restart--stopped file start records done err))))

(defun warm-restart--restored-one (start blobs records record done buffers problems defer next)
  "Restore RECORD of RECORDS with BLOBS into BUFFERS, DEFER its modes when
non-nil, say how far the restore begun at START is, and call NEXT with
the count done and the problems."
  (let* ((begun (float-time))
         (problems (nconc (let ((warm-restart--defer defer)) (warm-restart--restore-one record blobs buffers)) problems))
         (message-log-max nil))
    (warm-restart--timed (list :name (plist-get record :name) :mode (plist-get record :mode)) begun)
    (romacs-startup-progress 'restore (format "Restoring buffers %d/%d" (1+ done) (length records))
                             (list :status 'running :done (1+ done) :of (length records)
                                   :name (plist-get record :name) :seconds (- (float-time) start)))
    (message "Restoring session: %d/%d" (1+ done) (length records))
    (funcall next (1+ done) problems)))

(defun warm-restart--stopped (file start records done err)
  "End the restore of FILE begun at START, stopped by ERR after DONE of RECORDS."
  (warm-restart--report-later file start (list :error (format "stopped after %d of %d records: %s" done (length records)
                                                             (error-message-string err)))))

(defun warm-restart--report-later (file start state)
  "Finish the restore of FILE begun at START with STATE, as the
`restore' step's end."
  (let ((report (warm-restart--report file start state)))
    (romacs-startup-progress 'restore (if (plist-get report :error) "Session restore failed" "Session restored")
                             (list :status (if (plist-get report :error) 'failed 'done)
                                   :done (warm-restart--accounted report) :of (plist-get report :records)
                                   :error (plist-get report :error) :seconds (plist-get report :seconds)))
    report))

;;;; Activation and reporting

(defun warm-restart--finish (state)
  "Lay out STATE's windows, order its buffers and activate them; return
the report."
  (let* ((form (plist-get state :form))
         (records (plist-get state :records))
         (buffers (plist-get state :buffers))
         (skipped 0)
         (warm-restart--problems nil))
    (if (plist-get state :laid-out)
        ;; Laid out before every buffer was back: their windows' histories
        ;; now, and at any layout put again.
        (progn (setq warm-restart--history-names (warm-restart--names records buffers))
               (warm-restart--restore-histories warm-restart--history-names))
      (setq warm-restart--history-names nil)
      (warm-restart--show-windows form records buffers))
    (setq warm-restart--histories nil)
    (setq warm-restart--problems (append (warm-restart--activate) warm-restart--problems))
    ;; The adopters have claimed what they restore.  What the previous
    ;; session left in the keeper and nobody claimed ends here, as it
    ;; would have ended with that session; what is marked kept stays.
    (when (and (fboundp 'romacs-keeper-attached-p) (romacs-keeper-attached-p))
      (ignore-errors (romacs-keeper-close-orphans)))
    (let ((modified (cl-loop for buffer being the hash-values of buffers
                             if (null buffer) do (cl-incf skipped)
                             else if (buffer-modified-p buffer) collect buffer)))
      (run-at-time 0 nil #'warm-restart--lock modified))
    (list :buffers (- (hash-table-count buffers) skipped) :skipped skipped
          :records (length records) :lost (plist-get form :lost)
          :companions (cl-loop for record in records
                               for buffer = (gethash (plist-get record :id) buffers)
                               when (and (plist-get record :companion) (buffer-live-p buffer))
                               collect (list :buffer (plist-get record :companion) :carried-in (buffer-name buffer)))
          :problems (append (plist-get state :problems) (nreverse warm-restart--problems)))))

(defun warm-restart--accounted (report)
  "How many of REPORT's records were restored or explicitly declined."
  (+ (or (plist-get report :buffers) 0) (or (plist-get report :skipped) 0)))

(defun warm-restart--keep-p (report)
  "Non-nil when REPORT says carried text may not have arrived."
  (or (plist-get report :error)
      (cl-some (lambda (p) (plist-get p :text)) (plist-get report :problems))
      (< (warm-restart--accounted report) (plist-get report :records))))

(defun warm-restart--consume (file)
  "Keep FILE as the last restored image, replacing the previous one."
  (rename-file file (expand-file-name "restored.image" (file-name-directory file)) t))

(defun warm-restart--announce (report)
  "Say what REPORT's restore did; a failure is a warning, which shows.
Either way it names each buffer whose unsaved text the image left out."
  (let* ((lost (length (plist-get report :lost)))
         (unsaved (cl-loop for entry in (plist-get report :lost)
                           when (plist-get entry :unsaved) collect (plist-get entry :buffer)))
         (unsaved (if unsaved (format "; unsaved text not carried: %s" (string-join unsaved ", ")) ""))
         (failed (cl-loop for entry in (plist-get report :lost)
                          when (plist-get entry :failed) collect (plist-get entry :buffer)))
         (unsaved (concat unsaved
                          (mapconcat (lambda (c) (format "; text of %s carried in %s" (plist-get c :buffer) (plist-get c :carried-in)))
                                     (plist-get report :companions) "")
                          (if failed (format "; could not be saved: %s" (string-join failed ", ")) "")))
         (problems (length (plist-get report :problems))))
    (if (warm-restart--keep-p report)
        (display-warning 'warm-restart
                         (format "Session restore incomplete: %s; the image stays at %s (M-x warm-restart-report)%s"
                                 (or (plist-get report :error) (format "%d problems" problems))
                                 (plist-get report :file) unsaved))
      (message "Session restored: %d buffers in %.2f s%s%s%s%s"
               (plist-get report :buffers) (plist-get report :seconds) unsaved
               (if (> lost 0) (format "; %d not carried" lost) "")
               (if (> problems 0) (format "; %d problems" problems) "")
               (if (> (+ lost problems) 0) " (M-x warm-restart-report)" "")))))

(defun warm-restart--report (file start state)
  "Finish STATE's restore of image FILE begun at START; return the report."
  (let ((report (append (list :file file)
                        (if (plist-get state :error) state
                          (condition-case err (warm-restart--finish state)
                            (error (list :error (error-message-string err))))))))
    (setq report (append (list :seconds (- (float-time) start) :steps (reverse warm-restart--steps)) report))
    (setq warm-restart--steps nil warm-restart--step-end nil)
    (unless (warm-restart--keep-p report)
      (condition-case err (warm-restart--consume file)
        (error (setq report (plist-put report :problems
                                       (cons (list :image file :reason (error-message-string err))
                                             (plist-get report :problems)))))))
    (setq warm-restart-last-report report)
    (warm-restart--announce report)
    report))

(provide 'warm-restart-restore)
;;; warm-restart-restore.el ends here
