;;; romacs-agent-log-header-tests.el --- Standalone chat headers  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'romacs-agent-log)

(ert-deftest romacs-agent-log-draws-a-header-before-loading-the-menu ()
  (with-temp-buffer
    (let ((romacs-agent-glyphs nil)
          (romacs-agent-log--session
           (romacs-agent--make :id "preview" :harness 'claude :provider "claude"
                               :model "claude-opus-5-5" :state 'idle
                               :context-used 450 :context-window 1800)))
      (romacs-agent-log--header-show)
      (should (string-suffix-p "25%%" header-line-format))
      (let ((chip (romacs-agent-ui-chip-of (current-buffer))))
        (should (string-prefix-p chip header-line-format))
        (setf (romacs-agent-context-used romacs-agent-log--session) 900)
        (romacs-agent-log--header-show)
        (should (string-suffix-p "50%%" header-line-format))
        (should (eq chip (romacs-agent-ui-chip-of (current-buffer))))))))

;;; romacs-agent-log-header-tests.el ends here
