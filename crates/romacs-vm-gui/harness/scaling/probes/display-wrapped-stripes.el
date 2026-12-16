;;; display-wrapped-stripes.el --- scaling probe  -*- lexical-binding: t -*-

;; The same edits with two alternating foregrounds and a distinct tag
;; every 128 bytes.  Warm both fixtures before measuring how much
;; each one-byte edit invalidates in the tree of property runs.
;; Three runs stayed below 0.077 instructions per added byte per edit.
;; Allow 0.01 for variation, rounded up to the next hundredth.
(let ((plain (scaling--probe 'display-wrapped-ascii)))
  (scaling-probe display-wrapped-stripes :gui t :slope 0.09
    :n (plist-get plain :n) :k (plist-get plain :k) :steps (plist-get plain :steps)
    :setup (let ((buffer (funcall (plist-get plain :setup) n))
                 (red '(:foreground "#a34042"))
                 (blue '(:foreground "#216f9a")))
             (let ((buffer-undo-list t) (inhibit-modification-hooks t))
               (dotimes (j (/ n 128))
                 (let ((start (1+ (* j 128))))
                   (add-text-properties start (+ start 128)
                                        (list 'region-tag j 'font-lock-face
                                              (if (cl-evenp j) red blue))))))
             (unless (and (eq (get-char-property 1 'face) red)
                          (eq (get-char-property n 'face) blue)
                          (= (get-text-property n 'region-tag) (1- (/ n 128))))
               (error "Incomplete alternating face properties"))
             (save-excursion (dotimes (_ 4) (vertical-motion -1)))
             buffer)
    :body (funcall (plist-get plain :body) n it i)
    :ready (funcall (plist-get plain :ready))))
