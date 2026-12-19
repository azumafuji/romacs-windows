;;; romacs-agent-remote-tests.el --- Remote session mirrors  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

(require 'ert)
(require 'romacs-agent-remote)

(defun romacs-agent-remote-tests--compact-after-switch (from to)
  "Return the chat's progress for /compact after switching FROM to TO."
  (let* ((client (romacs-agent-client--make))
         (source (romacs-agent-remote--make :client client))
         (romacs-agent-remote--source source))
    (cl-flet ((row (harness)
                (romacs-agent-rpc-object "id" "far" "harness" harness "state" "running" "title" "Far"))
              (input (seq text)
                (let* ((events (romacs-agent-wire-unit (list (list :type 'input :text text :seq seq))))
                       (unit (romacs-agent-rpc-object "seq" seq "events" events)))
                  (romacs-agent-remote--followed client "far" (list 'more (list unit))))))
      (with-temp-buffer
        (romacs-agent-log-mode)
        (setq romacs-agent-log--source source
              romacs-agent-log--session (romacs-agent-remote--mirror source (row from))
              romacs-agent-log--end (copy-marker (point-min) t)
              romacs-agent-log--input (point-min-marker))
        (puthash "far" (current-buffer) (romacs-agent-remote-chats source))
        (romacs-agent-log--separator t)
        (input 1 "Hello")
        (romacs-agent-remote--followed client "far" (list 'row (row to)))
        (input 2 "/compact")
        (romacs-agent-composer-slash-doing (current-buffer))))))

(ert-deftest romacs-agent-remote-compact-after-switch-to-claude ()
  (should (equal (romacs-agent-remote-tests--compact-after-switch "codex" "claude")
                 '(working . "compacting context..."))))

(ert-deftest romacs-agent-remote-compact-after-switch-to-codex ()
  (should-not (romacs-agent-remote-tests--compact-after-switch "claude" "codex")))

(ert-deftest romacs-agent-remote-keeps-driver-for-same-harness ()
  (let* ((source (romacs-agent-remote--make))
         (row (romacs-agent-rpc-object "id" "far" "harness" "codex"))
         (session (romacs-agent-remote--mirror source row))
         (driver (romacs-agent--driver session))
         (renamed (romacs-agent-rpc-object "id" "far" "harness" "codex" "title" "Renamed")))
    (should (eq (romacs-agent-remote--mirror source renamed) session))
    (should (eq (romacs-agent-driver session) driver))))

;;; romacs-agent-remote-tests.el ends here
