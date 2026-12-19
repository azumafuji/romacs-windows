;;; agent-request-disk.el --- delegation retries against saved sessions  -*- lexical-binding: t -*-

;; Grow unrelated loaded and saved sessions. Only a fixed number of fresh
;; requests and unloaded hits follow the initial worker scan. Three runs
;; measured under one instruction per added session in either direction.
;; Allow ~11k instructions per park for scheduling variation over the
;; 1,800-session increase. The old scan added ~96k per session.
(scaling-probe agent-request-disk :n 200 :k 10 :slope 100
  :setup (progn
           (scaling--agent)
           (dotimes (i n)
             (let* ((id (format "%08x-saved" i))
                    (dir (expand-file-name id (romacs-agent--state-root)))
                    (loaded (format "%08x-loaded" i)))
               (puthash loaded (romacs-agent--make :id loaded) romacs-agent--sessions)
               (make-directory dir t)
               (with-temp-file (expand-file-name "manifest.json" dir)
                 (insert (format "{\"options\":{\"parent\":\"lead\",\"clientRequestId\":\"%s\"}}" id)))))
           (romacs-agent-index-requested "lead" "initial"))
  :body (dotimes (i 8)
          (when (romacs-agent-requested "lead" (format "fresh-%d" i)) (error "False request hit"))
          (let ((id (format "%08x-saved" i)))
            (unless (equal id (romacs-agent-index-requested "lead" id)) (error "Lost %s" id)))))
