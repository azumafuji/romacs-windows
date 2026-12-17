;;; keymap-sparse-symbol-lookup.el --- Sparse map misses and tail hits -*- lexical-binding: t -*-

;; One warm-up miss builds the run. Fixed work thereafter for both queries.
(scaling-probe keymap-sparse-symbol-lookup :n 500 :k 8 :budget 0.25
  :setup (let ((map (list 'keymap (cons 'target 'ignore))))
           (dotimes (i n)
             (setcdr map (cons (cons (intern (format "km-%d" i)) 'ignore) (cdr map))))
           (lookup-key map [missing])
           map)
  :body (dotimes (_ 500)
          (when (lookup-key it [missing]) (error "Spurious binding"))
          (unless (eq (lookup-key it [target]) 'ignore) (error "Lost binding"))))
