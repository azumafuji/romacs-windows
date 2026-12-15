;;; noface.el --- The chat's Markdown faces off, on either engine  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Romacs's Markdown reader is native (prims/markdown.rs); GNU has none to
;; run.  For the path both run, the reader returns no faces, no code blocks
;; and no blocks for tables: the faces' Lisp batch still runs.

;;; Code:

(defvar agent-stream-faces)
(setq agent-stream-faces nil)
(defun romacs-markdown--fontify (beg _end _faces &optional _from _hide-links) (list beg nil))
(defun romacs-markdown--blocks (_beg _end) nil)

;;; noface.el ends here
