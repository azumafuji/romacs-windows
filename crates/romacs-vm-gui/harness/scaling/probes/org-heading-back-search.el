;;; org-heading-back-search.el --- scaling probe  -*- lexical-binding: t -*-

;; Org heading-back searches (`org-before-first-heading-p',
;; `org-back-to-heading' and `org-back-to-heading-or-point-min') from the
;; end of an N-line section (prose and `#+begin_src' block) and an N-line
;; preamble (512 to 16384 at k 32, 20 reps).  Warm, the native Org index
;; resolves the enclosing heading in O(1) in section length: measured
;; residual slope 3.31-3.46 instructions per line of N; budget :slope 20
;; (~6x headroom for instruction jitter, vs ~51847 baseline).
(scaling-probe org-heading-back-search :n 512 :k 32 :slope 20
  :setup (progn
           (require 'org)
           (let ((prose (get-buffer-create " scaling-org-back-prose"))
                 (src (get-buffer-create " scaling-org-back-src"))
                 (pre (get-buffer-create " scaling-org-back-pre")))
             (with-current-buffer prose
               (erase-buffer)
               (insert "* Top Heading\n")
               (dotimes (i n)
                 (insert (format "Line %d of ordinary prose in a long section.\n" i)))
               (org-mode)
               (goto-char (point-max))
               (when (org-before-first-heading-p) (error "bad prose bfh"))
               (unless (= (org-back-to-heading nil) 1) (error "bad prose bth")))
             (with-current-buffer src
               (erase-buffer)
               (insert "* Code Heading\n#+begin_src emacs-lisp\n")
               (dotimes (i n)
                 (insert (format "(defun fn-%d (x) (+ x %d))\n" i i)))
               (insert "#+end_src\n")
               (org-mode)
               (goto-char (point-max))
               (forward-line -2)
               (unless (= (org-back-to-heading t) 1) (error "bad src bth")))
             (with-current-buffer pre
               (erase-buffer)
               (dotimes (i n)
                 (insert (format "Preamble line %d before the first heading.\n" i)))
               (let ((tail (point)))
                 (insert "* First Heading\n")
                 (org-mode)
                 (goto-char (1- tail))
                 (unless (org-before-first-heading-p) (error "bad pre bfh"))
                 (list prose src pre (1- tail))))))
  :body (pcase-let ((`(,prose ,src ,pre ,pre-pos) it))
          (dotimes (_ 20)
            (with-current-buffer prose
              (goto-char (point-max))
              (when (org-before-first-heading-p) (error "bad prose bfh"))
              (unless (= (org-back-to-heading nil) 1) (error "bad prose bth"))
              (goto-char (point-max))
              (unless (= (org-back-to-heading-or-point-min nil) 1) (error "bad prose pm")))
            (with-current-buffer src
              (goto-char (point-max))
              (forward-line -2)
              (unless (= (org-back-to-heading t) 1) (error "bad src bth")))
            (with-current-buffer pre
              (goto-char pre-pos)
              (unless (org-before-first-heading-p) (error "bad pre bfh"))))))
