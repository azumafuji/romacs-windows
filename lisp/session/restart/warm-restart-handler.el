;;; warm-restart-handler.el --- Desktop handler invocation for warm-restart  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Invokes a major mode's `desktop-buffer-mode-handlers' function under
;; the dynamic desktop bindings a handler expects, with an explicit
;; opt-out (`warm-restart-handler-skipped') so a handler can decline to
;; restore a stale buffer without triggering plain-text rescue.

;;; Code:

(require 'desktop)

(defvar desktop-buffer-file-name)
(defvar desktop-buffer-name)
(defvar desktop-buffer-major-mode)
(defvar desktop-buffer-minor-modes)
(defvar desktop-buffer-point)
(defvar desktop-buffer-mark)
(defvar desktop-buffer-read-only)
(defvar desktop-buffer-misc)
(defvar desktop-buffer-locals)
(defvar desktop-dirname)
(defvar desktop-buffer-ok-count)
(defvar desktop-buffer-fail-count)

(defvar warm-restart-handler-skipped nil
  "Bound to `armed' while `warm-restart--call-desktop-handler' runs.
A desktop restore handler may set this to t (only when `eq' to `armed')
and return nil to decline restoring a buffer without error or rescue.")

(defun warm-restart--call-desktop-handler (record dirname buffers)
  "Call RECORD's desktop handler with DIRNAME's bindings, returning its buffer.
Record an explicit decline in BUFFERS with a nil value for RECORD's id."
  (let* ((mode (plist-get record :mode))
         (handler (or (cdr (assq mode desktop-buffer-mode-handlers))
                      (error "No desktop handler for %s" mode)))
         (desktop-buffer-file-name (plist-get record :file))
         (desktop-buffer-name (plist-get record :name))
         (desktop-buffer-major-mode mode)
         (desktop-buffer-minor-modes (plist-get record :minor-modes))
         (desktop-buffer-point (plist-get record :point))
         (desktop-buffer-mark (list (plist-get record :mark) (plist-get record :mark-active)))
         (desktop-buffer-read-only (plist-get record :read-only))
         (desktop-buffer-misc (plist-get record :misc))
         (desktop-buffer-locals (plist-get record :locals))
         (desktop-dirname dirname)
         (desktop-buffer-ok-count 0)
         (desktop-buffer-fail-count 0)
         (default-directory (plist-get record :directory))
         (warm-restart-handler-skipped 'armed)
         (buffer (save-current-buffer
                   (funcall handler desktop-buffer-file-name desktop-buffer-name desktop-buffer-misc))))
    (cond ((eq warm-restart-handler-skipped t) (puthash (plist-get record :id) nil buffers))
          ((buffer-live-p buffer) buffer)
          (t (error "%s's handler made no buffer" mode)))))

(provide 'warm-restart-handler)
;;; warm-restart-handler.el ends here
