;;; perfbench-windows.el --- keys for perfbench_windows.py's GUI rows  -*- lexical-binding: t -*-

;;; Commentary:
;; Windows has no headless compositor to type into an editor, so
;; perfbench_windows.py has each editor type into itself: every group of
;; key events goes to `unread-command-events' from a timer, GAP seconds
;; after the last, and the command loop reads it as it reads a key the
;; window system delivers.  A key's latency is still measured as
;; perfbench.py measures it on Linux, by perfbench-gui.el: from
;; `pre-command-hook' to the next idle moment.  The parity probe's polling
;; is paused while the keys go (`perfbench-gui-pause'), as perfbench.py
;; pauses it for a measured phase.  Loaded after perfbench-gui.el and
;; parity_probe.el, by the init perfbench_windows.py writes.

;;; Code:

(require 'cl-lib)

(defun perfbench-windows-type (groups gap done &optional pause)
  "Give the command loop each of GROUPS, a list of key events, GAP seconds
apart, then write the time to the file DONE.  The parity probe's polling
stops meanwhile: until the last key has run, or for PAUSE seconds when
given (a session command, whose own finish restarts it)."
  (perfbench-gui-pause (or pause (+ 2 (* (length groups) (+ gap 0.2)))))
  (let ((rest groups))
    (cl-labels ((next ()
                  (if rest
                      (progn (setq unread-command-events (append unread-command-events (pop rest)))
                             (run-with-timer gap nil #'next))
                    (run-with-timer 0.25 nil (lambda ()
                                               (unless pause (perfbench-gui-resume))
                                               (perfbench-gui-stamp done))))))
      (run-with-timer 0.25 nil #'next)))
  t)

(defun perfbench-windows-resolution ()
  "The smallest step `float-time' takes here, the finest time a row can show."
  (let ((smallest 1.0))
    (dotimes (_ 20)
      (let* ((start (float-time)) (next start))
        (while (= next start) (setq next (float-time)))
        (setq smallest (min smallest (- next start)))))
    smallest))

;;; perfbench-windows.el ends here
