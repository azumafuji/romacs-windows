;;; romacs-compute-tests.el --- Independent evaluations  -*- lexical-binding: t; -*-

(require 'ert)
(require 'cl-lib)

(ert-deftest romacs-compute-closed-request ()
  (should (eq 'sent (romacs--eval-computation
                     '(let ((x 0)) (while (< x 300000) (setq x (1+ x))) x)
                     (lambda (_job) 'sent))))
  (should (= 300000 (romacs-compute-eval
                    '(let ((x 0)) (while (< x 300000) (setq x (1+ x))) x)))))

(ert-deftest romacs-compute-local-semantics ()
  (let ((local (lambda (form) (romacs--eval-computation form (lambda (_) 'sent)))))
    (should (= 42 (funcall local '(let ((n 0)) (while (< n 42) (setq n (1+ n))) n))))
    (should (= 2 (funcall local '(1+ 1))))
    (should-error (funcall local '(progn (while nil) (quote 7 8)))
                  :type 'wrong-number-of-arguments)
    (should (equal (buffer-name) (funcall local '(progn (while nil) (buffer-name)))))
    (should (equal 4 (funcall local '(let ((case-fold-search 4)) (while nil) case-fold-search))))
    (should (= 4 (funcall local '(progn (while nil) (length "abcd")))))))

(ert-deftest romacs-compute-does-not-repeat-a-failed-job ()
  (should-error (romacs--eval-computation '(let ((x 0)) (while (< x 300000) (setq x (1+ x))))
                                         (lambda (_job) (signal 'isolate-died nil)))
                :type 'isolate-died))

(ert-deftest romacs-compute-shared-budget-for-nested-loops ()
  (should (eq 'sent
              (romacs--eval-computation
               '(let ((i 0) (n 0))
                  (while (< i 700)
                    (let ((j 0))
                      (while (< j 700)
                        (setq j (1+ j) n (1+ n))))
                    (setq i (1+ i))) n)
               (lambda (_job) 'sent)))))

(ert-deftest romacs-compute-reject-whole-request-with-shared-state ()
  (let ((local (lambda (form) (romacs--eval-computation form (lambda (_) 'sent)))))
    (should (equal (buffer-name)
                   (funcall local '(let ((i 0) (name (buffer-name)))
                                     (while (< i 300000) (setq i (1+ i))) name))))
    (should (= 300000
               (funcall local '(let ((case-fold-search 0))
                                 (while (< case-fold-search 300000)
                                   (setq case-fold-search (1+ case-fold-search)))
                                 case-fold-search))))))

(ert-deftest romacs-compute-private-frozen-number ()
  (let ((value (romacs-compute-eval
                '(let ((i 0) (x 1))
                   (while (< i 300000) (setq i (1+ i)))
                   (while (< i 300100) (setq i (1+ i) x (* x 2))) x))))
    (should (= value (expt 2 100)))
    (should-not (frozen-p value))))

(ert-deftest romacs-compute-early-error-releases-probe ()
  (should-error (romacs--eval-computation
                 '(let ((x 0)) (while (< x 300000) (setq x (/ 1 x))))
                 (lambda (_) 'sent))
                :type 'arith-error)
  (should (eq 'sent
              (romacs--eval-computation
               '(let ((x 0)) (while (< x 300000) (setq x (1+ x))))
               (lambda (_) 'sent)))))

(ert-deftest romacs-compute-escape-before-submit-returns ()
  (let ((isolate-zygotes nil) (isolate-pool-size 1) submitted protected)
    (let ((worker (isolate-warm nil)))
      (unwind-protect
          (progn
            (while (> (isolate-pending worker) 0) (romacs--isolate-pump 0.05))
            (let ((taken (symbol-function 'romacs--isolate-taken)))
              (cl-letf (((symbol-function 'romacs--isolate-taken)
                         (lambda (owner)
                           (funcall taken owner)
                           (when (eq owner worker)
                             (setq submitted (cdar (aref owner 5)) protected inhibit-quit)
                             (signal 'quit nil)))))
                (should (eq 'quit
                            (condition-case nil
                                (romacs-compute-eval '(let ((i 0)) (while (< i 900000000) (setq i (1+ i))) i))
                              (quit 'quit))))))
            (should submitted)
            (should protected)
            (should (aref worker 6))
            (should (or (isolate-future-done-p submitted) (aref worker 7)))
            (should (equal '(ready) (isolate-await (isolate-spawn 'list 'ready) 10)))
            (should (isolate-future-done-p submitted)))
        (when (and worker (isolate-live-p worker)) (isolate-kill worker))))))

(ert-deftest romacs-compute-resubmit-checks-room ()
  ;; The single available place in the new worker is its preparation.
  (let ((isolate-zygotes nil) (isolate-pool-size 1) (isolate-queue-limit 1))
    (isolate-kill-all)
    (unwind-protect
        (let ((future (romacs--eval-computation
                       '(let ((i 0)) (while (< i 300000) (setq i (1+ i))) i)
                       (lambda (job) (romacs--isolate-future nil 0 job)))))
          (should (isolate-future-p future))
          (romacs--isolate-resubmit-or-fail future)
          (should-error (isolate-await future 5) :type 'isolate-queue-full))
      (isolate-kill-all))))

(ert-deftest romacs-compute-refuses-degraded-work-before-acquisition ()
  (let* ((isolate-boot 'world)
         (isolate-world nil)
         (romacs--isolate-world-refusal '("unavailable" ("store" . "key")))
         (isolate-refuse-degraded t)
         (isolate-process-limit 0)
         (form '(let ((i 0)) (while (< i 300000) (setq i (1+ i))) i))
         (future (romacs--eval-computation
                  form (lambda (job) (romacs--isolate-future nil 0 job))))
         (refusal (should-error (romacs-compute-eval form) :type 'isolate-degraded)))
    (should (equal (cdr refusal) (list (cons 'isolate-world-unavailable romacs--isolate-world-refusal))))
    (romacs--isolate-resubmit-or-fail future)
    (should (equal refusal (should-error (isolate-await future 0) :type 'isolate-degraded)))
    (should-not (isolate-future-isolate future))))

(ert-deftest romacs-compute-worker-loss ()
  (let ((isolate-zygotes nil) (isolate-pool-size 1))
    (isolate-kill-all)
    (unwind-protect
        (let ((future (romacs--eval-computation
                       '(let ((i 0)) (while (< i 900000000) (setq i (1+ i))) i)
                       (lambda (job)
                         (romacs--isolate-spawn-job nil nil nil
                                                    (romacs--isolate-future nil 0 job))))))
          (isolate-kill (isolate-future-isolate future))
          (should-error (isolate-await future 5) :type 'isolate-killed)
          (should (= 300000 (romacs-compute-eval
                             '(let ((x 0)) (while (< x 300000) (setq x (1+ x))) x)))))
      (isolate-kill-all))))

(provide 'romacs-compute-tests)
;;; romacs-compute-tests.el ends here
