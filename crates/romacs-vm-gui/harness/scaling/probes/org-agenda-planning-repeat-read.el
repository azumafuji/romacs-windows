;;; org-agenda-planning-repeat-read.el --- sparse planning over a week -*- lexical-binding: t -*-

;; Four relevant headlines among dates interleaved before and after the
;; requested week.  Warm the structural index before counting agenda reads.
(defvar date)
(scaling-probe org-agenda-planning-repeat-read :n 500 :k 4 :budget 0.25
  :setup (progn
           (require 'org)
           (require 'org-agenda)
           (let ((buf (generate-new-buffer " *scaling-planning*")))
             (with-current-buffer buf
               (dotimes (j n)
                 (let ((stamp (cond ((zerop (mod j (/ n 4))) "<2035-06-05 Tue>")
                                    ((zerop (mod j 2)) "<2020-03-10 Tue>")
                                    (t "<2051-08-03 Thu>"))))
                   (cond ((= (mod j 5) 1)
                          (insert "* DONE History\nCLOSED: [2020-03-10 Tue]\n"))
                         ((= (mod j 5) 2)
                          (insert "* DONE Mixed\nCLOSED: [2020-03-10 Tue] DEADLINE: " stamp "\n"))
                         (t (insert "* TODO Task\nDEADLINE: " stamp " SCHEDULED: " stamp "\n")))))
               (org-mode)
               (setq-local buffer-file-name (expand-file-name "planning.org" temporary-file-directory))
               (org-element-at-point (point-min)))
             buf))
  :body (with-current-buffer it
          (let ((org-prefix-format-compiled '(nil ""))
                (case-fold-search nil)
                (count 0))
            (dotimes (j 7)
              (let ((date (list 6 (+ 2 j) 2035)))
                (cl-incf count (length (org-agenda-get-deadlines)))
                (cl-incf count (length (org-agenda-get-scheduled)))))
            (unless (and (= count 8) (zerop org-element--cache-size))
              (error "Expected eight planning entries and no Lisp cache, got %d and %d"
                     count org-element--cache-size))))
  :cleanup (when (buffer-live-p it)
             (with-current-buffer it (set-buffer-modified-p nil))
             (kill-buffer it)))
