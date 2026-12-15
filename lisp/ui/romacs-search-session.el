;;; romacs-search-session.el --- Matches and movement shared with Isearch's floater  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Read the match set for the search display and choose where the next
;; movement should stop.  The same positions drive the Isearch floater.

;;; Code:

(eval-when-compile (require 'cl-lib))
(require 'romacs-search-set)

(defgroup romacs-search nil
  "Isearch with all of its matches at hand."
  :group 'isearch)

(defcustom romacs-search-floater 'pause
  "When a search shows its matches in a floater.
`pause': `romacs-search-delay' after the last key, when a match lies
outside the window.  `always': with every search of two matches or more.
`key': only on \\`<down>', which shows it at once in any case."
  :type '(choice (const :tag "After a pause" pause) (const :tag "Always" always)
                 (const :tag "On a key" key)))

(defcustom romacs-search-delay 0.4
  "Seconds without a key until the floater shows."
  :type 'number)

(defcustom romacs-search-rows 11
  "Most matches the floater shows at once."
  :type 'natnum)

(cl-defstruct (romacs-search-session (:copier nil))
  "One search, from its start to its end, through `isearch-edit-string' too."
  buffer window
  ;; What \\`C-g' restores, a plist of `romacs-search--origin'.
  origin
  ;; The set of the pattern's matches; the terms that narrow it and theirs.
  set terms narrowed
  ;; Where narrowing began; what is pending: the marker from which the terms'
  ;; match is yet to be found, and the moves to make from there, each a number
  ;; of matches.
  base seeking moves
  ;; After `isearch-edit-string': `restart' until Isearch is empty again,
  ;; `search' until it has searched.
  resumed
  ;; Isearch's states -> (FUNCTION . LAX), what `romacs-search-query' found them with.
  (found (make-hash-table :test 'eq :weakness 'key))
  ;; Whether the floater is wanted, and the index its first row shows.
  active (top 0)
  ;; A marker where the current match starts, and Isearch's state there.
  here state
  ;; When it was last drawn; the timers of finding matches, of the pause and
  ;; of giving the rows their faces.
  (drawn 0) timer pause faces
  ;; Seconds of a slice while a match is pending in a text that changes.
  slice)

(defvar romacs-search--session nil "The search being made, or nil.")

(defun romacs-search--shown (session)
  "The set SESSION's floater shows."
  (or (romacs-search-session-narrowed session) (romacs-search-session-set session)))

(defun romacs-search--current (session)
  "Where SESSION's current match starts now, or nil."
  (when-let* ((here (romacs-search-session-here session)))
    (marker-position here)))

(defun romacs-search--index (session)
  "The index of SESSION's current match in the set it shows, or nil."
  (and-let* ((set (romacs-search--shown session)) (start (romacs-search--current session)))
    (romacs-search-set-index set start)))

(defun romacs-search--rows (session)
  "How many matches SESSION's floater shows at once."
  (let ((window (romacs-search-session-window session)))
    (max 1 (min romacs-search-rows
                (if (window-live-p window) (- (window-body-height window) 4) romacs-search-rows)))))

(defun romacs-search--pending-p (session)
  "Whether SESSION has a match yet to land on."
  (or (romacs-search-session-seeking session) (romacs-search-session-moves session)))

(defun romacs-search--from (session set)
  "The index in SET from which SESSION's pending moves start.
Seek the first row at or after a narrowing marker, wrapping at the end.
If the current match disappeared, count forward from just before its
old place and backward from just after it."
  (let* ((seeking (romacs-search-session-seeking session))
         (start (if seeking (marker-position seeking) (romacs-search--current session)))
         (next (and start (romacs-search-set-after-index set start))))
    (cond (seeking (or next (and (romacs-search-set-done-p set) (romacs-search-set-first set))))
          ((and next (eql start (car (romacs-search-set-ref set next)))) next)
          ((or next (romacs-search-set-done-p set))
           (let ((at (or next (1+ (romacs-search-set-last set)))))
             (if (> (or (car (romacs-search-session-moves session)) 0) 0) (1- at) at))))))

(defun romacs-search--target (session)
  "The match SESSION is to land on next, (START . END), or nil until it is found."
  (when-let* ((set (romacs-search--shown session))
              (from (romacs-search--from session set))
              (move (if (romacs-search-session-seeking session) 0 (car (romacs-search-session-moves session))))
              (count (romacs-search-set-count set))
              ((> count 0)))
    (let ((at (+ from move)) (first (and (romacs-search-set-done-p set) (romacs-search-set-first set))))
      (romacs-search-set-ref set (if first (+ first (mod (- at first) count)) at)))))

(defun romacs-search--reached-p (session)
  "Whether all SESSION's pending moves fit in the known part of its set."
  (when-let* ((set (romacs-search--shown session))
              (at (romacs-search--from session set)))
    (cl-loop with first = (romacs-search-set-first set) and last = (romacs-search-set-last set)
             for move in (romacs-search-session-moves session)
             do (cl-incf at move)
             always (<= first at last))))

(provide 'romacs-search-session)
;;; romacs-search-session.el ends here
