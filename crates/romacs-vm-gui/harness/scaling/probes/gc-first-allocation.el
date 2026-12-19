;;; gc-first-allocation.el --- scaling probe  -*- lexical-binding: t -*-

;; The first allocation after a sweep in place (romacs#197), over a dense
;; old heap of N items, a cons, a vector and a string each, none dropped:
;; every free entry lies above the live ones.  A sweep leaves its table's
;; cursor on the lowest card it left open (`Table::open_swept',
;; table/open.rs), so the allocation after it reads that card alone; a
;; search from the first entry for the lowest free one passed every live
;; entry once a collection, about 1.5 instructions each.  The body makes
;; young garbage until eight minors have run, each sweep followed by its
;; first allocation.  Held by its slope, instructions per old item over
;; the eight.  Measured 2026-12-10: -1.5 as it is, and 26.6 with a search
;; from the first entry after each sweep put back (three entries an item,
;; eight times), which `gc-minor-old-heap' passes; 8 holds the noise
;; (about 4 either way) twice over.
(scaling-probe gc-first-allocation :n 200000 :slope 8
  :setup (let ((all nil))
           (dotimes (i n) (push (vector i (make-string 4 ?x)) all))
           (setq scaling--live all)
           nil)
  :body (scaling-collecting
         (let ((until (+ gcs-done 8)))
           (while (< gcs-done until) (make-list 1000 nil)))))
