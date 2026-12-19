;;; display-overlay-only-face-move.el --- scaling probe  -*- lexical-binding: t -*-

;; Moving a `face'-only overlay (as `hl-line' or `show-paren' does) at the top
;; of a buffer that also holds N off-screen `face' overlays, while alternating
;; between two visible windows on overlaid buffers: `overlays_only_face' reads
;; the store's O(1) conservative overlay property mask instead of scanning all
;; N overlays on every revision bump or window switch.
(scaling-probe display-overlay-only-face-move :gui t :n 250 :k 8 :steps 20 :budget 0.15
  :setup (let ((b1 (scaling--lines-buffer " scaling-ov-face-1" 160))
               (b2 (scaling--lines-buffer " scaling-ov-face-2" 160))
               mover)
           (dolist (buf (list b1 b2))
             (with-current-buffer buf
               (let ((tail (- (point-max) 200)))
                 (dotimes (j n)
                   (let* ((p (+ tail (% (* j 3) 120)))
                          (ov (make-overlay p (+ p 5))))
                     (overlay-put ov 'face 'bold))))))
           (with-current-buffer b1
             (setq mover (make-overlay 1 10))
             (overlay-put mover 'face 'highlight))
           (delete-other-windows)
           (switch-to-buffer b1)
           (let ((w1 (selected-window))
                 (w2 (split-window-below)))
             (set-window-buffer w2 b2)
             (list w1 w2 mover)))
  :body (let ((w1 (nth 0 it)) (w2 (nth 1 it)) (mover (nth 2 it)))
          (let ((start (+ 1 (* i 2))))
            (move-overlay mover start (+ start 8)))
          (select-window (if (= (% i 2) 0) w1 w2))
          (forward-char 1)))
