;;; project-read-buffer.el --- Project buffer completion scaling  -*- lexical-binding: t -*-

(defvar project-ignore-buffer-conditions)
(defvar uniquify-buffer-name-style)

;; Exercise the actual `project--read-project-buffer' path over N project
;; buffers: `all-completions' evaluates the predicate on every entry of
;; `buffers-alist', which is quadratic when membership uses `memq'.
(scaling-probe project-read-buffer :n 1000
  :setup (progn
           (require 'project)
           (let* ((root "/tmp/scaling-project-read-buffer/")
                  (pr (cons 'transient root))
                  (bufs (mapcar (lambda (name)
                                  (let ((buf (get-buffer-create name)))
                                    (with-current-buffer buf
                                      (setq default-directory root))
                                    buf))
                                (scaling--names "scaling-proj-buf" n))))
             (cons pr bufs)))
  :body (let* ((pr (car it))
               (bufs (cdr it))
               (uniquify-buffer-name-style nil)
               (project-ignore-buffer-conditions nil)
               (seen nil))
          (with-current-buffer (car bufs)
            (cl-letf (((symbol-function 'project-current)
                       (lambda (&optional _maybe-prompt _dir) pr))
                      ((symbol-function 'completing-read)
                       (lambda (_prompt collection &optional predicate
                                        _require-match _initial _hist def _inherit)
                         (setq seen (all-completions "" collection predicate))
                         (or def (car seen)))))
              (let ((picked (project--read-project-buffer)))
                (unless (and (= (length seen) n) (bufferp picked))
                  (error "Unexpected project--read-project-buffer result: %d %S"
                         (length seen) picked))))))
  :cleanup (dolist (buf (cdr it))
             (when (buffer-live-p buf)
               (kill-buffer buf))))
