;;; file-visits.el --- scaling probe  -*- lexical-binding: t -*-

;; N buffers already visiting distinct files. A new local visit misses all
;; three keys. Also change one binding each round to reject stale indexes
;; and whole-list invalidation on a normal visit.
;; Fifty rounds clear the 1M instruction floor.  Five runs measured
;; -2.2 to 3 instructions per extra buffer.  Allow up to 0.4 per
;; round for hash probe variation.  A scan cost over 187,000.
(scaling-probe file-visits :n 500 :k 4 :slope 20
  :setup (let (target)
           (dotimes (i n)
             (let ((name (format "/tmp/scaling-file-%d" i)))
               (setq target (get-buffer-create name t))
               (with-current-buffer target
                 (setq buffer-file-name name buffer-file-truename name
                       buffer-file-number (list i 1)))))
           target)
  :body (with-current-buffer it
          (dotimes (i 50)
            (setq buffer-file-number (list (+ i 5000) 1))
            (when (or (get-file-buffer "/tmp/scaling-file-miss")
                      (get-truename-buffer "/tmp/scaling-file-miss")
                      (find-buffer 'buffer-file-number '(4001 1))
                      (not (eq it (find-buffer 'buffer-file-number
                                               (list (+ i 5000) 1)))))
              (error "Wrong visit")))))
