;;; agent-chat-stream.el --- scaling probe  -*- lexical-binding: t -*-

;; Replay one Codex history delta, including its final newline.  Inserting
;; the body costs 8-9 instructions per added character across heap offsets.
;; Allow twice that plus rounding, well below a full regexp scan (~548).
(scaling-probe agent-chat-stream :n 16384 :k 4 :slope 20
  :setup (progn
           (require 'romacs-agent-log-blocks)
           (concat "Reply " (make-string n ?λ) "\n"))
  :body (with-temp-buffer
          (setq romacs-agent-log--end (copy-marker (point-min) t))
          (romacs-agent-log--stream '(:type delta :at 1) 'text it)))
