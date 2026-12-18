;;; romacs-fontify-index-tests.el --- Block, run, and hole index tests -*- lexical-binding: t; -*-

(require 'ert)
(require 'cl-lib)
(require 'romacs-fontify)

(defun romacs-fontify-idx-tests--setup-buf (size)
  "Create an Emacs Lisp test buffer with SIZE characters and Font Lock setup."
  (let ((buf (generate-new-buffer "rf-idx-test")))
    (with-current-buffer buf
      (insert (make-string size ?\n))
      (let ((emacs-lisp-mode-hook (remq #'ert--activate-font-lock-keywords emacs-lisp-mode-hook)))
        (emacs-lisp-mode))
      (let ((noninteractive nil)) (font-lock-mode 1))
      (font-lock-set-defaults))
    buf))

(defun romacs-fontify-idx-tests--make-holes (count)
  "Build flat stride-2 hole vector of COUNT alternating 1-char holes."
  (let ((vec (make-vector (* 2 count) 0)) (k 0))
    (while (< k count)
      (let ((p (+ 1 (* 2 k))))
        (aset vec (* 2 k) p)
        (aset vec (1+ (* 2 k)) (1+ p)))
      (setq k (1+ k)))
    vec))

(defun romacs-fontify-idx-tests--make-runs (count)
  "Build flat stride-3 run vector of COUNT alternating 1-char runs."
  (let ((vec (make-vector (* 3 count) 0)) (k 0))
    (while (< k count)
      (let ((p (+ 1 (* 2 k))))
        (aset vec (* 3 k) p)
        (aset vec (1+ (* 3 k)) (1+ p))
        (aset vec (+ (* 3 k) 2) 0))
      (setq k (1+ k)))
    vec))

(ert-deftest romacs-fontify-index-pack-holes-and-job-emit ()
  (should-not (romacs-fontify--pack-holes nil))
  (should-not (romacs-fontify--pack-holes []))
  (let ((vec [10 20 30 40]))
    (should (eq (romacs-fontify--pack-holes vec) vec)))
  (should (equal (romacs-fontify--pack-holes '((10 . 20) (20 . 30) (40 . 45)))
                 [10 20 20 30 40 45]))
  ;; Emit a real block with plain runs and two adjacent non-shippable holes.
  (let ((buf (romacs-fontify-idx-tests--setup-buf 128))
        (emitted nil))
    (unwind-protect
        (with-current-buffer buf
          (let ((romacs-fontify-isolate-size 1)
                (emit (eval romacs-fontify--job-emit t))
                (shippable (eval romacs-fontify--job-shippable t))
                (top-info (lambda (&rest _) nil)))
            ;; Block with no holes emits nil for holes.
            (with-silent-modifications
              (put-text-property 1 10 'face 'font-lock-keyword-face))
            (cl-letf (((symbol-function 'isolate-send) (lambda (_dest msg) (setq emitted msg))))
              (funcall emit 1 "fp" (point-max) romacs-fontify--block shippable top-info 0))
            (should-not (nth 7 emitted))
            (should (equal (nth 6 emitted) [1 10 0]))
            ;; Add two adjacent non-shippable intervals and a trailing run.
            (with-silent-modifications
              (put-text-property 10 20 'help-echo (lambda (&rest _) "h1"))
              (put-text-property 20 30 'help-echo (lambda (&rest _) "h2"))
              (put-text-property 35 45 'face 'font-lock-string-face))
            (cl-letf (((symbol-function 'isolate-send) (lambda (_dest msg) (setq emitted msg))))
              (funcall emit 1 "fp" (point-max) romacs-fontify--block shippable top-info 0))
            ;; Adjacent holes preserve their exact separate boundaries in flat vector form.
            (should (equal (nth 7 emitted) [10 20 20 30]))
            ;; --receive / --keep stores flat vector for both vector and legacy list messages.
            (let* ((snap (buffer-snapshot))
                   (state (romacs-fontify--new-state 1 snap nil))
                   (fp (aref state 3)))
              (setq romacs-fontify--state state)
              (puthash 1 buf romacs-fontify--jobs)
              (setf (nth 2 emitted) fp)
              (romacs-fontify--receive nil emitted)
              (let ((blk (aref (aref state 4) 0)))
                (should (equal (nth 2 blk) [10 20 20 30]))
                (should (equal (romacs-fontify--block-run-at blk 19) '(hole . 10)))
                (should (equal (romacs-fontify--block-run-at blk 20) '(hole . 20))))
              ;; Legacy cons-list wire message is normalized by --keep into flat vector.
              (romacs-fontify--receive
               nil (list 'romacs-fontify 1 fp 1 (point-max)
                         (vector '(face bold)) (vector 1 5 0) '((10 . 20) (20 . 30)) nil))
              (should (equal (nth 2 (aref (aref state 4) 0)) [10 20 20 30])))))
      (with-current-buffer buf (romacs-fontify--drop))
      (kill-buffer buf))))

(ert-deftest romacs-fontify-index-keymap-emits-hole ()
  (let ((buf (romacs-fontify-idx-tests--setup-buf 64))
        (emitted nil))
    (unwind-protect
        (with-current-buffer buf
          (let ((emit (eval romacs-fontify--job-emit t))
                (shippable (eval romacs-fontify--job-shippable t))
                (top-info (lambda (&rest _) nil)))
            (with-silent-modifications
              (put-text-property 10 20 'keymap (make-sparse-keymap)))
            (cl-letf (((symbol-function 'isolate-send) (lambda (_dest msg) (setq emitted msg))))
              (funcall emit 1 "fp" (point-max) romacs-fontify--block shippable top-info 0))
            (should (equal (nth 7 emitted) [10 20]))))
      (kill-buffer buf))))

(ert-deftest romacs-fontify-index-hole-boundaries-and-legacy-list ()
  (let ((buf (romacs-fontify-idx-tests--setup-buf 200)))
    (unwind-protect
        (with-current-buffer buf
          (let* ((romacs-fontify-isolate-size 1)
                 (snap (buffer-snapshot))
                 (state (romacs-fontify--new-state 1 snap nil))
                 (plists (vector '(face font-lock-keyword-face) '(face font-lock-string-face)))
                 (runs [1 10 0 10 20 1 30 40 0 50 60 1]))
            (setq romacs-fontify--state state)
            ;; Verify identical behavior for both canonical flat vector and legacy cons list.
            (dolist (holes (list [10 20 20 30 40 41] '((10 . 20) (20 . 30) (40 . 41))))
              (let ((blk (list plists runs holes '(face) nil)))
                (aset (aref state 4) 0 blk)
                ;; Point membership in --block-run-at (hole wins over overlapping run [10,20)).
                (should (equal (romacs-fontify--block-run-at blk 9) '(1 10 (face font-lock-keyword-face))))
                (should (equal (romacs-fontify--block-run-at blk 10) '(hole . 10)))
                (should (equal (romacs-fontify--block-run-at blk 19) '(hole . 10)))
                (should (equal (romacs-fontify--block-run-at blk 20) '(hole . 20)))
                (should (equal (romacs-fontify--block-run-at blk 29) '(hole . 20)))
                (should (equal (romacs-fontify--block-run-at blk 30) '(30 40 (face font-lock-keyword-face))))
                (should (equal (romacs-fontify--block-run-at blk 39) '(30 40 (face font-lock-keyword-face))))
                (should (equal (romacs-fontify--block-run-at blk 40) '(hole . 40)))
                (should-not (romacs-fontify--block-run-at blk 41))
                (should (equal (romacs-fontify--block-run-at blk 50) '(50 60 (face font-lock-string-face))))
                (should-not (romacs-fontify--block-run-at blk 60))
                ;; Half-open range overlap in --covering.
                (should (romacs-fontify--covering 1 10))
                (should-not (romacs-fontify--covering 1 11))
                (should-not (romacs-fontify--covering 10 20))
                (should-not (romacs-fontify--covering 12 18))
                (should-not (romacs-fontify--covering 15 25))
                (should-not (romacs-fontify--covering 5 35))
                (should-not (romacs-fontify--covering 29 35))
                (should (romacs-fontify--covering 30 40))
                (should-not (romacs-fontify--covering 30 41))
                (should-not (romacs-fontify--covering 40 41))
                (should (romacs-fontify--covering 41 60))))))
      (with-current-buffer buf (romacs-fontify--drop))
      (kill-buffer buf))))

(ert-deftest romacs-fontify-index-backward-walk-across-holes ()
  (let* ((block romacs-fontify--block)
         (buf (romacs-fontify-idx-tests--setup-buf (* 3 block))))
    (unwind-protect
        (with-current-buffer buf
          (let* ((romacs-fontify-isolate-size 1)
                 (snap (buffer-snapshot))
                 (state (romacs-fontify--new-state 1 snap nil))
                 (blocks (aref state 4)))
            ;; Block 1 ends with two adjacent holes reaching the boundary.
            (aset blocks 0 (list [] [] nil '(face) nil))
            (aset blocks 1 (list [] [] (vector (- (* 2 block) 30) (- (* 2 block) 10)
                                               (- (* 2 block) 10) (1+ (* 2 block)))
                                 '(face) nil))
            (aset blocks 2 (list [] [] (vector (1+ (* 2 block)) (+ (* 2 block) 15)) '(face) nil))
            ;; Walking backward from inside block 2's hole steps across adjacent holes in block 1.
            (should (= (romacs-fontify--walk-worker-span
                        blocks 3 (+ (* 2 block) 10) (- (* 2 block) 100))
                       (- (* 2 block) 30)))
            ;; Clean boundary steps back past block 1 when a hole crosses block 1's end.
            (should (= (romacs-fontify--clean-boundary blocks 2 (+ (* 2 block) 5)) 1))))
      (with-current-buffer buf (romacs-fontify--drop))
      (kill-buffer buf))))

(ert-deftest romacs-fontify-index-direct-block-and-apply ()
  (let* ((block romacs-fontify--block)
         (buf (romacs-fontify-idx-tests--setup-buf (* 4 block))))
    (unwind-protect
        (with-current-buffer buf
          (let* ((romacs-fontify-isolate-size 1)
                 (snap (buffer-snapshot))
                 (state (romacs-fontify--new-state 1 snap nil))
                 (blocks (aref state 4))
                 (p-kw (vector '(face font-lock-keyword-face)))
                 (p-st (vector '(face font-lock-string-face))))
            (aset blocks 0 (list p-kw [1 20 0 100 120 0] nil '(face) nil))
            (aset blocks 1 (list p-st (vector (+ block 1) (+ block 50) 0 (+ block 500) (+ block 520) 0)
                                 (vector (+ block 200) (+ block 210)) '(face) nil))
            (aset blocks 2 (list p-kw (vector (+ (* 2 block) 1) (+ (* 2 block) 30) 0) nil '(face) nil))
            (aset blocks 3 nil)
            (aset state 7 3)
            (setq romacs-fontify--state state)
            ;; Edge inputs and missing/OOB blocks.
            (should-not (romacs-fontify--covering 10 10))
            (should-not (romacs-fontify--covering 20 10))
            (should-not (romacs-fontify--covering 1 (* 4 block)))
            ;; Multi-block covering misses when a middle block has an overlapping hole.
            (should-not (romacs-fontify--covering 10 (+ block 250)))
            ;; Same multi-block region ending at hole's left edge succeeds.
            (let ((cov (romacs-fontify--covering 10 (+ block 200))))
              (should (= (length cov) 2))
              (should (= (car (nth 0 cov)) 1))
              (should (= (car (nth 1 cov)) (1+ block)))
              (with-silent-modifications
                (put-text-property 10 (+ block 200) 'face 'error))
              (romacs-fontify--apply 10 (+ block 200) cov)
              (should (eq (get-text-property 10 'face) 'font-lock-keyword-face))
              (should-not (get-text-property 20 'face))
              (should (eq (get-text-property 100 'face) 'font-lock-keyword-face))
              (should (eq (get-text-property (+ block 1) 'face) 'font-lock-string-face))
              (should-not (get-text-property (+ block 50) 'face)))
            ;; Dirty retained prefix rejects queries past VALID in O(1) without touching tail.
            (aset state 0 nil)
            (aset state 1 (cons major-mode buffer-snapshot-generation))
            (aset state 7 2)
            (should (romacs-fontify--covering 1 block))
            (should-not (romacs-fontify--covering 1 (+ (* 2 block) 10)))
            (should-not (romacs-fontify--covering (+ (* 2 block) 1) (+ (* 2 block) 10)))))
      (with-current-buffer buf (romacs-fontify--drop))
      (kill-buffer buf))))

(ert-deftest romacs-fontify-index-narrowed-offset-apply ()
  (let* ((block romacs-fontify--block)
         (buf (romacs-fontify-idx-tests--setup-buf (+ 100 block))))
    (unwind-protect
        (with-current-buffer buf
          (let ((romacs-fontify-isolate-size 1))
            (narrow-to-region 51 (+ 51 block))
            (let* ((snap (buffer-snapshot))
                   (state (romacs-fontify--new-state 1 snap nil))
                   (blocks (aref state 4)))
              (aset blocks 0 (list (vector '(face font-lock-type-face))
                                   [1 10 0 30 40 0] [15 25] '(face) nil))
              (setq romacs-fontify--state state)
              ;; Snapshot offset is 50: snapshot [15,25) is buffer [65,75).
              (should-not (romacs-fontify--covering 45 55))
              (should (romacs-fontify--covering 51 65))
              (should-not (romacs-fontify--covering 51 66))
              (should-not (romacs-fontify--covering 74 90))
              (let ((cov (romacs-fontify--covering 75 95)))
                (should (= (length cov) 1))
                (romacs-fontify--apply 75 95 cov)
                (should-not (get-text-property 79 'face))
                (should (eq (get-text-property 80 'face) 'font-lock-type-face))
                (should (eq (get-text-property 89 'face) 'font-lock-type-face))
                (should-not (get-text-property 90 'face))))))
      (with-current-buffer buf (romacs-fontify--drop))
      (kill-buffer buf))))

(ert-deftest romacs-fontify-index-dense-holes-and-runs ()
  (let* ((block romacs-fontify--block)
         (buf (romacs-fontify-idx-tests--setup-buf block)))
    (unwind-protect
        (with-current-buffer buf
          (let* ((romacs-fontify-isolate-size 1)
                 (snap (buffer-snapshot))
                 (state (romacs-fontify--new-state 1 snap nil))
                 (plists (vector '(face font-lock-keyword-face)))
                 (runs (vector (- block 10) block 0)))
            (setq romacs-fontify--state state)
            (let* ((blk64 (list plists runs (romacs-fontify-idx-tests--make-holes 64) '(face) nil))
                   (blk4000 (list plists runs (romacs-fontify-idx-tests--make-holes 4000) '(face) nil))
                   (p64 (+ 1 (* 2 63)))
                   (p4000 (+ 1 (* 2 3999)))
                   (tail (- block 5)))
              ;; Correctness at both sizes.
              (should (equal (romacs-fontify--block-run-at blk64 p64) (cons 'hole p64)))
              (should (equal (romacs-fontify--block-run-at blk4000 p4000) (cons 'hole p4000)))
              (should (equal (romacs-fontify--block-run-at blk4000 tail)
                             (list (- block 10) block '(face font-lock-keyword-face))))
              (aset (aref state 4) 0 blk4000)
              (should (romacs-fontify--covering tail (+ tail 3)))
              (should-not (romacs-fontify--covering p4000 (+ p4000 2)))
              (let ((dense (list plists (romacs-fontify-idx-tests--make-runs 4000) nil '(face) nil)))
                (should (equal (romacs-fontify--block-run-at dense p4000)
                               (list p4000 (1+ p4000) '(face font-lock-keyword-face))))))))
      (with-current-buffer buf (romacs-fontify--drop))
      (kill-buffer buf))))

(provide 'romacs-fontify-index-tests)
;;; romacs-fontify-index-tests.el ends here
