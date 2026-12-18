;;; wdired-renames.el --- WDired's rename rounds and carried marks  -*- lexical-binding: t -*-

;; N marked files renamed at once: half to fresh names, half along an
;; ascending chain that waits a round.  Each rename once scanned the
;; renames still pending, and the carried marks were looked up and then
;; filtered with one `assoc-delete-all' per mark: both quadratic.
;; `dired-rename-file' moves a name in a table, so no disk or Dired
;; buffer takes part.
(scaling-probe wdired-renames :n 1000 :k 8
  :setup (let ((files (make-hash-table :test #'equal))
               (half (/ n 2))
               (renames nil))
           (require 'wdired)
           ;; Loaded first, or its load would replace the stub below.
           (require 'dired-aux)
           (dotimes (i n)
             (puthash (format "/scaling/f%d" i) t files))
           (dotimes (i n)
             (push (cons (format "/scaling/f%d" i)
                         (if (< i half) (format "/scaling/moved-%d" i)
                           (format "/scaling/f%d" (1+ i))))
                   renames))
           (list files (nreverse renames)
                 (mapcar (lambda (file) (cons file ?*)) (hash-table-keys files))))
  :body (pcase-let ((`(,files ,renames ,marks) it))
          (cl-letf (((symbol-function 'dired-rename-file)
                     (lambda (from to _ok) (remhash from files) (puthash to t files)))
                    ((symbol-function 'file-exists-p)
                     (lambda (file) (gethash file files)))
                    ((symbol-function 'message) #'ignore))
            (let* ((wdired-create-parent-directories nil)
                   (wdired-use-interactive-rename nil)
                   (carried (wdired--carried-marks t renames marks))
                   (result (wdired-do-renames renames))
                   (kept (wdired--renamed-marks (nconc carried marks) (cdr result))))
              (unless (and (eql (car result) 0) (= (length (cdr result)) n)
                           (= (length kept) (+ n (/ n 2) -1)))
                (error "Wrong renames: %S failed, %d marks kept"
                       (car result) (length kept)))))))
