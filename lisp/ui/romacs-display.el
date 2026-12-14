;;; romacs-display.el --- Buffer placement and redisplay checks -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:

;; `romacs-display-buffer-beside' shows a buffer without changing focus.
;; Redisplay answers a window from its last snapshot while what that
;; snapshot read is unchanged (crates/romacs-vm/src/display.rs,
;; `reuse_shown').  `romacs--display-stats' counts what it did.

;;; Code:

(defun romacs-display-buffer-beside (buffer)
  "Show BUFFER beside the selected window without moving focus.
Return the window used, or nil if BUFFER is already visible or
`display-buffer' cannot show it."
  (unless (get-buffer-window buffer 'visible)
    (save-selected-window
      (display-buffer
       buffer
       '((display-buffer-reuse-window display-buffer-use-some-window display-buffer-pop-up-window)
         (inhibit-same-window . t))))))

(defvar romacs-display-check nil
  "Non-nil makes redisplay build in full the text of each window it reuses,
and compare the two: text, raw bytes, face runs, line ends, start, point,
stretches, images, wraps and line numbers.  A difference is an input the
reuse missed; it is counted (`check-mismatches' in `romacs--display-stats')
and logged once per window and cause as a display diagnostic.  Not
compared: the mode and header lines, which reuse expands again, and what
lays the text out (tab width, line wrap, scroll, fringes and margins,
underline rules).  For tests: it costs a full build of every reused
window, and that work is in what `romacs--display-stats' counts
\(instructions, conses, measures).")

(provide 'romacs-display)
;;; romacs-display.el ends here
