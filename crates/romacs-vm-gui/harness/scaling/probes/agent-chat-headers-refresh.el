;;; agent-chat-headers-refresh.el --- scaling probe  -*- lexical-binding: t -*-

;; Refreshing chat headers and live activity among N ordinary buffers:
;; visits visible chats and tracked active buried chats only, never
;; scanning `buffer-list'.  Constant in N.
;; Measured 103 instructions per buffer including incidental VM variation.
(scaling-probe agent-chat-headers-refresh :n 500 :k 4 :slope 200
  :setup (progn
           (scaling--agent)
           (require 'romacs-agent-log)
           (let* ((vis (romacs-agent--make :id "scaling-hdr-vis" :harness 'claude :provider "claude"
                                           :state 'idle :dir temporary-file-directory))
                  (buried (romacs-agent--make :id "scaling-hdr-buried" :harness 'claude :provider "claude"
                                              :state 'running :dir temporary-file-directory
                                              :tools (make-hash-table :test #'equal)
                                              :streamed (make-hash-table :test #'equal)))
                  (b-vis (romacs-agent-log-chat vis t))
                  (b-buried (romacs-agent-log-chat buried t)))
             (romacs-agent-ui-track-workers
              buried '(:type task :id "sub" :task "sub" :state started :subagent t :background t :title "Work"))
             (romacs-agent-ui--summarize-children buried)
             (with-current-buffer b-buried
               (romacs-agent-log--activity-refresh))
             (dotimes (i n)
               (get-buffer-create (format "scaling-hdr-other-%d" i)))
             (switch-to-buffer b-vis)
             (list b-vis b-buried)))
  :body (dotimes (_ 200)
          (romacs-agent-log--headers-refresh)))
