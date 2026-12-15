;;; org-element-cache-fast.el --- Native Rust AVL cache wiring for org-element  -*- lexical-binding: t; -*-

;; Copyright (C) 2026 Free Software Foundation, Inc.

;; This file is part of Romacs.

;; Romacs is free software: you can redistribute it and/or modify
;; it under the terms of the GNU General Public License as published by
;; the Free Software Foundation, either version 3 of the License, or
;; (at your option) any later version.

;; Romacs is distributed in the hope that it will be useful,
;; but WITHOUT ANY WARRANTY; without even the implied warranty of
;; MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
;; GNU General Public License for more details.

;; You should have received a copy of the GNU General Public License
;; along with Romacs.  If not, see <https://www.gnu.org/licenses/>.

;;; Commentary:

;; Native Rust AVL tree wiring and fast cache helpers for `org-element.el'.
;; Keeps `org-element.el' smaller than GNU baseline while preserving 100%
;; fallback parity when running on pinned GNU Emacs without Romacs primitives.

;;; Code:

(require 'avl-tree)
(require 'cl-lib)
(require 'org-macs)
(require 'org-element-ast)
(require 'org-element-context-cache)

(defvar org-element--cache)
(defvar org-element--headline-cache)
(defvar org-element--cache-size)
(defvar org-element--headline-cache-size)
(defvar org-element--cache-sync-requests)
(defvar org-element--cache-sync-keys-value)
(defvar org-element--cache-sync-timer)
(defvar org-element--cache-change-tic)
(defvar org-element--cache-gapless)
(defvar org-element--cache-diagnostics)
(defvar org-element--cache-diagnostics-level)
(defvar org-element--cache-self-verify)
(defvar org-element--cache-diagnostics-ring)
(defvar org-element--cache-diagnostics-ring-size)
(defvar org-element-greater-elements)
(defvar org-element-cache-sync-idle-time)
(defvar org-element-cache-sync-break)
(defvar org-element-cache-map-continue-from)
(defvar org-fold-core--indirect-buffers)

(declare-function romacs--org-tree-enter "crates/romacs-vm/src/prims/org_tree.rs"
                  (tree element sync-keys-value has-sync-requests))
(declare-function romacs--org-tree-delete "crates/romacs-vm/src/prims/org_tree.rs"
                  (tree element sync-keys-value has-sync-requests))
(declare-function romacs--org-tree-find "crates/romacs-vm/src/prims/org_tree.rs"
                  (tree pos side limit sync-keys-value has-sync-requests))
(declare-function romacs--org-tree-lower-bound "crates/romacs-vm/src/prims/org_tree.rs"
                  (tree key sync-keys-value has-sync-requests))
(declare-function romacs--org-tree-shift-element "crates/romacs-vm/src/prims/org_tree.rs"
                  (element offset &optional slots-mask))
(declare-function romacs--org-tree-shift-range "crates/romacs-vm/src/prims/org_tree.rs"
                  (tree start-key next-key threshold offset parent
                        sync-keys-value has-sync-requests
                        &optional greater-elements max-nodes))
(declare-function romacs--org-tree-collect-range "crates/romacs-vm/src/prims/org_tree.rs"
                  (tree from-pos to-pos types sync-keys-value
                        has-sync-requests &optional after-element))

(declare-function org-element--cache-key "org-element" (element))
(declare-function org-element--cache-key-less-p "org-element" (a b))
(declare-function org-element--cache-remove "org-element" (element))
(declare-function org-element--cache-shift-positions "org-element"
                  (element offset &optional props))
(declare-function org-element--cache-sync "org-element"
                  (buffer &optional threshold future-change offset force))
(declare-function org-element--cache-warn "org-element" (message &rest args))
(declare-function org-element-cache-reset "org-element" (&optional all no-persistence))
(declare-function org-element--parse-to "org-element"
                  (pos &optional syncp time-limit))

(defconst org-element--native-tree-p
  (and (fboundp 'romacs--org-tree-enter)
       (fboundp 'romacs--org-tree-delete)
       (fboundp 'romacs--org-tree-find)
       (fboundp 'romacs--org-tree-lower-bound)
       (fboundp 'romacs--org-tree-shift-element)
       (fboundp 'romacs--org-tree-shift-range)
       (fboundp 'romacs--org-tree-collect-range))
  "Non-nil when native Rust `romacs--org-tree-*' primitives are available.")

(defconst org-element--cache-shift-batch-size 4096
  "Maximum AVL nodes shifted per native batch when a sync time-limit is active.")

(defvar-local org-element--cache-sync-timer-delay nil
  "Idle delay used for active non-idle `org-element--cache-sync-timer', or nil.")

(defvar-local org-element--cache-generation 0
  "Monotonic counter bumped on cache reset, refresh, or element removal.")

;;;; Idle Timer Fast Path

(defun org-element--cache-set-timer-fast (buffer)
  "Set or reuse idle synchronization timer for BUFFER."
  (let ((idle (current-idle-time)))
    (unless (and (not idle)
                 org-element--cache-sync-timer
                 (equal org-element--cache-sync-timer-delay
                        org-element-cache-sync-idle-time)
                 (not (timer--triggered org-element--cache-sync-timer))
                 (memq org-element--cache-sync-timer timer-idle-list))
      (when org-element--cache-sync-timer
        (cancel-timer org-element--cache-sync-timer))
      (setq org-element--cache-sync-timer-delay
            (unless idle org-element-cache-sync-idle-time))
      (setq org-element--cache-sync-timer
            (run-with-idle-timer
             (if idle (time-add idle org-element-cache-sync-break)
               org-element-cache-sync-idle-time)
             nil
             #'org-element--cache-sync
             buffer)))))

;;;; Position Shift Bitmask & Elisp Fallbacks

(defun org-element--cache-props-mask (props)
  "Convert keyword list PROPS to `romacs--org-tree-shift-element' bitmask."
  (let ((mask 0))
    (dolist (p props mask)
      (setq mask
            (logior mask
                    (pcase p
                      (:begin 1)
                      (:post-affiliated 2)
                      (:contents-begin 4)
                      (:contents-end 8)
                      (:end 16)
                      (:robust-begin 32)
                      (:robust-end 64)
                      (:structure 128)
                      (_ 0)))))))

(defun org-element--cache-shift-positions-elisp (element offset props)
  "Elisp fallback for `org-element--cache-shift-positions'."
  (when (and (not (zerop offset))
             (or (not props) (memq :structure props))
             (org-element-type-p element 'plain-list)
             (not (org-element-type-p
                   (org-element-property-raw :parent element) 'item)))
    (dolist (item (org-element-property :structure element))
      (cl-incf (car item) offset)
      (cl-incf (nth 6 item) offset)))
  (when props (org-element-put-property element :fragile-cache nil))
  (unless (zerop offset)
    (if-let* ((parray (org-element--parray element)))
        (org-element--cache-shift-parray parray offset props)
      (dolist (spec '((:begin . nil) (:end . nil) (:post-affiliated . nil)
                      (:contents-begin . t) (:contents-end . t)
                      (:robust-begin . t) (:robust-end . t)))
        (let ((prop (car spec)))
          (when (or (not props) (memq prop props))
            (let ((val (org-element-property prop element)))
              (when (or val (not (cdr spec)))
                (org-element-put-property element prop (+ val offset))))))))))

(defun org-element--cache-find-elisp (pos side limit)
  "Elisp AVL fallback search for POS with SIDE and optional LIMIT key."
  (let ((node (avl-tree--node-left (avl-tree--dummyroot org-element--cache)))
        lower upper)
    (while node
      (let* ((element (avl-tree--node-data node))
             (begin (org-element-begin element)))
        (cond
         ((and limit (not (org-element--cache-key-less-p
                           (org-element--cache-key element) limit)))
          (setq node (avl-tree--node-left node)))
         ((> begin pos)
          (setq upper element node (avl-tree--node-left node)))
         ((or (< begin pos)
              (org-element-type-p element '(section org-data))
              (eq side 'both))
          (setq lower element node (avl-tree--node-right node)))
         ((and (org-element-type-p element '(item table-row))
               (let ((parent (org-element-property-raw :parent element)))
                 (and (= begin (org-element-contents-begin parent))
                      (setq node nil lower parent upper parent)))))
         (t (setq node nil lower element upper element)))))
    (pcase side
      (`both (cons lower upper))
      (`nil lower)
      (_ upper))))

(defun org-element--cache-lower-bound-elisp (request-key)
  "Elisp AVL fallback returning (ELEMENT . KEY) for first node >= REQUEST-KEY."
  (let ((node (avl-tree--node-left (avl-tree--dummyroot org-element--cache)))
        data data-key)
    (while node
      (let* ((element (avl-tree--node-data node))
             (key (org-element--cache-key element)))
        (cond
         ((org-element--cache-key-less-p key request-key)
          (setq node (avl-tree--node-right node)))
         ((org-element--cache-key-less-p request-key key)
          (setq data element data-key key node (avl-tree--node-left node)))
         (t (setq data element data-key key node nil)))))
    (when data (cons data data-key))))

;;;; Phase 2 Synchronization (Native + Elisp Fallback)

(defun org-element--cache-update-next-request-parent (parent)
  "Propagate PARENT to the next queued sync request when appropriate."
  (let* ((next-request (nth 1 org-element--cache-sync-requests))
         (next-parent (and next-request (aref next-request 4))))
    (when next-request
      (unless (and (org-element-property :cached next-parent)
                   (org-element-begin next-parent)
                   parent
                   (> (org-element-begin next-parent)
                      (org-element-begin parent)))
        (aset next-request 4 parent)))))

(defun org-element--cache-phase-2-pre-interrupt (request start next-key parent)
  "Check pre-expired time-limit before shifting at START in Phase 2."
  (let ((hit (romacs--org-tree-lower-bound
              org-element--cache start
              org-element--cache-sync-keys-value
              (and org-element--cache-sync-requests t))))
    (cond
     ((not hit) (throw 'org-element--cache-quit t))
     ((and next-key (not (org-element--cache-key-less-p (cdr hit) next-key)))
      (org-element--cache-update-next-request-parent parent)
      (throw 'org-element--cache-quit t))
     (t
      (aset request 0 (cdr hit))
      (aset request 4 parent)
      (throw 'org-element--cache-interrupt nil)))))

(defun org-element--cache-handle-phase-2-res (request time-limit res)
  "Handle return value RES of `romacs--org-tree-shift-range'.
Return (NEXT-START . NEXT-PARENT) to continue, or throw quit/interrupt."
  (pcase res
    (`(done ,_parent) (throw 'org-element--cache-quit t))
    (`(next-request ,parent)
     (org-element--cache-update-next-request-parent parent)
     (throw 'org-element--cache-quit t))
    (`(threshold ,next-key ,parent)
     (aset request 0 next-key)
     (aset request 4 parent)
     (throw 'org-element--cache-interrupt nil))
    (`(budget ,next-key ,parent)
     (when (and time-limit (or (input-pending-p) (time-less-p time-limit nil)))
       (aset request 0 next-key)
       (aset request 4 parent)
       (throw 'org-element--cache-interrupt nil))
     (cons next-key parent))
    (`(obsolete ,elem ,key ,parent)
     (org-element--cache-remove elem)
     (aset request 0 key)
     (aset request 4 parent)
     (cons key parent))
    (`(bad-org-data-parent ,elem ,_key ,_parent)
     (org-element--cache-warn
      "Added org-data parent to non-headline element: %S
If this warning appears regularly, please report the warning text to Org mode mailing list (M-x org-submit-bug-report)."
      elem)
     (org-element-cache-reset)
     (throw 'org-element--cache-quit t))))

(defun org-element--cache-process-phase-2-native (request next-key threshold time-limit)
  "Execute Phase 2 of REQUEST using `romacs--org-tree-shift-range'."
  (when (markerp threshold) (setq threshold (marker-position threshold)))
  (let ((start (aref request 0))
        (offset (aref request 3))
        (parent (aref request 4))
        (max-nodes (and time-limit org-element--cache-shift-batch-size)))
    (when (and (not parent) (zerop offset))
      (throw 'org-element--cache-quit t))
    (when (and time-limit (or (input-pending-p) (time-less-p time-limit nil)))
      (org-element--cache-phase-2-pre-interrupt request start next-key parent))
    (while t
      (let* ((res (romacs--org-tree-shift-range
                   org-element--cache start next-key threshold offset parent
                   org-element--cache-sync-keys-value
                   (and org-element--cache-sync-requests t)
                   org-element-greater-elements max-nodes))
             (next (org-element--cache-handle-phase-2-res request time-limit res)))
        (setq start (car next)
              parent (cdr next))))))

(defun org-element--cache-obsolete-p (data parent)
  "Return non-nil when shifted DATA is obsolete under PARENT."
  (or (not (org-element-type-p parent org-element-greater-elements))
      (and (org-element-contents-begin parent)
           (< (org-element-begin data) (org-element-contents-begin parent)))
      (and (org-element-contents-end parent)
           (>= (org-element-begin data) (org-element-contents-end parent)))
      (> (org-element-end data) (org-element-end parent))
      (and (org-element-contents-end data)
           (> (org-element-contents-end data) (org-element-contents-end parent)))))

(defun org-element--cache-reparent-elisp (data parent)
  "Re-parent DATA under PARENT during Elisp Phase 2 fallback."
  (when (and (not (eq parent data))
             (let ((p (org-element-property-raw :parent data)))
               (or (not p)
                   (< (org-element-begin p) (org-element-begin parent))
                   (and (not (eq p parent))
                        (not (org-element-property :cached p))))))
    (when (and (org-element-type-p parent 'org-data)
               (not (org-element-type-p data 'headline)))
      (org-element--cache-warn
       "Added org-data parent to non-headline element: %S
If this warning appears regularly, please report the warning text to Org mode mailing list (M-x org-submit-bug-report)."
       data)
      (org-element-cache-reset)
      (throw 'org-element--cache-quit t))
    (org-element-put-property data :parent parent)
    (let ((s (org-element-property :structure parent)))
      (when (and s (org-element-property :structure data))
        (org-element-put-property data :structure s)))))

(defun org-element--cache-phase-2-step-elisp (request data key next-key threshold offset parent)
  "Process one Phase 2 element DATA in Elisp fallback.
Return (STATE . NEW-PARENT) where STATE is nil, `restart', or `threshold'."
  (when (and next-key (not (org-element--cache-key-less-p key next-key)))
    (org-element--cache-update-next-request-parent parent)
    (throw 'org-element--cache-quit t))
  (org-element--cache-shift-positions data offset)
  (let ((begin (org-element-begin data)))
    (while (and parent (<= (org-element-end parent) begin))
      (setq parent (org-element-property-raw :parent parent)))
    (cond
     ((and (not parent) (zerop offset)) (throw 'org-element--cache-quit nil))
     ((and parent (org-element--cache-obsolete-p data parent))
      (org-element--cache-remove data)
      (aset request 0 key)
      (aset request 4 parent)
      (cons 'restart parent))
     (t
      (when parent (org-element--cache-reparent-elisp data parent))
      (cons (and threshold (> begin threshold) 'threshold) parent)))))

(defun org-element--cache-process-phase-2-elisp (request next-key threshold time-limit)
  "Elisp fallback for Phase 2 of REQUEST (used on GNU Emacs)."
  (let ((start (aref request 0))
        (offset (aref request 3))
        (parent (aref request 4))
        (node (avl-tree--node-left (avl-tree--dummyroot org-element--cache)))
        (stack (list nil))
        (leftp t)
        exit-flag continue-flag)
    (when (and (not parent) (zerop offset)) (throw 'org-element--cache-quit t))
    (while node
      (let* ((data (avl-tree--node-data node))
             (key (org-element--cache-key data)))
        (if (and leftp (avl-tree--node-left node)
                 (not (org-element--cache-key-less-p key start)))
            (progn (push node stack) (setq node (avl-tree--node-left node)))
          (unless (org-element--cache-key-less-p key start)
            (when (or exit-flag
                      (and time-limit (or (input-pending-p) (time-less-p time-limit nil))))
              (aset request 0 key) (aset request 4 parent)
              (throw 'org-element--cache-interrupt nil))
            (let ((step (org-element--cache-phase-2-step-elisp
                         request data key next-key threshold offset parent)))
              (setq parent (cdr step))
              (pcase (car step)
                (`restart
                 (setq start key node (avl-tree--node-left (avl-tree--dummyroot org-element--cache))
                       stack (list nil) leftp t continue-flag t))
                (`threshold (setq exit-flag t)))))
          (if continue-flag (setq continue-flag nil)
            (setq node (if (setq leftp (avl-tree--node-right node))
                           (avl-tree--node-right node)
                         (pop stack)))))))
    t))

(defun org-element--cache-process-phase-2 (request next-key threshold time-limit)
  "Dispatch Phase 2 synchronization to native Rust or Elisp fallback."
  (if org-element--native-tree-p
      (org-element--cache-process-phase-2-native request next-key threshold time-limit)
    (org-element--cache-process-phase-2-elisp request next-key threshold time-limit)))

;;;; Gapless Tracking & Native `org-element-cache-map' Acceleration

(defun org-element--cache-invalidate-gapless ()
  "Clear gapless cache tracking and bump `org-element--cache-generation'."
  (org-with-base-buffer nil
    (setq-local org-element--cache-gapless nil)
    (setq-local org-element--cache-generation (1+ org-element--cache-generation))))

(defun org-element--cache-mark-gapless (granularity tic gen)
  "Record GRANULARITY (and coarser granularities) as gapless at TIC and GEN."
  (org-with-base-buffer nil
    (when (and (not org-element--cache-sync-requests)
               (eq tic org-element--cache-change-tic)
               (eq gen org-element--cache-generation))
      (dolist (g (pcase granularity
                   (`element '(element greater-element headline+inlinetask headline))
                   (`greater-element '(greater-element headline+inlinetask headline))
                   (`headline+inlinetask '(headline+inlinetask headline))
                   (`headline '(headline))))
        (setf (alist-get g org-element--cache-gapless) tic)))))

(defun org-element--cache-gapless-synced-p (granularity)
  "Return non-nil when cache is synchronized and gapless for GRANULARITY."
  (org-with-base-buffer nil
    (and (not org-element--cache-sync-requests)
         (eq org-element--cache-change-tic
             (alist-get granularity org-element--cache-gapless)))))

(defun org-element--cache-map-next-start (data granularity)
  "Return expected beginning position of the element following DATA."
  (let* ((headline-p (memq granularity '(headline headline+inlinetask)))
         (cbeg (when (if headline-p
                         (org-element-type-p data '(headline org-data))
                       (org-element-type-p data org-element-greater-elements))
                 (org-element-contents-begin data))))
    (if (and cbeg (not (eq cbeg (org-element-contents-end data))))
        cbeg
      (let ((next (or cbeg (org-element-end data)))
            (up data))
        (when (eq next (org-element-contents-end up))
          (setq next (org-element-end up)))
        (while (and (setq up (org-element-property-raw :parent up))
                    (eq next (org-element-contents-end up)))
          (setq next (org-element-end up)))
        next))))

(defun org-element--cache-map-match-at-point (restrict-elements)
  "Find element at point matching RESTRICT-ELEMENTS, syncing if needed."
  (org-with-base-buffer nil
    (when org-element--cache-sync-requests
      (org-element--cache-sync (current-buffer))))
  (let ((el (org-element--parse-to (point))))
    (when restrict-elements
      (while (and el (not (org-element-type-p el restrict-elements)))
        (setq el (org-element-parent el))))
    el))

(defun org-element--cache-map-fill-headlines (headline-re from-pos to-pos)
  "Populate headline cache for HEADLINE-RE in [FROM-POS, TO-POS)."
  (save-excursion
    (save-match-data
      (goto-char from-pos)
      (let ((done nil))
        (while (and (not done) (re-search-forward headline-re nil t))
          (let ((pos (match-beginning 0)))
            (if (>= pos to-pos)
                (setq done t)
              (let ((hit (org-with-base-buffer nil
                           (romacs--org-tree-find
                            org-element--headline-cache pos nil nil
                            org-element--cache-sync-keys-value nil))))
                (unless (and hit (= (org-element-begin hit) pos))
                  (let ((el (org-element--parse-to pos)))
                    (when (and el
                               (< (org-element-begin el) pos)
                               (> (org-element-end el) pos))
                      (goto-char (min (org-element-end el) to-pos)))))))))))))

(defun org-element--cache-map-skip-target (pos granularity restrict-elements)
  "Compute skip target position after FUNC moved point to POS."
  (save-excursion
    (save-match-data
      (goto-char pos)
      (let ((el (org-element--cache-map-match-at-point restrict-elements)))
        (cond
         ((not el) 'abort)
         ((> pos (org-element-begin el))
          (org-element--cache-map-next-start el granularity))
         (t (org-element-begin el)))))))

(defsubst org-element--cache-map-changed-p (indirect-p headline-p tic size gen)
  "Return non-nil if base-buffer cache TIC, SIZE, or GEN changed."
  (if indirect-p
      (org-with-base-buffer nil
        (not (and (eq tic org-element--cache-change-tic)
                  (eq gen org-element--cache-generation)
                  (eq size (if headline-p org-element--headline-cache-size
                             org-element--cache-size)))))
    (not (and (eq tic org-element--cache-change-tic)
              (eq gen org-element--cache-generation)
              (eq size (if headline-p org-element--headline-cache-size
                         org-element--cache-size))))))

(defun org-element--cache-map-fast-run
    (func granularity restrict-elements effective-from to-pos after-element limit-count)
  "Run FUNC over synchronized gapless cache via `romacs--org-tree-collect-range'.
Return (:done . RESULT) on completion, or
\(:bailout RESULT COUNT DATA NEXT-START) when FUNC modifies the buffer."
  (let* ((headline-p (memq granularity '(headline headline+inlinetask)))
         (indirect-p (and (buffer-base-buffer) t))
         (elements (org-with-base-buffer nil
                     (romacs--org-tree-collect-range
                      (if headline-p org-element--headline-cache org-element--cache)
                      (if (markerp effective-from)
                          (marker-position effective-from)
                        effective-from)
                      (if (markerp to-pos) (marker-position to-pos) to-pos)
                      restrict-elements org-element--cache-sync-keys-value nil
                      after-element)))
         result (count 0) skip-to bailout)
    (while (and elements (not bailout))
      (let ((data (pop elements)))
        (when (or (not skip-to) (>= (org-element-begin data) skip-to))
          (setq skip-to nil)
          (let* ((next-start (org-element--cache-map-next-start data granularity))
                 (tic (if indirect-p (org-with-base-buffer nil org-element--cache-change-tic)
                        org-element--cache-change-tic))
                 (gen (if indirect-p (org-with-base-buffer nil org-element--cache-generation)
                        org-element--cache-generation))
                 (size (if indirect-p
                           (org-with-base-buffer nil
                             (if headline-p org-element--headline-cache-size org-element--cache-size))
                         (if headline-p org-element--headline-cache-size org-element--cache-size))))
            (goto-char next-start)
            (setq org-element-cache-map-continue-from nil)
            (when-let* ((val (funcall func data)))
              (push val result)
              (setq count (1+ count)))
            (when org-element-cache-map-continue-from
              (goto-char org-element-cache-map-continue-from))
            (cond
             ((and limit-count (>= count limit-count)) (setq elements nil))
             ((org-element--cache-map-changed-p indirect-p headline-p tic size gen)
              (setq bailout (list :bailout result count data next-start)))
             ((> (point) next-start)
              (let ((target (org-element--cache-map-skip-target
                             (point) granularity restrict-elements)))
                (if (eq target 'abort) (setq elements nil) (setq skip-to target)))))))))
    (or bailout (cons :done (nreverse result)))))

(defun org-element--cache-map-try-native
    (func granularity restrict-elements orig-restrict
          next-element-re from-pos to-pos after-element limit-count narrow)
  "Attempt native `org-element-cache-map' path; return nil if ineligible."
  (when (and org-element--native-tree-p
             (org-with-base-buffer nil (not org-element--cache-sync-requests)))
    (let* ((headline-p (memq granularity '(headline headline+inlinetask)))
           (start-at (if from-pos
                         (progn
                           (goto-char from-pos)
                           (or (org-element-begin
                                (org-element--cache-map-match-at-point orig-restrict))
                               (point-min)))
                       (if headline-p (point-min)
                         (progn
                           (goto-char (point-min))
                           (or (org-element-begin
                                (org-element--cache-map-match-at-point restrict-elements))
                               (point-min))))))
           (to-val (marker-position to-pos)))
      (when (and headline-p
                 (not (org-element--cache-gapless-synced-p granularity))
                 (not limit-count)
                 (car-safe next-element-re))
        (let ((tic (org-with-base-buffer nil org-element--cache-change-tic))
              (gen (org-with-base-buffer nil org-element--cache-generation)))
          (org-element--cache-map-fill-headlines (car next-element-re) start-at to-val)
          (when (and (not narrow)
                     (not from-pos)
                     (>= to-val (point-max))
                     (or (not orig-restrict)
                         (equal orig-restrict
                                (if (eq granularity 'headline) '(headline)
                                  '(headline inlinetask)))))
            (org-element--cache-mark-gapless granularity tic gen))))
      (when (or (org-element--cache-gapless-synced-p granularity)
                (and headline-p (not limit-count) (car-safe next-element-re)))
        (org-element--cache-map-fast-run
         func granularity restrict-elements start-at to-pos
         after-element limit-count)))))

(provide 'org-element-cache-fast)
;;; org-element-cache-fast.el ends here
