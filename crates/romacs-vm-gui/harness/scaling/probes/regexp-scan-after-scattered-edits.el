;;; regexp-scan-after-scattered-edits.el --- scaling probe  -*- lexical-binding: t -*-

;; A missing regexp and literal scanned for over a fixed 16384-line text
;; after N edits spread through it, each deleting a character and
;; inserting it back: the bytes never change, so the scans cost the same
;; whatever N.  Each cut once left its own chunk behind, and every walk
;; paid per chunk (slope 15.5K here; a literal scan 34x its cost at 32K
;; edits).  The store joins the pieces an edit leaves: measured residual
;; slope -25; 200 still fails one stray chunk per ~60 edits (~12K each).
(scaling-probe regexp-scan-after-scattered-edits :n 512 :k 16 :slope 200
  :setup (with-current-buffer (get-buffer-create " scaling-regexp-scan-edits")
           (buffer-disable-undo)
           (erase-buffer)
           (dotimes (i 16384) (insert (format "Para {{{m(%05d)}}} text.\n" i)))
           (goto-char (point-min))
           (dotimes (_ n)
             (let ((c (char-after)))
               (delete-char 1)
               (insert c))
             (forward-line (/ 16384 n)))
           (current-buffer))
  :body (with-current-buffer it
          (dotimes (_ 4)
            (goto-char (point-max))
            (when (re-search-backward "^[ \t]*#\\+CATEGORY:" nil t) (error "Spurious category"))
            (goto-char (point-min))
            (when (search-forward "zzqq" nil t) (error "Spurious literal")))))
