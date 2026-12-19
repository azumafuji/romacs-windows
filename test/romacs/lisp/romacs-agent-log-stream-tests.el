;;; romacs-agent-log-stream-tests.el --- Streamed text in an agent's chat -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>
(require 'ert)
(require 'romacs-agent-log-blocks)

(ert-deftest romacs-agent-log-stream-closing-a-pending-table ()
  "Only a retained reply draws its final table.  Both release the stream."
  (dolist (discard '(nil discard))
    (with-temp-buffer
      (setq romacs-agent-log--end (copy-marker (point-min) t))
      (let ((text "| Name |\n|---|\n| **one** |"))
        (romacs-agent-log--stream-root 'text text)
        (let ((stream (romacs-agent-log--reply-stream)))
          (should (memq #'romacs-agent-log-faces--before-redisplay pre-redisplay-functions))
          (romacs-agent-log--close-stream discard)
          (should-not (memq #'romacs-agent-log-faces--before-redisplay pre-redisplay-functions))
          (should-not romacs-agent-log--stream)
          (should-not (marker-buffer (romacs-agent-log-stream-start stream)))
          (should-not (marker-buffer (romacs-agent-log-stream-at stream))))
        (should-not (text-property-not-all (point-min) (point-max) 'read-only t))
        (if discard
            (progn
              (should-not (text-property-not-all (point-min) (point-max) 'face nil))
              (should (equal (buffer-string) (concat text "\n"))))
          (should (get-text-property (point-min) 'romacs-agent-log-table))
          (should (equal (romacs-agent-log--undecorated (buffer-string)) (concat text "\n"))))))))

(ert-deftest romacs-agent-log-stream-splits-off-line-breaks ()
  (should (equal (romacs-agent-log--stream-split "\n\nab\n\ncd\n") '(2 "ab\n\ncd" 1)))
  (should (equal (romacs-agent-log--stream-split "ab") '(0 "ab" 0)))
  (should (equal (romacs-agent-log--stream-split "\n\n\n") '(3 "" 0)))
  (should (equal (romacs-agent-log--stream-split "") '(0 "" 0))))

(ert-deftest romacs-agent-log-stream-cuts-whole-lines ()
  (should (equal (romacs-agent-log--whole-lines "a\nb\nc") '("a\nb" . "c")))
  (should (equal (romacs-agent-log--whole-lines "a\n") '("a" . "")))
  (should (equal (romacs-agent-log--whole-lines "abc") '(nil . "abc"))))

(ert-deftest romacs-agent-log-stream-marks-thinking-paragraphs ()
  (let ((marked (romacs-agent-log--thinking-marks "one\n\ntwo\nmore" t)))
    (should (equal marked "💭 one\n\n💭 two\n   more"))
    (should (eq (get-text-property 0 'face marked) 'romacs-agent-log-thinking))
    (should (eq (get-text-property (1- (length marked)) 'face marked) 'romacs-agent-log-thinking)))
  (should (equal (romacs-agent-log--thinking-marks "on" nil) "on")))

(ert-deftest romacs-agent-log-stream-chunk-parts-paragraphs-once ()
  ;; A first text starts the entry, with no line breaks before it.  Text
  ;; keeps its breaks: the transcript parts its paragraphs outside code.
  (let ((chunk (romacs-agent-log--stream-chunk 'text t 3 "a\n\n\n\nb")))
    (should (equal chunk "a\n\n\n\nb"))
    (should (eq (get-text-property 0 'romacs-agent-log-entry chunk) 'text)))
  (should (equal (romacs-agent-log--stream-chunk 'text nil 5 "c") "\n\n\n\n\nc"))
  (should (equal (romacs-agent-log--stream-chunk 'text nil 1 "c") "\nc"))
  (should-not (get-text-property 0 'romacs-agent-log-entry (romacs-agent-log--stream-chunk 'text nil 0 "c")))
  ;; Thinking opens each paragraph with its mark; a line run on hangs
  ;; under its words, as wide as the mark.
  (should (equal (romacs-agent-log--stream-chunk 'thinking t 2 "x") "💭 x"))
  (should (equal (romacs-agent-log--stream-chunk 'thinking nil 2 "y") "\n\n💭 y"))
  (should (equal (romacs-agent-log--stream-chunk 'thinking nil 1 "y") "\n   y"))
  (should-not (get-text-property 0 'face (romacs-agent-log--stream-chunk 'thinking nil 2 "y")))
  (should (equal (romacs-agent-log--stream-chunk 'thinking nil 5 "a\n\n\n\nb") "\n\n💭 a\n\n💭 b")))

(defun romacs-agent-log-stream-tests--cut (text sizes)
  "TEXT in pieces of SIZES, cycled."
  (let ((at 0) (k 0) pieces)
    (while (< at (length text))
      (let ((to (min (length text) (+ at (nth (% k (length sizes)) sizes)))))
        (push (substring text at to) pieces)
        (setq at to k (1+ k))))
    (nreverse pieces)))

(ert-deftest romacs-agent-log-stream-keeps-fenced-blank-lines ()
  "Fenced code keeps its blank lines, as written and copied, however the
reply streams; its prose still parts paragraphs by one blank line."
  (let ((reply (concat "Before.\n\n\n\nHere:\n\n```python\nimport os\n\n\ndef f():\n\n\n\n    return 1\n```\n\n\n"
                       "After.\n\n~~~\nx\n\n\ny\n~~~\n\n\n1. Step:\n\n   ```sh\n   a\n\n\n   b\n\n\n   c\n   ```\n"))
        (code '("import os\n\n\ndef f():\n\n\n\n    return 1\n" "x\n\n\ny\n" "a\n\n\nb\n\n\nc\n")))
    ;; Whole, a character at a time, and cut inside fences and their
    ;; marks; faced as it streams, as before a redisplay, or not.
    (dolist (sizes '((1000) (1) (2 5 1 3) (7 faced)))
      (with-temp-buffer
        (setq romacs-agent-log--end (copy-marker (point-min) t))
        (dolist (piece (romacs-agent-log-stream-tests--cut reply (seq-filter #'numberp sizes)))
          (romacs-agent-log--stream-root 'text piece)
          (when (memq 'faced sizes) (romacs-agent-log-faces--batch (current-buffer))))
        (romacs-agent-log--close-stream)
        (let ((text (buffer-substring-no-properties (point-min) (point-max))))
          (should (string-prefix-p "Before.\n\nHere:\n\n```python\n" text))
          (should (string-search "```\n\nAfter.\n\n~~~\n" text))
          (should (string-search "~~~\n\n1. Step:" text)))
        (should (equal (mapcar (lambda (needle)
                                 (goto-char (point-min))
                                 (search-forward needle)
                                 (romacs-markdown-code-text (romacs-markdown-code-at (point) (point-min) (point-max))))
                               '("import" "x\n" "   a"))
                       code))))))

(defun romacs-agent-log-stream-tests--parsed-chars (n)
  "Count characters parsed while streaming N chunks inside a fence."
  (with-temp-buffer
    (setq romacs-agent-log--end (copy-marker (point-min) t))
    (let ((parse (symbol-function 'romacs-markdown-blocks))
          (chars 0)
          (opening "```python\nx = 1")
          (chunk "\n\n\nprint(~x)  # `x`"))
      (cl-letf (((symbol-function 'romacs-markdown-blocks)
                 (lambda (beg end)
                   (cl-incf chars (- end beg))
                   (funcall parse beg end))))
        (romacs-agent-log--stream-root 'text opening)
        (dotimes (_ n) (romacs-agent-log--stream-root 'text chunk)))
      (should (equal (buffer-string) (concat opening (apply #'concat (make-list n chunk)) "\n")))
      chars)))

(ert-deftest romacs-agent-log-stream-isolated-marks-in-code ()
  "Isolated marks in code do not make every paragraph reparse the reply."
  (let ((small (romacs-agent-log-stream-tests--parsed-chars 16))
        (large (romacs-agent-log-stream-tests--parsed-chars 32)))
    (should (<= large (* 2 small)))))

(ert-deftest romacs-agent-log-stream-unfinished-fence-info ()
  "A backtick in the info string can still invalidate an opening fence."
  (with-temp-buffer
    (setq romacs-agent-log--end (copy-marker (point-min) t))
    (dolist (piece '("Before.\n\n\n```lang" "`" "\n\n\nAfter."))
      (romacs-agent-log--stream-root 'text piece))
    (should (equal (buffer-string) "Before.\n\n```lang`\n\nAfter.\n"))))

(ert-deftest romacs-agent-log-stream-parts-prose-after-a-list-fence ()
  "Prose that ends a list, and the fence left open in it, parts its
paragraphs again, however the reply streams."
  (dolist (sizes '((1000) (1) (3 1 4)))
    (with-temp-buffer
      (setq romacs-agent-log--end (copy-marker (point-min) t))
      (dolist (piece (romacs-agent-log-stream-tests--cut "1. Step:\n\n   ```\n   a\n\n\n   b\nEnd.\n\n\n\nMore." sizes))
        (romacs-agent-log--stream-root 'text piece))
      (romacs-agent-log--close-stream)
      (should (string-suffix-p "End.\n\nMore.\n" (buffer-substring-no-properties (point-min) (point-max)))))))

(ert-deftest romacs-agent-log-stream-keeps-a-longer-fence-whole ()
  "A shorter fence's line inside a longer fence is its code: the code
after it keeps its blank lines, however the reply streams, the text
before a run ending on that line or not; blocks and the prose between
keep theirs as before."
  (let ((reply (concat "Two:\n\n\n\n````md\nintro\n\n\n```\ninner\n\n\n```\n\n\nouter\n````\n\n\n"
                       "Mid.\n\n\n\n```\np\n\n\nq\n```\n\n\nEnd."))
        (code '("intro\n\n\n```\ninner\n\n\n```\n\n\nouter\n" "p\n\n\nq\n")))
    (dolist (pieces (list (list reply)
                          ;; Its last line read as code, the next with none of a fence's marks.
                          (let* ((cut (+ (string-search "```\n\n\nouter" reply) 3))
                                 (next (+ cut (length "\n\n\nouter\n"))))
                            (list (substring reply 0 cut) (substring reply cut next) (substring reply next)))
                          (romacs-agent-log-stream-tests--cut reply '(1))
                          (romacs-agent-log-stream-tests--cut reply '(3 1 4 1 5))))
      (with-temp-buffer
        (setq romacs-agent-log--end (copy-marker (point-min) t))
        (dolist (piece pieces) (romacs-agent-log--stream-root 'text piece))
        (romacs-agent-log--close-stream)
        (let ((text (buffer-substring-no-properties (point-min) (point-max))))
          (should (string-prefix-p "Two:\n\n````md\n" text))
          (should (string-search "````\n\nMid.\n\n```\n" text))
          (should (string-suffix-p "```\n\nEnd.\n" text)))
        (should (equal (mapcar (lambda (needle)
                                 (goto-char (point-min))
                                 (search-forward needle)
                                 (romacs-markdown-code-text (romacs-markdown-code-at (point) (point-min) (point-max))))
                               '("intro" "\np\n"))
                       code))))))

(provide 'romacs-agent-log-stream-tests)
;;; romacs-agent-log-stream-tests.el ends here
