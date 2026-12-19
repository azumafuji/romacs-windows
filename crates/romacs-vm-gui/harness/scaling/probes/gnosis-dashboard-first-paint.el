;;; gnosis-dashboard-first-paint.el --- scaling probe  -*- lexical-binding: t -*-

;; Opening the dashboard's view of every thema of a collection of N
;; (`gnosis-dashboard-view-all-themata'), up to its first paint: the IDs
;; read in one indexed query, the first chunk's rows read, made and
;; printed.  The rest stream in from timers the body leaves queued, so
;; the paint costs one chunk however many themata there are.  Only the
;; ID list grows with N, about 4k instructions a thema; building every
;; row first cost some 200k (romacs#105).  The setup's database keeps
;; its journal in memory and never syncs, as `gnosis-drift' explains.
(scaling-probe gnosis-dashboard-first-paint :n 500 :k 10 :slope 5000
  :setup (progn
           (require 'gnosis-dashboard)
           (setq gnosis-dir (file-name-as-directory (make-temp-file "scaling-gnosis-" t))
                 gnosis-db nil)
           (let ((db (gnosis--ensure-db)))
             (sqlite-execute db "PRAGMA journal_mode = MEMORY")
             (sqlite-execute db "PRAGMA synchronous = OFF")
             (dotimes (i n)
               (let ((id (1+ i)))
                 (gnosis-sqlite-execute
                  db "INSERT INTO themata (id, type, keimenon, hypothesis, answer, source_guid)
                      VALUES (?, 'basic', ?, ?, ?, NULL)"
                  (list id (format "Question %d about [[id:n%d][a node]]" id id) '("") '("An answer")))
                 (gnosis-sqlite-execute db "INSERT INTO thema_tag VALUES (?, 'probe')" (list id))
                 (gnosis-sqlite-execute db "INSERT INTO scheduler_baseline VALUES (?, 20260801, 0, 0)"
                                        (list id))
                 (gnosis-sqlite-execute
                  db "INSERT INTO scheduler_state VALUES (?, 1, NULL, NULL, NULL, NULL, 20260801, 0, 0, 0)"
                  (list id)))))
           ;; Warm the view's code so the body counts only its work.
           (let ((gnosis-dashboard-render-chunk-size 1))
             (gnosis-dashboard-view-all-themata))
           gnosis-dir)
  :body (gnosis-dashboard-view-all-themata)
  :cleanup (progn (when-let* ((buffer (get-buffer gnosis-dashboard-buffer-name)))
                    (kill-buffer buffer))
                  (gnosis-sqlite-close gnosis-db)
                  (setq gnosis-db nil)
                  (delete-directory it t)))
