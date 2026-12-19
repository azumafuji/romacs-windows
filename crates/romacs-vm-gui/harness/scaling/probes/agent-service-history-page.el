;;; agent-service-history-page.el --- scaling probe  -*- lexical-binding: t -*-

;; A session with N turns (2,048 vs 16,384) in both its native Claude transcript
;; (512 bytes/turn: 1 MiB vs 8 MiB, well above two 256 KiB read windows) and
;; `romacs.jsonl' (fixed 128-byte `sent' + 128-byte `answer' lines per turn:
;; 512 KiB vs 4 MiB, well above the 64 KiB chunk window).  Service history serves
;; a cold tail page, an earlier page (`upto < 0'), and an empty delta poll
;; (`after == upto').  Both sizes must scan the exact same byte count across
;; transcript + `romacs.jsonl' (:bytes t) and stay flat in N.
(scaling-probe agent-service-history-page :n 2048 :k 8 :slope 200 :bytes t
  :setup (let* ((dir (make-temp-file "scaling-svc-hist-" t))
                (log (expand-file-name "native.jsonl" dir))
                (rlog (expand-file-name "romacs.jsonl" dir))
                (pad-to (lambda (width head tail-s)
                          (concat head (make-string (max 0 (- width (length head) (length tail-s))) ?a) tail-s)))
                (log-lines nil)
                (rlog-lines nil))
           (scaling--agent)
           (require 'romacs-agent-service)
           (require 'romacs-agent-service-history)
           (dotimes (i n)
             (let ((idx (1+ i))
                   (prev (if (= i 0) "null" (format "\"a%d\"" i))))
               (push (funcall pad-to 256
                              (format "{\"type\":\"user\",\"uuid\":\"u%d\",\"parentUuid\":%s,\"message\":{\"role\":\"user\",\"content\":\""
                                      idx prev)
                              "\"}}\n")
                     log-lines)
               (push (funcall pad-to 256
                              (format "{\"type\":\"assistant\",\"uuid\":\"a%d\",\"parentUuid\":\"u%d\",\"message\":{\"id\":\"m%d\",\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\""
                                      idx idx idx)
                              "\"}]}}\n")
                     log-lines)
               (push (funcall pad-to 128
                              (format "{\"type\":\"sent\",\"request\":%d,\"uuid\":\"u%d\",\"pad\":\""
                                      idx idx)
                              "\"}\n")
                     rlog-lines)
               (push (funcall pad-to 128
                              (format "{\"type\":\"answer\",\"turnUuid\":\"u%d\",\"request\":\"p%d\",\"by\":\"user\",\"decision\":\"deny\",\"reason\":\""
                                      idx idx)
                              "\"}\n")
                     rlog-lines)))
           (let ((coding-system-for-write 'no-conversion))
             (write-region (apply #'concat (nreverse log-lines)) nil log nil 'silent)
             (write-region (apply #'concat (nreverse rlog-lines)) nil rlog nil 'silent))
           (let ((session (romacs-agent--make :id "scaling-svc-hist" :dir dir :harness 'claude
                                              :provider "claude" :cwd dir))
                 (ops (list :unit-budget 1000000
                            :live-peer-p (lambda (_) t)
                            :epoch (lambda (_) 1)
                            :adapter (lambda (_) "claude")
                            :bounded (lambda (evs _s) (romacs-agent-service--bounded evs))
                            :token (lambda (_r _st) "tok"))))
             (list :dir dir :log log :session session :ops ops)))
  :body (let ((fill (symbol-function 'romacs--harness-log-fill))
              (lookup (symbol-function 'romacs--agent-romacs-lookup))
              (session (plist-get it :session))
              (ops (plist-get it :ops))
              (log (plist-get it :log))
              (romacs-agent-history-page '(6 262144 4194304))
              (fetches 0))
          (cl-letf (((symbol-function 'romacs--harness-log-fill)
                     (lambda (&rest args)
                       (let ((page (apply fill args)))
                         (scaling-bytes-add (plist-get page :scanned))
                         page)))
                    ((symbol-function 'romacs--agent-romacs-lookup)
                     (lambda (&rest args)
                       (let ((found (apply lookup args)))
                         (when found (scaling-bytes-add (plist-get found :scanned)))
                         found)))
                    ((symbol-function 'romacs-agent--live-host-p) (lambda (_) t))
                    ((symbol-function 'romacs-agent--ring-host-p) (lambda (_) t))
                    ((symbol-function 'romacs-agent--fetch-ring)
                     (lambda (_s &optional query)
                       (setq fetches (1+ fetches))
                       (list :meta (romacs-mcp--object "ring" t "seq" 100 "firstSeq" 90
                                                       "logPath" log
                                                       "logEnd" (file-attribute-size (file-attributes log)))
                             :records nil)))
                    ((symbol-function 'romacs-agent-history-segment-plan)
                     (lambda (_s &optional _live)
                       (list (list :kind 'paged :harness 'claude :paths (list log))))))
            (let* ((tail (romacs-agent-service-history-read nil ops session 100 nil 3 20000))
                   (from (gethash "from" tail))
                   (earlier (and (integerp from)
                                 (romacs-agent-service-history-read nil ops session (1- from) nil 3 20000)))
                   (fetches-before-empty fetches)
                   (empty (romacs-agent-service-history-read nil ops session 100 100 3 20000)))
              (unless (and (integerp from) earlier (> (length (gethash "units" earlier)) 0)
                           (= fetches fetches-before-empty)
                           (equal (gethash "units" empty) []))
                (error "Unexpected service history paging result")))))
  :cleanup (when-let* ((dir (plist-get it :dir)))
             (when (file-exists-p dir) (delete-directory dir t))))
