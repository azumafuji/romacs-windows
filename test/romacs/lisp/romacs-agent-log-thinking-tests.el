;;; romacs-agent-log-thinking-tests.el --- Collapsible reasoning in agent chats -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

(require 'cl-lib)
(require 'ert)
(require 'romacs-mcp)

(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent-log)
  (require 'romacs-agent-menu))

(defmacro romacs-agent-log-thinking-tests--with-chat (&rest body)
  "Run BODY in an agent chat buffer with default summary reasoning display."
  (declare (indent 0))
  `(let ((romacs-agent-log-thinking-display 'summary)
         (romacs-agent-log-thinking-lines 1)
         (romacs-agent-log-thinking-width 60))
     (with-temp-buffer
       (romacs-agent-log-mode)
       (setq romacs-agent-log--session (romacs-agent--make :id "t" :harness 'agy :state 'running)
             romacs-agent-log--end (copy-marker (point-min) t)
             romacs-agent-log--input (point-min-marker))
       (romacs-agent-log--separator t)
       (cl-flet ((draw (&rest event) (romacs-agent-log-draw romacs-agent-log--session event)))
         (ignore #'draw)
         ,@body))))

(ert-deftest romacs-agent-log-thinking-streamed-headings ()
  (romacs-agent-log-thinking-tests--with-chat
    (draw :type 'thinking :text "**Check")
    (draw :type 'thinking :text "ing**\n\n**Reading**")
    (draw :type 'message-end)
    (draw :type 'delta :text "Done.")
    (goto-char (point-min))
    (should (search-forward "Checking → Reading\n\nDone." nil t))
    (let ((pos (search-backward "Reading")))
      (should (get-text-property pos 'read-only))
      (should-not (invisible-p pos))
      (romacs-agent-log-toggle-thinking 'hide)
      (should (invisible-p pos))
      (romacs-agent-log-toggle-thinking 'full)
      (should-not (invisible-p pos)))))

(ert-deftest romacs-agent-log-thinking-cutoff-cases ()
  (should-not (romacs-agent-log--thinking-cutoff "Short thought." 1 60))
  (should (= (romacs-agent-log--thinking-cutoff "First line.\nSecond line." 1 60) 11))
  (should-not (romacs-agent-log--thinking-cutoff "First.\nSecond." 2 60))
  (should (= (romacs-agent-log--thinking-cutoff "First.\nSecond.\nThird." 2 60) 14))
  (let* ((long "Checking the repository layout and every single file carefully.")
         (cut (romacs-agent-log--thinking-cutoff long 1 35)))
    (should cut)
    (should (<= cut 35))
    (should (equal (substring long 0 cut) "Checking the repository layout and"))))

(ert-deftest romacs-agent-log-thinking-summary-full-and-hide-toggle ()
  (romacs-agent-log-thinking-tests--with-chat
    (draw :type 'thinking :text "Checking the worktree.\n\nReading romacs-agent.el in detail.")
    (draw :type 'delta :text "Here is the answer.")
    (draw :type 'message-end)
    ;; Full text stays in the buffer; summary mode shows line 1 and hides the tail with ellipsis.
    (let* ((text (buffer-substring-no-properties (point-min) romacs-agent-log--end))
           (line1-pos (1+ (string-search "Checking" text)))
           (line2-pos (1+ (string-search "Reading" text))))
      (should (string-search "Reading romacs-agent.el" text))
      (should-not (invisible-p line1-pos))
      (should (invisible-p line2-pos))
      (should (equal (substring-no-properties (romacs-agent-menu--thinking-label)) "Reasoning: summary"))
      ;; Toggle to full: everything visible.
      (romacs-agent-log-toggle-thinking)
      (should-not (invisible-p line1-pos))
      (should-not (invisible-p line2-pos))
      (should (equal (substring-no-properties (romacs-agent-menu--thinking-label)) "Reasoning: full"))
      ;; Toggle to hide: entire reasoning block hidden, navigation skips it.
      (romacs-agent-log-toggle-thinking)
      (should (invisible-p line1-pos))
      (should (invisible-p line2-pos))
      (should (equal (substring-no-properties (romacs-agent-menu--thinking-label)) "Reasoning: hidden"))
      (goto-char (point-min))
      (romacs-agent-log-next 1)
      (should (eq (get-text-property (point) 'romacs-agent-log-entry) 'text))
      ;; Toggle back to summary.
      (romacs-agent-log-toggle-thinking)
      (should-not (invisible-p line1-pos))
      (should (invisible-p line2-pos)))))

(ert-deftest romacs-agent-log-thinking-inline-ret-toggle-and-reset ()
  (romacs-agent-log-thinking-tests--with-chat
    (draw :type 'thinking :text "First route.\n\nFirst details.")
    (draw :type 'delta :text "Step 1.")
    (draw :type 'message-end)
    (draw :type 'thinking :text "Second route.\n\nSecond details.")
    (draw :type 'delta :text "Step 2.")
    (draw :type 'message-end)
    (let* ((text (buffer-substring-no-properties (point-min) romacs-agent-log--end))
           (first-head (1+ (string-search "First route." text)))
           (first-tail (1+ (string-search "First details." text)))
           (second-tail (1+ (string-search "Second details." text))))
      ;; Both collapsed initially; RET expands only the first block.
      (should (invisible-p first-tail))
      (should (invisible-p second-tail))
      (goto-char first-head)
      (romacs-agent-log-open)
      (should-not (invisible-p first-tail))
      (should (invisible-p second-tail))
      ;; RET again collapses it back.
      (romacs-agent-log-open)
      (should (invisible-p first-tail))
      ;; In full mode, RET collapses a single block; toggling resets overrides.
      (romacs-agent-log-toggle-thinking 'full)
      (should-not (invisible-p first-tail))
      (goto-char first-head)
      (romacs-agent-log-open)
      (should (invisible-p first-tail))
      (should-not (invisible-p second-tail))
      (romacs-agent-log-toggle-thinking 'summary)
      (should (invisible-p first-tail))
      (should (invisible-p second-tail)))))

(ert-deftest romacs-agent-log-thinking-short-block-unfolded-and-streaming ()
  (romacs-agent-log-thinking-tests--with-chat
    (draw :type 'thinking :text "Short.")
    (draw :type 'delta :text "Done.")
    (draw :type 'message-end)
    (let* ((text (buffer-substring-no-properties (point-min) romacs-agent-log--end))
           (pos (1+ (string-search "Short." text))))
      (should-not (text-property-any (point-min) romacs-agent-log--end 'romacs-agent-log-thinking-tail t))
      (goto-char pos)
      (should-error (romacs-agent-log-open) :type 'user-error))
    ;; Streaming 1-char chunks folds once past cutoff and marks subsequent chunks as tail.
    (dolist (ch (split-string "Line one\nLine two continues" "" t))
      (draw :type 'thinking :text ch))
    (let* ((text (buffer-substring-no-properties (point-min) romacs-agent-log--end))
           (l1 (1+ (string-search "Line one" text)))
           (l2 (1+ (string-search "continues" text))))
      (should-not (invisible-p l1))
      (should (invisible-p l2)))))

(ert-deftest romacs-agent-log-thinking-subagent-batches-fold-as-one-block ()
  (romacs-agent-log-thinking-tests--with-chat
    (draw :type 'tool :state 'started :id "a1" :name "Agent"
          :input (romacs-mcp--object "description" "research"))
    (draw :type 'thinking :parent "a1" :text "Step one\n")
    (draw :type 'thinking :parent "a1" :text "Step two\n")
    (draw :type 'thinking :parent "a1" :text "Step three")
    (draw :type 'message-end :parent "a1")
    (draw :type 'delta :parent "a1" :text "Found it.\n")
    (draw :type 'tool :state 'completed :id "a1" :output "done")
    (let* ((text (buffer-substring-no-properties (point-min) romacs-agent-log--end))
           (s1 (1+ (string-search "Step one" text)))
           (s2 (1+ (string-search "Step two" text)))
           (s3 (1+ (string-search "Step three" text))))
      ;; Line 1 shows; lines 2 and 3 fold behind one contiguous tail.
      (should-not (invisible-p s1))
      (should (invisible-p s2))
      (should (invisible-p s3))
      ;; RET expands the entire subagent reasoning block at once.
      (goto-char s1)
      (romacs-agent-log-open)
      (should-not (invisible-p s2))
      (should-not (invisible-p s3))
      ;; RET again collapses it back.
      (romacs-agent-log-open)
      (should (invisible-p s2))
      (should (invisible-p s3)))))

(provide 'romacs-agent-log-thinking-tests)
;;; romacs-agent-log-thinking-tests.el ends here
