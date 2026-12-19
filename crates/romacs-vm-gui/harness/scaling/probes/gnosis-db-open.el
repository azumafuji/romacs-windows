;;; gnosis-db-open.el --- scaling probe  -*- lexical-binding: t -*-

;; Opening a Gnosis collection of N reviewed themata, as the first Gnosis
;; command of a session does: the schema is checked from its catalogue,
;; never by reading every row.  Whole-file scans (`PRAGMA quick_check',
;; `PRAGMA foreign_key_check') belong to migrations, backups, restore and
;; `gnosis-db-verify'.  The setup's database keeps its journal in memory
;; and never syncs, as `gnosis-drift' explains.
(scaling-probe gnosis-db-open :n 2000 :slope 200
  :setup (progn
           (require 'gnosis)
           (setq gnosis-dir (file-name-as-directory (make-temp-file "scaling-gnosis-" t))
                 gnosis-db nil)
           (let ((db (gnosis--ensure-db)))
             (sqlite-execute db "PRAGMA journal_mode = MEMORY")
             (sqlite-execute db "PRAGMA synchronous = OFF")
             (dotimes (i n)
               (let ((id (1+ i)))
                 (gnosis-sqlite-execute
                  db "INSERT INTO themata (id, type, keimenon, hypothesis, answer, source_guid)
                      VALUES (?, 'basic', 'Q', ?, ?, NULL)" (list id '("") '("A")))
                 (gnosis-sqlite-execute db "INSERT INTO scheduler_baseline VALUES (?, 20260801, 0, 0)"
                                        (list id))
                 (gnosis-sqlite-execute
                  db "INSERT INTO scheduler_state VALUES (?, 1, NULL, NULL, NULL, NULL, 20260801, 0, 0, 0)"
                  (list id)))))
           ;; Warm the open's code so the body counts only its work.
           (gnosis-sqlite-close gnosis-db)
           (setq gnosis-db nil)
           (gnosis-sqlite-close (gnosis-db--open gnosis-dir))
           gnosis-dir)
  :body (setq gnosis-db (gnosis-db--open it))
  :cleanup (progn (gnosis-sqlite-close gnosis-db)
                  (setq gnosis-db nil)
                  (delete-directory it t)))
