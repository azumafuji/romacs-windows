;;; romacs-agent-log-header-tests.el --- Standalone chat headers  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'ert)
(require 'cl-lib)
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

(ert-deftest romacs-agent-log-header-counts-from-zero-for-a-future-turn ()
  (with-temp-buffer
    (let ((romacs-agent-glyphs nil)
          (romacs-agent-log--session
           (romacs-agent--make :id "preview" :harness 'claude :provider "claude"
                               :state 'running :turn-start 100.0))
          (now 90.0))
      (cl-letf (((symbol-function 'float-time) (lambda (&optional _) now)))
        (romacs-agent-log--header-show)
        (should (string-search "  0s · " header-line-format))
        (should (string-suffix-p " stops" header-line-format))
        (setq now 102.6)
        (romacs-agent-log--header-show)
        (should (string-search "  3s · " header-line-format))))))

;;; romacs-agent-log-header-tests.el ends here
