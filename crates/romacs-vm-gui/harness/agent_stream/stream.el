;;; stream.el --- An agent stream through the real record path  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; A supervisor's journal (claude.jsonl or codex.jsonl, made by gen.py)
;; fed by feed.py to a process whose filter is `romacs-agent--filter': the
;; drain, JSON parse, its harness's decoder, the session's records, its
;; event functions, the chat's rendering and its Markdown faces.  The session is made as a live
;; one is: registered, caught up, its chat made by `romacs-agent-log-chat'.
;; The supervisor and its socket are not in the path.
;;
;; `agent-stream-batch' runs it whole in batch, the faces' batch
;; (`pre-redisplay-functions') after each wait as a redisplay would, and
;; prints one AGENT-STREAM line; it fails unless every record was handled,
;; none failed and the chat shows the replies.  The same file runs under
;; Romacs and the pinned GNU (gnu-shims.el first; run.py).
;;
;; `agent-stream-gui' is for a GUI session (perkey_live.py --stream): the
;; chat beside the typed buffer, or in no window, and the stream started
;; by the first character typed outside the minibuffer.

;;; Code:

(require 'cl-lib)
(require 'romacs-agent)
(require 'romacs-agent-claude)
(require 'romacs-agent-codex)
(require 'romacs-agent-log)

(defvar agent-stream-dir (file-name-directory (or load-file-name buffer-file-name)))
(defvar agent-stream-session nil)
(defvar agent-stream-chat nil)
(defvar agent-stream-process nil)
(defvar agent-stream-records 0 "Records the feed sends.")
(defvar agent-stream-faces t "Whether the chat's Markdown is faced (noface.el).")
(defvar agent-stream-progress nil "Where feed.py says how far it got.")
(defvar agent-stream-wait-go nil "Whether the feed waits for `agent-stream--go'.")
(defvar agent-stream-profile nil
  "Whether a GUI stream is profiled (`profiler-cpu-start') from its go to
its last record, the result in PROGRESS.profile (`agent-stream--profile').")

;; What the run did: filter calls and lines, faces batches, drain slices
;; (ms and records) and batch ms, and the evaluating thread's instructions
;; in the drain and the faces (Romacs's `romacs-instructions'; 0 in GNU).
(defvar agent-stream-filter-calls 0)
(defvar agent-stream-filter-lines 0)
(defvar agent-stream-slices nil)
(defvar agent-stream-batches nil)
(defvar agent-stream-drain-instructions 0)
(defvar agent-stream-faces-instructions 0)
(defvar agent-stream-go-instructions nil)
(defvar agent-stream-end-instructions nil)
(defvar agent-stream--log-timer nil
  "The timer of `agent-stream--log', cancelled after its line at the stream's end.")

(defun agent-stream--instructions ()
  (if (fboundp 'romacs-instructions) (romacs-instructions) 0))

(defun agent-stream--timed-faces (fn &rest args)
  (let ((i (agent-stream--instructions)))
    (prog1 (apply fn args)
      (cl-incf agent-stream-faces-instructions (- (agent-stream--instructions) i)))))
(advice-add 'romacs-agent-log-faces--before-redisplay :around #'agent-stream--timed-faces)

(defvar agent-stream--draining nil
  "Set, not bound, while a drain slice runs: a nested command (a key run
inside the slice's turn) may see the turn's bindings swapped out.")
(defvar agent-stream-nested nil "Commands run inside a drain slice, newest first.")

(defun agent-stream--note-nested ()
  (when agent-stream--draining (push this-command agent-stream-nested)))
(add-hook 'post-command-hook #'agent-stream--note-nested)

(defun agent-stream--timed-drain (drain process)
  (let ((seq (romacs-agent-seq agent-stream-session)) (start (float-time)) (i (agent-stream--instructions))
        (outer agent-stream--draining))
    (prog1 (unwind-protect (progn (setq agent-stream--draining t) (funcall drain process))
             (setq agent-stream--draining outer))
      (cl-incf agent-stream-drain-instructions (- (agent-stream--instructions) i))
      (when (and agent-stream-go-instructions (not agent-stream-end-instructions)
                 (>= (romacs-agent-seq agent-stream-session) agent-stream-records))
        (setq agent-stream-end-instructions (agent-stream--instructions))
        (when (and agent-stream-profile agent-stream-progress)
          (agent-stream--profile (concat agent-stream-progress ".profile"))))
      (push (cons (* 1000 (- (float-time) start)) (- (romacs-agent-seq agent-stream-session) seq))
            agent-stream-slices))))
(advice-add 'romacs-agent--drain :around #'agent-stream--timed-drain)

(defun agent-stream--count-filter (process frames)
  (cl-incf agent-stream-filter-calls)
  (cl-incf agent-stream-filter-lines (length frames))
  (romacs-agent--filter process frames))

(defun agent-stream--percentiles (values)
  (let* ((v (vconcat (sort (copy-sequence values) #'<))) (n (length v)))
    (unless (zerop n)
      (list :n n :p50 (aref v (/ n 2)) :p99 (aref v (min (1- n) (floor (* n 0.99)))) :max (aref v (1- n))
            :sum (apply #'+ values)))))

(defun agent-stream--harness (journal)
  "The harness JOURNAL is of: `codex' when its first record is an
app-server request (gen.py --harness codex), else `claude'."
  (with-temp-buffer
    (insert-file-contents journal nil 0 200)
    (if (looking-at-p "{\"in\":{\"id\":\"turn/start:") 'codex 'claude)))

(defun agent-stream-setup (dir state journal)
  "A session of JOURNAL's harness in STATE registered as a live one, its
chat buffer made, its state in DIR."
  (let* ((harness (agent-stream--harness journal))
         (session (romacs-agent--make :id "00000000-0000-4000-8000-00000000a9e5" :harness harness
                                      :provider (symbol-name harness) :title "Synthetic stream" :state state
                                      :cwd "/tmp/wordfreq" :dir dir :host-socket (expand-file-name "s.sock" dir)
                                      ;; gen.py's thread: its notifications are the session's own.
                                      :harness-session (and (eq harness 'codex)
                                                            "00000000-0000-4000-8000-0000000c0de5"))))
    (setf (romacs-agent-caught-up session) t)
    (puthash (romacs-agent-id session) session romacs-agent--sessions)
    (setq agent-stream-session session
          agent-stream-chat (romacs-agent-log-chat session))
    session))

(defun agent-stream-start (journal pace &optional limit loops)
  "Feed JOURNAL at PACE (\"real\" or \"fast\"), LIMIT records of it, LOOPS times."
  (let* ((args (append (list "python3" "-I" (expand-file-name "feed.py" agent-stream-dir) journal "--pace" pace)
                       (and limit (list "--limit" (number-to-string limit)))
                       (and loops (list "--loops" (number-to-string loops)))
                       (and agent-stream-progress (list "--progress" agent-stream-progress))
                       (and agent-stream-wait-go (list "--wait-go"))))
         (process (make-process :name "agent-stream" :command args :noquery t :connection-type 'pipe
                                :coding 'no-conversion :filter #'agent-stream--count-filter)))
    (romacs-agent--frame process)
    (process-put process 'romacs-agent agent-stream-session)
    (process-put process 'romacs-agent-kept t)
    (setf (romacs-agent-connection agent-stream-session) process)
    (setq agent-stream-process process
          agent-stream-records (* (or loops 1)
                                  (or limit (with-temp-buffer (insert-file-contents journal)
                                                              (count-lines (point-min) (point-max))))))
    process))

;;; Batch

(defvar agent-stream-faces-batches 0)

(defun agent-stream--faces ()
  "What a redisplay of the chat runs first: its faces' batch."
  (with-current-buffer agent-stream-chat
    (when (memq 'romacs-agent-log-faces--before-redisplay pre-redisplay-functions)
      (cl-incf agent-stream-faces-batches)
      (let ((start (float-time)))
        (run-hook-with-args 'pre-redisplay-functions (get-buffer-window))
        (push (* 1000 (- (float-time) start)) agent-stream-batches)))))

(defun agent-stream-wait-batch ()
  "Wait for every record, running the faces' batch after each wait."
  (let ((turns 0))
    (while (< (romacs-agent-seq agent-stream-session) agent-stream-records)
      (when (> (cl-incf turns) 2000000)
        (error "agent-stream: stuck at seq %d" (romacs-agent-seq agent-stream-session)))
      (accept-process-output agent-stream-process 0.05)
      (agent-stream--faces))
    ;; Timers due now (a drain's tail), then the last faces.
    (dotimes (_ 3) (accept-process-output nil 0.01) (agent-stream--faces))))

(defun agent-stream--face-runs ()
  (with-current-buffer agent-stream-chat
    (let ((runs nil) (at (point-min)))
      (while (< at (point-max))
        (let ((next (next-single-property-change at 'face nil (point-max))))
          (push (list (- next at) (get-text-property at 'face)) runs)
          (setq at next)))
      (nreverse runs))))

(defun agent-stream--check-faces ()
  "Reject a rendering failure even in a run without Markdown faces."
  (with-current-buffer agent-stream-chat
    (save-excursion
      (goto-char (point-min))
      ;; A reply may quote the warning that `romacs-agent-log-faces-end' draws.
      (let ((warning (concat "\n" (romacs-agent-glyph 'warning) " shown without its faces: ")))
        (while (search-forward warning nil t)
          (when (eq (get-text-property (1- (point)) 'face) 'romacs-agent-log-denied)
            (error "agent-stream: %s"
                   (buffer-substring-no-properties (1+ (match-beginning 0)) (line-end-position))))))
      (when agent-stream-faces
        (goto-char (point-max))
        (search-backward "import argparse")
        (unless (get-text-property (point) 'face) (error "agent-stream: the last code block has no faces"))))))

(defun agent-stream-check ()
  "Fail unless the whole stream was handled and drawn: every record, no
handler failing, the replies' text, tool rows and code faces."
  (let ((failed (with-current-buffer (messages-buffer)
                  (save-excursion
                    (goto-char (point-min))
                    (let ((n 0)) (while (search-forward "Handling a record failed" nil t) (cl-incf n)) n))))
        (text (with-current-buffer agent-stream-chat (buffer-substring-no-properties (point-min) (point-max)))))
    (unless (= (romacs-agent-seq agent-stream-session) agent-stream-records)
      (error "agent-stream: seq %d of %d" (romacs-agent-seq agent-stream-session) agent-stream-records))
    (unless (= agent-stream-filter-lines agent-stream-records)
      (error "agent-stream: received %d of %d lines" agent-stream-filter-lines agent-stream-records))
    (unless (zerop failed) (error "agent-stream: %d records failed" failed))
    (unless (string-match-p "python -m pytest -q" text) (error "agent-stream: no Bash tool row"))
    (unless (string-match-p "import argparse" text) (error "agent-stream: no code block"))
    (agent-stream--check-faces)
    (list :seq (romacs-agent-seq agent-stream-session) :chars (length text)
          :text-hash (secure-hash 'sha1 text)
          :faces-hash (secure-hash 'sha1 (prin1-to-string (agent-stream--face-runs)))
          :filter-calls agent-stream-filter-calls :filter-lines agent-stream-filter-lines
          :faces-batches agent-stream-faces-batches
          :slice-ms (agent-stream--percentiles (mapcar #'car agent-stream-slices))
          :slice-records (agent-stream--percentiles (mapcar #'cdr agent-stream-slices))
          :batch-ms (agent-stream--percentiles agent-stream-batches))))

(defun agent-stream-batch (journal pace &optional limit)
  "Feed JOURNAL at PACE, LIMIT records of it, and print one AGENT-STREAM line."
  (agent-stream-setup (make-temp-file "agent-stream-" t) 'running journal)
  (garbage-collect)
  (let ((start (float-time)) (i (agent-stream--instructions)))
    (agent-stream-start journal pace limit)
    (agent-stream-wait-batch)
    (princ (format "AGENT-STREAM %S\n"
                   (append (list :wall-ms (* 1000 (- (float-time) start)) :records agent-stream-records
                                 :eval-instructions (and (fboundp 'romacs-instructions)
                                                         (- (agent-stream--instructions) i)))
                           (unless (and limit (zerop limit)) (agent-stream-check)))))))

;;; GUI

(defun agent-stream--go ()
  "The first character typed outside the minibuffer: the stream starts,
its session running as a dispatched turn's is."
  (when (and (eq this-command 'self-insert-command) (not (minibufferp)))
    (remove-hook 'pre-command-hook #'agent-stream--go)
    (setq agent-stream-go-instructions (agent-stream--instructions)
          agent-stream-drain-instructions 0 agent-stream-faces-instructions 0)
    (setf (romacs-agent-state agent-stream-session) 'running
          (romacs-agent-turn-start agent-stream-session) (float-time))
    (romacs-agent--changed agent-stream-session)
    (when agent-stream-profile (profiler-cpu-start 1000000))
    (process-send-string agent-stream-process "go\n")))

(defun agent-stream--profile (file)
  "Stop the CPU profiler and write FILE: each function's samples in it
and under it, most under first, from the log's backtraces (innermost
first)."
  (let ((log (profiler-cpu-log)) (self (make-hash-table :test #'equal))
        (total (make-hash-table :test #'equal)) (all 0))
    (profiler-cpu-stop)
    (maphash (lambda (backtrace count)
               (cl-incf all count)
               (let ((seen nil))
                 (cl-loop for frame across backtrace for first = t then nil
                          for name = (format "%s" frame)
                          when frame do
                          (when first (cl-incf (gethash name self 0) count))
                          (unless (member name seen)
                            (push name seen)
                            (cl-incf (gethash name total 0) count)))))
             log)
    (with-temp-file file
      (insert (format "samples %d\n%8s %8s  function\n" all "total" "self"))
      (dolist (name (seq-take (sort (hash-table-keys total) (lambda (a b) (> (gethash a total) (gethash b total)))) 80))
        (insert (format "%8d %8d  %s\n" (gethash name total) (gethash name self 0) name))))))

(defun agent-stream-gui (journal pace loops progress &optional hidden)
  "Show the stream's chat in a window below the selected one, which stays
selected, at its end so it follows its stream; with HIDDEN, in no window.
At the first key, feed it JOURNAL at PACE, LOOPS times (nil PACE: the
chat shown, its session idle, no stream).  PROGRESS: where the feed says
how far it got; PROGRESS.log gets the chat's state every 5 s until the
stream ends."
  (agent-stream-setup (make-temp-file "agent-stream-" t) 'idle journal)
  (unless hidden
    (save-selected-window
      (select-window (split-window-below))
      (switch-to-buffer agent-stream-chat)
      (goto-char (point-max))))
  (when pace
    (setq agent-stream-progress progress agent-stream-wait-go t)
    (agent-stream-start journal pace nil loops)
    (add-hook 'pre-command-hook #'agent-stream--go)
    (setq agent-stream--log-timer (run-at-time 5 5 #'agent-stream--log (concat progress ".log")))))

(defun agent-stream--log (file)
  "Append the chat's state to FILE: how far it got, the evaluating
thread's instructions since the stream began, in its drain and faces."
  (write-region
   (format "%S\n" (list (float-time) :seq (romacs-agent-seq agent-stream-session)
                        :state (romacs-agent-state agent-stream-session)
                        :eval (and agent-stream-go-instructions
                                   (- (or agent-stream-end-instructions (agent-stream--instructions))
                                      agent-stream-go-instructions))
                        :drain agent-stream-drain-instructions :faces agent-stream-faces-instructions
                        :nested (reverse agent-stream-nested)
                        :chat (buffer-size agent-stream-chat)
                        :end-visible (let ((w (get-buffer-window agent-stream-chat t)))
                                       (and w (pos-visible-in-window-p
                                               (with-current-buffer agent-stream-chat (point-max)) w)))))
   nil file t 'silent)
  ;; A line costs about 7M instructions, 1.4M/s at its period: past the
  ;; stream's end it would be all the chat at rest is measured to cost.
  (when agent-stream-end-instructions (cancel-timer agent-stream--log-timer)))

(provide 'agent-stream)
;;; stream.el ends here
