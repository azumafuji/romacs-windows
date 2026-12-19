;;; org-headlines-limit.el --- scaling probe  -*- lexical-binding: t -*-

;; Querying `romacs-org--headlines' with MAX-COUNT=1 and a headline
;; filter over an N-heading Org buffer stops collecting at the limit:
;; work grows O(log N), not O(N).
(scaling-probe org-headlines-limit :n 256 :k 16 :budget 0.5
  :setup (progn
           (require 'org)
           (with-current-buffer (get-buffer-create " scaling-org-headlines-limit")
             (erase-buffer)
             (dotimes (i n)
               (insert (format "* Heading %d :tag:\nBody.\n" i)))
             (org-mode)
             (let ((cfg (org-romacs-engine--config)))
               (romacs-org--headlines nil nil "^\\*+ " 1 'nodes cfg)
               (cons (current-buffer) cfg))))
  :body (with-current-buffer (car it)
          (let ((cfg (cdr it)))
            (dotimes (_ 200)
              (romacs-org--headlines nil nil "^\\*+ " 1 'nodes cfg)))))
