;;; romacs-agent-board.el --- Agent threads as a flat todo drawer  -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Load the session package before the board subscribes to its events.
;; The commands live in romacs-agent-board-mode.el and the rows in
;; romacs-agent-board-view.el. A remote connection can load just the view.

;;; Code:
(require 'romacs-agent)
(require 'romacs-agent-board-view)
(require 'romacs-agent-history)
(require 'romacs-agent-board-mode)

(declare-function romacs-mode-menu-register "romacs-mode-menu" (mode target))

(cl-defmethod romacs-agent-board-source-new ((_source romacs-agent-log-local-source) cwd)
  (apply #'funcall-interactively #'romacs-agent-start
         (romacs-agent--start-arguments (if cwd (file-name-as-directory cwd) (romacs-agent--project-default)))))

(defun romacs-agent-board--local-refresh ()
  "Refresh the board when its listing is this editor's own."
  (when (romacs-agent-log-local-source-p romacs-agent-board-source)
    (romacs-agent-board--refresh)))

(defun romacs-agent-board--listing-event (_session event)
  "Invalidate the local listing when EVENT can move its filter inputs."
  (when-let* (((memq (plist-get event :type) '(changed selection cwd title)))
              ((romacs-agent-log-local-source-p romacs-agent-board-source))
              (buffer (get-buffer romacs-agent-board--name)))
    (with-current-buffer buffer (setq romacs-agent-board--listing nil))))

(add-hook 'romacs-agent-event-functions #'romacs-agent-board--listing-event)
(add-hook 'romacs-agent-ui-changed-hook #'romacs-agent-board--local-refresh)

(with-eval-after-load 'romacs-mode-menu
  (romacs-mode-menu-register 'romacs-agent-board-mode 'romacs-agent-board-mode-map))

(provide 'romacs-agent-board)
;;; romacs-agent-board.el ends here
