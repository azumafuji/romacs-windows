;;; gnosis-library.el --- scaling probe  -*- lexical-binding: t -*-

(scaling-probe gnosis-library :n 100
  :setup (progn
           (require 'gnosis-library-index)
           (setq gnosis-dir (file-name-as-directory (make-temp-file "scaling-gnosis-" t))
                 gnosis-nodes-dir gnosis-dir gnosis-library-index-directory gnosis-dir
                 gnosis-db nil)
           (let ((db (gnosis--ensure-db))
                 (cache (sqlite-open (gnosis-library--index-file)))
                 ids)
             (unwind-protect
                 (progn
                   (sqlite-execute cache "CREATE TEMP TABLE extracted(page,label,body)")
                   (sqlite-execute cache "INSERT INTO extracted VALUES(1,NULL,'recall practice')")
                   (sqlite-execute db "BEGIN")
                   (sqlite-execute cache "BEGIN")
                   (dotimes (i n)
                     (let* ((id (format "book%d" i))
                            (file (expand-file-name (concat id ".org") gnosis-dir)))
                       (write-region (gnosis-library--node-text id file (list :title id))
                                     nil file nil 'silent)
                       (gnosis-nodes--insert-file-data
                        'nodes file 0 (list (list :id id :title id :level 0 :tags '("library")) nil id))
                       (gnosis-library--publish cache id (gnosis-library--stamp file))
                       (push id ids)))
                   (sqlite-execute cache "COMMIT")
                   (sqlite-execute db "COMMIT")
                   (unless (= 10 (length (gnosis-library-search "recall" ids 10)))
                     (error "Library probe missed hits"))
                   ids)
               (sqlite-close cache))))
  :body (gnosis-library-search "recall" it 10)
  :cleanup (progn
             (gnosis-sqlite-close gnosis-db)
             (setq gnosis-db nil)
             (delete-directory gnosis-dir t)))
