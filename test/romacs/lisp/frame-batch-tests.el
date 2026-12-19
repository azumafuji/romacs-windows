;;; frame-batch-tests.el --- Frames in a batch session  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Romacs has no text-terminal frames: in batch, without a window
;; system, `make-frame' refuses with pinned GNU's error, not with a
;; `void-function' for GNU's `make-terminal-frame'.

;;; Code:

(require 'ert)

(ert-deftest frame-batch-make-frame-signals-unknown-terminal-type ()
  (skip-unless (null window-system))
  (let ((frames (frame-list)))
    (should (equal (should-error (make-frame)) '(error "Unknown terminal type")))
    (should (equal (should-error (make-frame '((name . "x")))) '(error "Unknown terminal type")))
    (should (equal (frame-list) frames))))

;;; frame-batch-tests.el ends here
