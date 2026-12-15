//! Integration tests for `romacs--org-tree-*` AVL cache and batch shift primitives.
use romacs_vm::Vm;

include!("support/eval.rs");

const HELPER_LISP: &str = r#"(progn
  (defun org-test--make-tree ()
    (record 'avl-tree- (vector nil nil nil 0) 'org-test--cmp))

  (defun org-test--make-el (type begin end &optional cbeg cend rbeg rend parent cached structure extra-plist)
    (let ((v (make-vector 18 nil)))
      (aset v 0 begin)
      (aset v 1 begin)
      (aset v 2 cbeg)
      (aset v 3 cend)
      (aset v 4 end)
      (aset v 9 cached)
      (aset v 11 rbeg)
      (aset v 12 rend)
      (aset v 16 structure)
      (aset v 17 parent)
      (list type (append (list :standard-properties v) extra-plist))))

  (defun org-test--make-plist-el (type begin end &optional parent)
    (list type (list :begin begin :post-affiliated begin :end end :parent parent)))

  (defun org-test--key (el sync-val)
    (let* ((plist (nth 1 el))
           (parray (plist-get plist :standard-properties))
           (sk (if parray (aref parray 10) (plist-get plist :org-element--cache-sync-key))))
      (if (and (consp sk) (eq (car sk) sync-val))
          (cdr sk)
        (let ((b (if parray (aref parray 0) (plist-get plist :begin)))
              (ty (car el)))
          (cond
           ((memq ty '(item table-row)) (1+ b))
           ((eq ty 'section) (1- b))
           ((eq ty 'org-data) (- b 2))
           (t b))))))

  (defun org-test--key-less (a b)
    (if (integerp a)
        (if (integerp b) (< a b) (<= a (car b)))
      (if (integerp b)
          (< (car a) b)
        (let ((done nil) (res nil))
          (while (and (not done) a b)
            (cond
             ((< (car a) (car b)) (setq done t res t))
             ((< (car b) (car a)) (setq done t res nil))
             (t (setq a (cdr a) b (cdr b)))))
          (if done res (and (null a) (not (null b))))))))

  (defun org-test--check-node (node)
    (if (null node)
        0
      (let ((dl (org-test--check-node (aref node 0)))
            (dr (org-test--check-node (aref node 1)))
            (bal (aref node 3)))
        (unless (and (= (- dr dl) bal) (<= -1 bal) (<= bal 1))
          (error "AVL invariant violated: dl=%S dr=%S bal=%S" dl dr bal))
        (1+ (max dl dr)))))

  (defun org-test--mapcar (fn xs)
    (let ((out nil))
      (while xs
        (setq out (cons (funcall fn (car xs)) out)
              xs (cdr xs)))
      (nreverse out)))

  (defun org-test--flatten (node)
    (if (null node)
        nil
      (append (org-test--flatten (aref node 0))
              (list (aref node 2))
              (org-test--flatten (aref node 1)))))

  (defun org-test--check-tree (tree sync-val)
    (let* ((root (aref (aref tree 1) 0))
           (h (org-test--check-node root))
           (items (org-test--flatten root))
           (prev nil)
           (ok t))
      (while items
        (let ((k (org-test--key (car items) sync-val)))
          (when (and prev (not (org-test--key-less prev k)))
            (setq ok nil))
          (setq prev k items (cdr items))))
      (list ok h (length (org-test--flatten root)))))
)"#;

fn vm_with_helpers() -> Vm {
    let mut vm = Vm::new();
    let res = vm.eval_source(HELPER_LISP);
    assert!(res.is_ok(), "helper load failed: {res:?}");
    vm
}

#[test]
fn enter_delete_preserves_avl_invariants_and_interop() {
    let mut vm = vm_with_helpers();
    let code = r"
    (let ((tree (org-test--make-tree))
          (els nil)
          (seed 12345))
      ;; Insert 200 pseudorandom elements across multiple Org types
      (let ((i 0))
        (while (< i 200)
          (setq seed (mod (+ (* seed 1103515245) 12345) 2147483647))
          (let* ((pos (+ 10 (* (mod seed 500) 5)))
                 (ty (nth (mod i 5) '(headline paragraph section item table-row)))
                 (el (org-test--make-el ty pos (+ pos 4) nil nil nil nil nil t)))
            (romacs--org-tree-enter tree el 0 nil)
            (setq els (cons el els)))
          (setq i (1+ i))))
      (let ((c1 (org-test--check-tree tree 0)))
        ;; Replace an existing element and confirm size unchanged
        (let* ((first-el (car els))
               (pos (aref (plist-get (nth 1 first-el) :standard-properties) 0))
               (replacement (org-test--make-el (car first-el) pos (+ pos 99) nil nil nil nil nil t))
               (ret (romacs--org-tree-enter tree replacement 0 nil))
               (c2 (org-test--check-tree tree 0)))
          ;; Delete every second element, checking invariants after deletions
          (let ((rem els) (k 0))
            (while rem
              (when (= (mod k 2) 0)
                (romacs--org-tree-delete tree (car rem) 0 nil))
              (setq rem (cdr rem) k (1+ k))))
          (let ((c3 (org-test--check-tree tree 0)))
            ;; Delete all remaining elements
            (let ((rem els))
              (while rem
                (romacs--org-tree-delete tree (car rem) 0 nil)
                (setq rem (cdr rem))))
            (let ((c4 (org-test--check-tree tree 0)))
              (list (car c1)
                    (eq ret replacement)
                    (= (nth 2 c1) (nth 2 c2))
                    (car c3)
                    (car c4)
                    (nth 2 c4)))))))";
    assert_eq!(eval_display(&mut vm, code), Ok("(t t t t t 0)".into()));
}

#[test]
fn overlapping_types_and_rational_list_keys() {
    let mut vm = vm_with_helpers();
    let code = r"
    (let ((tree (org-test--make-tree)))
      ;; Same :begin = 10 across org-data (key 8), section (key 9), plain-list (key 10), item (key 11)
      (let ((od (org-test--make-el 'org-data 10 100 10 100 nil nil nil t))
            (sec (org-test--make-el 'section 10 50 10 50 nil nil nil t))
            (pl (org-test--make-el 'plain-list 10 30 10 30 nil nil nil t))
            (it (org-test--make-el 'item 10 20 12 20 nil nil nil t)))
        (romacs--org-tree-enter tree it 0 nil)
        (romacs--org-tree-enter tree od 0 nil)
        (romacs--org-tree-enter tree pl 0 nil)
        (romacs--org-tree-enter tree sec 0 nil)
        ;; Also insert elements with rational list keys under sync-val = 1
        (let ((r1 (org-test--make-el 'paragraph 10 15 nil nil nil nil nil t))
              (r2 (org-test--make-el 'paragraph 10 16 nil nil nil nil nil t))
              (r3 (org-test--make-el 'paragraph 10 17 nil nil nil nil nil t)))
          (aset (plist-get (nth 1 r1) :standard-properties) 10 (cons 1 (list 10 5)))
          (aset (plist-get (nth 1 r2) :standard-properties) 10 (cons 1 (list 10 5 1)))
          (aset (plist-get (nth 1 r3) :standard-properties) 10 (cons 1 (list 10 6)))
          ;; Freeze existing nodes under sync-val 1 when inserting with has-sync-requests = t
          (romacs--org-tree-enter tree r2 1 t)
          (romacs--org-tree-enter tree r3 1 t)
          (romacs--org-tree-enter tree r1 1 t)
          (let* ((chk (org-test--check-tree tree 1))
                 (flat (org-test--flatten (aref (aref tree 1) 0)))
                 (keys (org-test--mapcar (lambda (e) (org-test--key e 1)) flat))
                 (pl-frozen (aref (plist-get (nth 1 pl) :standard-properties) 10)))
            (list (car chk) keys (equal pl-frozen (cons 1 10)))))))";
    assert_eq!(
        eval_display(&mut vm, code),
        Ok("(t (8 9 10 (10 5) (10 5 1) (10 6) 11) t)".into())
    );
}

#[test]
fn find_and_lower_bound_parity() {
    let mut vm = vm_with_helpers();
    let code = r"
    (let* ((tree (org-test--make-tree))
           (od (org-test--make-el 'org-data 1 200 1 200 nil nil nil t))
           (sec (org-test--make-el 'section 1 50 1 50 nil nil od t))
           (pl (org-test--make-el 'plain-list 10 40 10 40 nil nil sec t))
           (it1 (org-test--make-el 'item 10 25 12 25 nil nil pl t))
           (it2 (org-test--make-el 'item 25 40 27 40 nil nil pl t))
           (hl (org-test--make-el 'headline 50 200 60 200 nil nil od t))
           (p-no-parray (org-test--make-plist-el 'paragraph 80 95 hl)))
      (dolist (el (list od sec pl it1 it2 hl p-no-parray))
        (romacs--org-tree-enter tree el 0 nil))
      (let* (;; pos=1 skips org-data & section as exact match, returns section as lower
             (f1-low (romacs--org-tree-find tree 1 nil nil 0 nil))
             (f1-up (romacs--org-tree-find tree 1 t nil 0 nil))
             ;; pos=10 hits first item -> resolves to parent plain-list
             (f10-low (romacs--org-tree-find tree 10 nil nil 0 nil))
             (f10-up (romacs--org-tree-find tree 10 t nil 0 nil))
             ;; pos=10 with side='both returns (it1 . it2)
             (f10-both (romacs--org-tree-find tree 10 'both nil 0 nil))
             ;; pos=25 hits second item (begin != parent contents-begin) -> returns it2
             (f25 (romacs--org-tree-find tree 25 nil nil 0 nil))
             ;; limit = 50 hides headline at 50 and paragraph at 80
             (f60-lim (romacs--org-tree-find tree 60 nil 50 0 nil))
             (f60-up-lim (romacs--org-tree-find tree 60 t 50 0 nil))
             ;; plist-only element found at pos=80
             (f80 (romacs--org-tree-find tree 80 nil nil 0 nil))
             ;; lower-bound tests
             (lb1 (romacs--org-tree-lower-bound tree 11 0 nil))
             (lb2 (romacs--org-tree-lower-bound tree 200 0 nil)))
        (list (eq f1-low sec)
              (eq f1-up pl)
              (eq f10-low pl)
              (eq f10-up pl)
              (and (eq (car f10-both) it1) (eq (cdr f10-both) it2))
              (eq f25 it2)
              (eq f60-lim it2)
              (null f60-up-lim)
              (eq f80 p-no-parray)
              (and (eq (car lb1) it1) (= (cdr lb1) 11))
              (null lb2))))";
    assert_eq!(eval_display(&mut vm, code), Ok("(t t t t t t t t t t t)".into()));
}

#[test]
fn shift_element_masks_structure_and_ast_nil() {
    let mut vm = vm_with_helpers();
    let code = r#"
    (let* ((sec (org-test--make-el 'section 1 200 1 200 nil nil nil t))
           (struct1 (list (list 10 0 "- " nil nil nil 30)
                          (list 30 0 "- " nil nil nil 50)))
           (pl (org-test--make-el 'plain-list 10 50 10 50 12 48 sec t struct1 '(:fragile-cache keep-me)))
           (it (org-test--make-el 'item 10 30 12 30 nil nil pl t))
           (nested-struct (list (list 15 2 "- " nil nil nil 25)))
           (nested-pl (org-test--make-el 'plain-list 15 25 15 25 nil nil it t nested-struct)))
      ;; Set :robust-begin on it to org-element-ast--nil sentinel
      (aset (plist-get (nth 1 it) :standard-properties) 11 'org-element-ast--nil)
      ;; Shift all (mask = nil) preserves :fragile-cache and shifts top-level :structure
      (romacs--org-tree-shift-element pl 5)
      ;; Shift nested plain-list (parent is item) must NOT shift its :structure
      (romacs--org-tree-shift-element nested-pl 5)
      ;; Shift item with ast--nil sentinel in optional slot succeeds without touching it
      (romacs--org-tree-shift-element it 5)
      (let* ((v (plist-get (nth 1 pl) :standard-properties))
             (all-ok (and (= (aref v 0) 15) (= (aref v 1) 15) (= (aref v 2) 15)
                          (= (aref v 3) 55) (= (aref v 4) 55) (= (aref v 11) 17) (= (aref v 12) 53)
                          (equal (car struct1) '(15 0 "- " nil nil nil 35))
                          (equal (car (cdr struct1)) '(35 0 "- " nil nil nil 55))
                          (eq (plist-get (nth 1 pl) :fragile-cache) 'keep-me)
                          (equal (car nested-struct) '(15 2 "- " nil nil nil 25))
                          (eq (aref (plist-get (nth 1 it) :standard-properties) 11) 'org-element-ast--nil))))
        ;; Masked shift: :contents-end (8) + :end (16) + :robust-end (64) = 88 -> clears :fragile-cache
        (romacs--org-tree-shift-element pl 10 88)
        (let ((mask-ok (and (= (aref v 0) 15)
                            (= (aref v 2) 15)
                            (= (aref v 3) 65)
                            (= (aref v 4) 65)
                            (= (aref v 11) 17)
                            (= (aref v 12) 63)
                            (null (plist-get (nth 1 pl) :fragile-cache)))))
          ;; Plist-only element without :standard-properties
          (let ((pel (org-test--make-plist-el 'paragraph 100 120 sec)))
            (romacs--org-tree-shift-element pel 7)
            (let ((pv (plist-get (nth 1 pel) :standard-properties)))
              (list all-ok mask-ok (= (aref pv 0) 107) (= (aref pv 4) 127)))))))"#;
    assert_eq!(eval_display(&mut vm, code), Ok("(t t t t)".into()));
}

#[test]
fn shift_range_phase2_threshold_next_obsolete_reparent_budget() {
    let mut vm = vm_with_helpers();
    let code = r"
    (let* ((greater '(headline section plain-list item org-data))
           (tree (org-test--make-tree))
           (hl1 (org-test--make-el 'headline 1 100 10 100 nil nil nil t))
           (p1 (org-test--make-el 'paragraph 10 30 nil nil nil nil hl1 t))
           (p2 (org-test--make-el 'paragraph 30 50 nil nil nil nil hl1 t))
           (p3 (org-test--make-el 'paragraph 50 70 nil nil nil nil nil t))
           (p4 (org-test--make-el 'paragraph 70 90 nil nil nil nil hl1 t))
           (p5 (org-test--make-el 'paragraph 110 130 nil nil nil nil nil t)))
      (dolist (el (list hl1 p1 p2 p3 p4 p5))
        (romacs--org-tree-enter tree el 1 nil))
      ;; 1. Budget-limited shift starting at 30 up to next-key 110, offset +10, max-nodes 2
      (let* ((r1 (romacs--org-tree-shift-range tree 30 110 nil 10 hl1 1 t greater 2))
             ;; Resume from returned key (50 -> Wait: p2 & p3 shifted, stops at p4 key 70)
             (r2 (romacs--org-tree-shift-range tree (nth 1 r1) 110 nil 10 hl1 1 t greater 10)))
        (let* ((v1 (plist-get (nth 1 p1) :standard-properties))
               (v2 (plist-get (nth 1 p2) :standard-properties))
               (v3 (plist-get (nth 1 p3) :standard-properties))
               (v4 (plist-get (nth 1 p4) :standard-properties))
               (v5 (plist-get (nth 1 p5) :standard-properties))
               ;; p3 had nil parent and was re-parented to hl1; sync keys frozen to pre-shift keys!
               (ok1 (and (eq (car r1) 'budget) (= (nth 1 r1) 70)
                         (eq (car r2) 'next-request)
                         (= (aref v1 0) 10)
                         (= (aref v2 0) 40) (equal (aref v2 10) '(1 . 30))
                         (= (aref v3 0) 60) (eq (aref v3 17) hl1)
                         (= (aref v4 0) 80) (equal (aref v4 10) '(1 . 70))
                         (= (aref v5 0) 110))))
          ;; 2. Threshold test on fresh tree
          (let* ((t2 (org-test--make-tree))
                 (a (org-test--make-el 'paragraph 10 20 nil nil nil nil nil t))
                 (b (org-test--make-el 'paragraph 20 30 nil nil nil nil nil t))
                 (c (org-test--make-el 'paragraph 30 40 nil nil nil nil nil t)))
            (dolist (el (list a b c)) (romacs--org-tree-enter t2 el 2 nil))
            (let ((rt (romacs--org-tree-shift-range t2 10 nil 22 5 nil 2 t greater)))
              ;; a->15 (<=22), b->25 (>22 sets exit-flag), stops before c (key 30)
              (let ((ok2 (and (eq (car rt) 'threshold) (= (nth 1 rt) 30)
                              (= (aref (plist-get (nth 1 a) :standard-properties) 0) 15)
                              (= (aref (plist-get (nth 1 b) :standard-properties) 0) 25)
                              (= (aref (plist-get (nth 1 c) :standard-properties) 0) 30))))
                ;; 3. Obsolete element test (parent is non-greater paragraph)
                (let* ((bad-parent (org-test--make-el 'paragraph 1 100 nil nil nil nil nil t))
                       (ro (romacs--org-tree-shift-range t2 30 nil nil 0 bad-parent 2 t greater)))
                  ;; 4. Bad org-data parent for non-headline
                  (let* ((od (org-test--make-el 'org-data 1 100 1 100 nil nil nil t))
                         (rb (romacs--org-tree-shift-range t2 30 nil nil 0 od 2 t greater)))
                    (list ok1 ok2
                          (and (eq (car ro) 'obsolete) (eq (nth 1 ro) c))
                          (and (eq (car rb) 'bad-org-data-parent) (eq (nth 1 rb) c)))))))))))";
    assert_eq!(eval_display(&mut vm, code), Ok("(t t t t)".into()));
}

#[test]
fn collect_range_filtering_and_boundary_jitter() {
    let mut vm = vm_with_helpers();
    let code = r"
    (let* ((tree (org-test--make-tree))
           (od (org-test--make-el 'org-data 1 100 1 100 nil nil nil t))
           (s1 (org-test--make-el 'section 10 20 10 20 nil nil od t))
           (h1 (org-test--make-el 'headline 10 30 15 30 nil nil od t))
           (it1 (org-test--make-el 'item 10 18 12 18 nil nil s1 t))
           (h2 (org-test--make-el 'headline 30 60 35 60 nil nil od t))
           (p1 (org-test--make-el 'paragraph 40 50 nil nil nil nil h2 t))
           (it2 (org-test--make-el 'inlinetask 50 55 nil nil nil nil h2 t))
           (h3 (org-test--make-el 'headline 60 90 65 90 nil nil od t)))
      (dolist (el (list od s1 h1 it1 h2 p1 it2 h3))
        (romacs--org-tree-enter tree el 0 nil))
      (let* (;; All in [10, 60) must include s1 (key 9!), h1 (10), it1 (11), h2 (30), p1 (40), it2 (50)
             (c-all (romacs--org-tree-collect-range tree 10 60 nil 0 nil))
             ;; Single symbol type filter 'headline
             (c-hl (romacs--org-tree-collect-range tree 10 60 'headline 0 nil))
             ;; List type filter '(headline inlinetask)
             (c-hi (romacs--org-tree-collect-range tree nil nil '(headline inlinetask) 0 nil))
             ;; after-element h1 excludes s1 and h1, includes it1..
             (c-after (romacs--org-tree-collect-range tree 10 60 nil 0 nil h1)))
        (list (equal (org-test--mapcar #'car c-all) '(section headline item headline paragraph inlinetask))
              (equal (org-test--mapcar (lambda (e) (aref (plist-get (nth 1 e) :standard-properties) 0)) c-hl) '(10 30))
              (equal (org-test--mapcar #'car c-hi) '(headline headline inlinetask headline))
              (equal (org-test--mapcar #'car c-after) '(item headline paragraph inlinetask)))))";
    assert_eq!(eval_display(&mut vm, code), Ok("(t t t t)".into()));
}

#[test]
fn gc_compaction_stress_under_floor_one() {
    let mut vm = vm_with_helpers();
    vm.set_collection_floor(1);
    let code = r"
    (let ((tree (org-test--make-tree))
          (els nil)
          (i 0))
      (while (< i 120)
        (let ((el (org-test--make-el 'headline (+ 1 (* i 10)) (+ 9 (* i 10)) nil nil nil nil nil t)))
          (romacs--org-tree-enter tree el 1 t)
          (setq els (cons el els)))
        (setq i (1+ i)))
      (romacs--org-tree-shift-range tree 101 nil nil 3 nil 1 t nil)
      (let* ((found (romacs--org-tree-find tree 104 nil nil 1 nil))
             (collected (romacs--org-tree-collect-range tree 104 205 'headline 1 nil))
             (del-count 0))
        (let ((rem els) (k 0))
          (while rem
            (when (= (mod k 3) 0)
              (when (romacs--org-tree-delete tree (car rem) 1 t)
                (setq del-count (1+ del-count))))
            (setq rem (cdr rem) k (1+ k))))
        (let ((chk (org-test--check-tree tree 1)))
          (list (car chk)
                (= (nth 2 chk) 80)
                (= del-count 40)
                (= (aref (plist-get (nth 1 found) :standard-properties) 0) 104)
                (= (length collected) 11)))))";
    assert_eq!(eval_display(&mut vm, code), Ok("(t t t t t)".into()));
}

#[test]
fn quit_responsiveness_in_shift_and_collect() {
    let mut vm = vm_with_helpers();
    let code = r"
    (let ((tree (org-test--make-tree))
          (i 0))
      (while (< i 600)
        (romacs--org-tree-enter tree
          (org-test--make-el 'paragraph (+ 1 (* i 10)) (+ 9 (* i 10)) nil nil nil nil nil t)
          0 nil)
        (setq i (1+ i)))
      (let ((q1 (condition-case nil
                    (let ((inhibit-quit nil)
                          (quit-flag t))
                      (romacs--org-tree-shift-range tree 1 nil nil 5 nil 0 t nil)
                      'no-quit)
                  (quit 'quitted)))
            (q2 (condition-case nil
                    (let ((inhibit-quit nil)
                          (quit-flag t))
                      (romacs--org-tree-collect-range tree nil nil nil 0 nil)
                      'no-quit)
                  (quit 'quitted)))
            (ok-inhibited (let ((inhibit-quit t)
                                (quit-flag t))
                            (length (romacs--org-tree-collect-range tree nil nil nil 0 nil)))))
        (list q1 q2 ok-inhibited)))";
    assert_eq!(eval_display(&mut vm, code), Ok("(quitted quitted 600)".into()));
}

#[test]
fn malformed_inputs_signal_clean_errors() {
    let mut vm = vm_with_helpers();
    let code = r#"
    (let ((errs nil)
          (good-el (org-test--make-el 'paragraph 10 20 nil nil nil nil nil t)))
      ;; 1. Non-avl-tree
      (push (condition-case e (romacs--org-tree-enter 42 good-el 0 nil) (error (car e))) errs)
      (push (condition-case e (romacs--org-tree-enter (record 'other (vector nil nil nil 0) '<) good-el 0 nil) (error (car e))) errs)
      ;; 2. Wrong dummyroot length
      (push (condition-case e (romacs--org-tree-enter (record 'avl-tree- [nil nil] '<) good-el 0 nil) (error (car e))) errs)
      ;; 3. Cyclic AVL node
      (let* ((cyc (vector nil nil good-el 0))
             (bad-tree (record 'avl-tree- (vector cyc nil nil 0) '<)))
        (aset cyc 0 cyc)
        (push (condition-case e (romacs--org-tree-find bad-tree 5 nil nil 0 nil) (error (car e))) errs))
      ;; 4. Out-of-range balance factor
      (let* ((n (vector nil nil good-el 5))
             (bad-tree (record 'avl-tree- (vector n nil nil 0) '<))
             (other (org-test--make-el 'paragraph 5 8 nil nil nil nil nil t)))
        (push (condition-case e (romacs--org-tree-enter bad-tree other 0 nil) (error (car e))) errs))
      ;; 5. Non-integer pos to find
      (let ((t1 (org-test--make-tree)))
        (push (condition-case e (romacs--org-tree-find t1 "bad" nil nil 0 nil) (error (car e))) errs))
      ;; 6. Circular key lists (both circular and equal at every prefix)
      (let* ((t1 (org-test--make-tree))
             (k1 (list 1 2))
             (k2 (list 1 2))
             (e1 (org-test--make-el 'paragraph 10 20 nil nil nil nil nil t))
             (e2 (org-test--make-el 'paragraph 30 40 nil nil nil nil nil t)))
        (setcdr (cdr k1) k1)
        (setcdr (cdr k2) k2)
        (aset (plist-get (nth 1 e1) :standard-properties) 10 (cons 1 k1))
        (aset (plist-get (nth 1 e2) :standard-properties) 10 (cons 1 k2))
        (romacs--org-tree-enter t1 e1 1 nil)
        (push (condition-case e (romacs--org-tree-enter t1 e2 1 nil) (error (car e))) errs))
      ;; 7. Cyclic :parent chain in shift-range
      (let* ((t1 (org-test--make-tree))
             (p1 (org-test--make-el 'headline 1 5 nil nil nil nil nil t))
             (e1 (org-test--make-el 'paragraph 10 20 nil nil nil nil p1 t)))
        (aset (plist-get (nth 1 p1) :standard-properties) 17 p1)
        (romacs--org-tree-enter t1 e1 0 nil)
        (push (condition-case e (romacs--org-tree-shift-range t1 10 nil nil 1 p1 0 nil nil) (error (car e))) errs))
      ;; 8. Frozen read-only dummyroot vector
      (let* ((frozen-tree (record 'avl-tree- (freeze (vector nil nil nil 0)) '<)))
        (push (condition-case e (romacs--org-tree-enter frozen-tree good-el 0 nil) (error (car e))) errs))
      (nreverse errs))"#;
    assert_eq!(
        eval_display(&mut vm, code),
        Ok("(wrong-type-argument wrong-type-argument error error error wrong-type-argument circular-list error error)".into())
    );
}

#[test]
fn extreme_fixnum_and_bignum_keys_and_scaling() {
    let mut vm = vm_with_helpers();
    let code = r"
    (let ((tree (org-test--make-tree))
          (e-min (org-test--make-el 'paragraph 10 20 nil nil nil nil nil t))
          (e-mid (org-test--make-el 'paragraph 10 20 nil nil nil nil nil t))
          (e-max (org-test--make-el 'paragraph 10 20 nil nil nil nil nil t))
          (e-big (org-test--make-el 'paragraph 10 20 nil nil nil nil nil t)))
      (aset (plist-get (nth 1 e-min) :standard-properties) 10 (cons 1 (list 10 most-negative-fixnum)))
      (aset (plist-get (nth 1 e-mid) :standard-properties) 10 (cons 1 (list 10 0)))
      (aset (plist-get (nth 1 e-max) :standard-properties) 10 (cons 1 (list 10 most-positive-fixnum)))
      (aset (plist-get (nth 1 e-big) :standard-properties) 10 (cons 1 (list 10 (+ most-positive-fixnum 100))))
      (dolist (el (list e-big e-mid e-min e-max))
        (romacs--org-tree-enter tree el 1 nil))
      (let* ((flat (org-test--flatten (aref (aref tree 1) 0)))
             (order-ok (and (eq (nth 0 flat) e-min)
                            (eq (nth 1 flat) e-mid)
                            (eq (nth 2 flat) e-max)
                            (eq (nth 3 flat) e-big))))
        ;; 2,000-element scaling check: enter, find, shift-range, collect-range, delete half
        (let ((big (org-test--make-tree))
              (i 0))
          (while (< i 2000)
            (romacs--org-tree-enter big
              (org-test--make-el 'headline (+ 1 (* i 10)) (+ 9 (* i 10)) nil nil nil nil nil t)
              0 nil)
            (setq i (1+ i)))
          (let* ((c1 (org-test--check-tree big 0))
                 (f (romacs--org-tree-find big 10001 nil nil 0 nil))
                 (s (romacs--org-tree-shift-range big 10001 nil nil 4 nil 0 t nil))
                 (col (romacs--org-tree-collect-range big 10005 11005 'headline 0 nil)))
            (list order-ok
                  (car c1)
                  (= (nth 2 c1) 2000)
                  (<= (nth 1 c1) 16)
                  (= (aref (plist-get (nth 1 f) :standard-properties) 0) 10005)
                  (eq (car s) 'done)
                  (= (length col) 100))))))";
    assert_eq!(eval_display(&mut vm, code), Ok("(t t t t t t t)".into()));
}

#[test]
fn quit_during_plist_scan_fragile_clear_and_collect_result_build() {
    let mut vm = vm_with_helpers();
    let code = r"
    (let ((tree (org-test--make-tree))
          (plist (list :begin 10 :post-affiliated 10 :end 20))
          (i 0))
      ;; 200 nodes (< 256 traversal poll interval): collect-range must still quit during result consing!
      (while (< i 200)
        (romacs--org-tree-enter tree
          (org-test--make-el 'paragraph (+ 1 (* i 10)) (+ 9 (* i 10)) nil nil nil nil nil t)
          0 nil)
        (setq i (1+ i)))
      ;; 600 dummy pairs ahead of :begin/:end (no :standard-properties).
      (let ((j 0))
        (while (< j 600)
          (setq plist (cons :dummy (cons j plist)) j (1+ j))))
      (let* ((el (list 'paragraph plist))
             (q-frag (condition-case nil
                         (let ((inhibit-quit nil) (quit-flag t))
                           (romacs--org-tree-shift-element el 0 1) 'no-quit)
                       (quit 'quitted)))
             (q-enter (condition-case nil
                          (let ((inhibit-quit nil) (quit-flag t))
                            (romacs--org-tree-enter tree el 0 nil) 'no-quit)
                        (quit 'quitted)))
             (q-col (condition-case nil
                        (let ((inhibit-quit nil) (quit-flag t))
                          (romacs--org-tree-collect-range tree nil nil nil 0 nil) 'no-quit)
                      (quit 'quitted)))
             ;; Cyclic plist must signal circular-list.
             (cyc (list :a 1 :b 2))
             (cyc-err (progn
                        (setcdr (cdr (cdr cyc)) cyc)
                        (condition-case e
                            (romacs--org-tree-shift-element (list 'paragraph cyc) 0 1)
                          (error (car e))))))
        (list q-frag q-enter q-col cyc-err)))";
    assert_eq!(
        eval_display(&mut vm, code),
        Ok("(quitted quitted quitted circular-list)".into())
    );
}

#[test]
fn long_proper_rational_key_list_and_cyclic_key_list() {
    let mut vm = vm_with_helpers();
    let code = r"
    (let* ((tree (org-test--make-tree))
           (k1 (make-list 4096 1))
           (k2 (append (make-list 4095 1) (list 2)))
           (e1 (org-test--make-el 'paragraph 1 5 nil nil nil nil nil t))
           (e2 (org-test--make-el 'paragraph 1 6 nil nil nil nil nil t)))
      (aset (plist-get (nth 1 e1) :standard-properties) 10 (cons 1 k1))
      (aset (plist-get (nth 1 e2) :standard-properties) 10 (cons 1 k2))
      (romacs--org-tree-enter tree e2 1 nil)
      (romacs--org-tree-enter tree e1 1 nil)
      (let* ((lb1 (romacs--org-tree-lower-bound tree k1 1 nil))
             (lb2 (romacs--org-tree-lower-bound tree k2 1 nil))
             ;; Single cyclic key compared against long proper key signals circular-list.
             (cyc (list 1 1))
             (cyc-err (progn
                        (setcdr (cdr cyc) cyc)
                        (condition-case e
                            (romacs--org-tree-lower-bound tree cyc 1 nil)
                          (error (car e))))))
        (list (eq (car lb1) e1)
              (eq (car lb2) e2)
              cyc-err)))";
    assert_eq!(eval_display(&mut vm, code), Ok("(t t circular-list)".into()));
}

#[test]
fn char_table_writes_tracks_modify_syntax_entry() {
    let mut vm = vm_with_helpers();
    let code = r#"
    (let ((st (copy-syntax-table))
          (w0 (romacs--char-table-writes)))
      (modify-syntax-entry ?x "." st)
      (let ((w1 (romacs--char-table-writes)))
        (list (integerp w0) (integerp w1) (> w1 w0))))"#;
    assert_eq!(eval_display(&mut vm, code), Ok("(t t t)".into()));
}

#[test]
fn syntax_cons_writes_tracks_table_and_text_prop_setcar_across_gc() {
    let mut vm = vm_with_helpers();
    vm.set_collection_floor(1);
    let code = r#"
    (let* ((st (copy-syntax-table))
           (entry (list 2))
           (_ (aset st ?x entry))
           (c0 (romacs--syntax-cons-writes nil))
           (_ (let ((i 0)) (while (< i 200) (cons i i) (setq i (1+ i)))))
           (_ (setcar entry 1))
           (c1 (romacs--syntax-cons-writes nil)))
      (with-temp-buffer
        (insert "xhttps://example.org\n")
        (let* ((pentry (list 1))
               (_ (put-text-property 1 2 'syntax-table pentry))
               (c2 (romacs--syntax-cons-writes t))
               (_ (let ((i 0)) (while (< i 200) (cons i i) (setq i (1+ i)))))
               (_ (setcar pentry 2))
               (c3 (romacs--syntax-cons-writes t)))
          (list (> c1 c0) (> c3 c2)))))"#;
    assert_eq!(eval_display(&mut vm, code), Ok("(t t)".into()));
}
