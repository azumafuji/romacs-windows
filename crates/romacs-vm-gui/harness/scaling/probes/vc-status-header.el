;;; vc-status-header.el --- Redisplay with a stable status snapshot  -*- lexical-binding: t -*-

(scaling-probe vc-status-header :n 256 :k 8 :budget 0.25
  :setup (progn
           (require 'vc-status)
           (with-current-buffer (get-buffer-create " scaling-vc-status")
             (setq-local vc-change--change (vc-change--make :root default-directory))
             (let (files)
               (dotimes (i n)
                 (push (list :file (number-to-string i) :section 'staged) files))
               (setq-local vc-status--data (list :branch "main" :files files)))
             (vc-status--header-line)
             (current-buffer)))
  :body (with-current-buffer it
          (dotimes (_ 64) (vc-status--header-line))))
