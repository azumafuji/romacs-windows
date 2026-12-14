;;; romacs-treesit-code.el --- Code in any buffer, coloured by its tree-sitter mode -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; A buffer that holds code in another language, a Markdown code block or
;; an agent's reply, colours it with `romacs-treesit-fontify-code': the
;; faces that language's tree-sitter mode gives the code, added to the
;; faces already there.  Each block is its own document, so an unclosed
;; brace in one cannot reach the next: it is parsed alone, in a hidden
;; buffer in the language's mode (its hooks held back), one such buffer
;; per buffer and language.  A block that only grew since the last call, as
;; a reply streams in, is parsed again from what it was.
;; `romacs-treesit-fontify-string' does the same for text in no buffer.

;;; Code:

(declare-function treesit-font-lock-fontify-region "treesit" (start end &optional loudly))

(require 'romacs-treesit)    ; `romacs-treesit--mode-languages'

(defvar-local romacs-treesit--code-buffers nil
  "This buffer's hidden code buffers, as (LANGUAGE . BUFFER).
They die with the buffer, or when its major mode changes.")

(defvar sh-set-shell-hook)

(defvar romacs-treesit--string-buffers nil
  "The hidden code buffers `romacs-treesit-fontify-string' uses, as
\(LANGUAGE . BUFFER).")

(defun romacs-treesit-code-mode (language)
  "The tree-sitter mode for LANGUAGE, when its grammar is available."
  (let ((mode (car (rassq language romacs-treesit--mode-languages))))
    (and mode (fboundp mode) (treesit-language-available-p language) mode)))

(defun romacs-treesit-code-language-p (language)
  "Whether LANGUAGE has a grammar and a tree-sitter mode, so that
`romacs-treesit-fontify-code' colours its code."
  (and (romacs-treesit-code-mode language) t))

(defun romacs-treesit--kill-code-buffers ()
  "Kill this buffer's hidden code buffers."
  (dolist (entry romacs-treesit--code-buffers)
    (when (buffer-live-p (cdr entry)) (kill-buffer (cdr entry)))))


(defun romacs-treesit--code-buffer (language mode owners)
  "The live hidden buffer for LANGUAGE in OWNERS's alist, made in MODE.
OWNERS is a symbol whose value is the alist."
  (let ((entry (assq language (symbol-value owners))))
    (if (buffer-live-p (cdr entry))
        (cdr entry)
      (let ((buffer (generate-new-buffer (format " *romacs-code %s*" language) t)))
        ;; No hook of the user's runs for a buffer no one sees: the mode's
        ;; own are held back, and these run as a mode starts.  Nor is what
        ;; the mode says as it starts (a guessed offset, a shell) shown.
        (with-current-buffer buffer
          (let ((change-major-mode-hook nil) (after-change-major-mode-hook nil)
                (sh-set-shell-hook nil) (inhibit-message t))
            (delay-mode-hooks (funcall mode))))
        (set owners (cons (cons language buffer) (assq-delete-all language (symbol-value owners))))
        buffer))))

(defun romacs-treesit--code-text (text)
  "Make the current buffer hold TEXT, by appending when it holds the
start of TEXT already."
  (let ((size (buffer-size))
        (len (length text)))
    (cond
     ((= size 0)
      (insert text))
     ((and (<= size len)
           (eq (char-after 1) (aref text 0))
           (eq (char-after size) (aref text (1- size)))
           (string= (buffer-substring-no-properties 1 (1+ size))
                    (if (= size len) text (substring text 0 size))))
      (when (< size len)
        (goto-char (point-max))
        (insert (substring text size))))
     (t
      (erase-buffer)
      (insert text)))))

(defun romacs-treesit--fontify-buffer (code text from to)
  "Fontify 0-based FROM..TO of TEXT in the hidden buffer CODE."
  (with-current-buffer code
    (let ((inhibit-read-only t))
      (romacs-treesit--code-text text)
      (with-silent-modifications
        (treesit-font-lock-fontify-region (1+ from) (1+ to))))))

(defun romacs-treesit--add-faces (code start end offset)
  "Prepend CODE's faces on START..END onto the current buffer shifted by OFFSET."
  (while (< start end)
    (let ((next (next-single-property-change start 'face code end))
          (face (get-text-property start 'face code)))
      (when face
        (add-face-text-property (+ offset start) (+ offset next) face))
      (setq start next))))

(defun romacs-treesit--replace-faces (code start end offset)
  "Write CODE's faces on START..END onto the current buffer shifted by OFFSET."
  (while (< start end)
    (let ((next (next-single-property-change start 'face code end))
          (face (get-text-property start 'face code)))
      (put-text-property (+ offset start) (+ offset next) 'face face)
      (setq start next))))

(defun romacs-treesit-fontify-code (language block-beg block-end &optional start end replace)
  "Colour START..END of the code block BLOCK-BEG..BLOCK-END as LANGUAGE.
START and END default to the block's bounds.  The faces are those
LANGUAGE's tree-sitter mode gives the text in a buffer that holds only
the block, at `treesit-font-lock-level'; each is added in front of the
faces already there, as `add-face-text-property' does, or with REPLACE
non-nil put in their place.  LANGUAGE is a tree-sitter language symbol,
such as `python'; one with no grammar or mode leaves the text as it is.
The block is parsed in a hidden buffer that dies with this one, which a
buffer made with its hooks inhibited (`with-temp-buffer') cannot see to:
there, use `romacs-treesit-fontify-string'.  Returns nil."
  (let ((mode (romacs-treesit-code-mode language))
        (start (or start block-beg)) (end (or end block-end)))
    (when (and mode (< start end))
      (let ((code (romacs-treesit--code-buffer language mode 'romacs-treesit--code-buffers))
            (text (buffer-substring-no-properties block-beg block-end))
            (from (- start block-beg))
            (to (- end block-beg))
            (offset (1- block-beg)))
        (romacs-treesit--code-hold code nil)
        (add-hook 'kill-buffer-hook #'romacs-treesit--kill-code-buffers nil t)
        (add-hook 'change-major-mode-hook #'romacs-treesit--kill-code-buffers nil t)
        (romacs-treesit--fontify-buffer code text from to)
        (if replace
            (romacs-treesit--replace-faces code (1+ from) (1+ to) offset)
          (romacs-treesit--add-faces code (1+ from) (1+ to) offset))
        (when (and (not replace) (= start block-beg) (= end block-end))
          (romacs-treesit--code-hold code block-beg))))
    nil))

;; A growing block's hidden buffer is known by the block, not by its text:
;; comparing that would cost the block's length at every append.

(defvar-local romacs-treesit--code-block nil
  "In a hidden code buffer, the block whose text it holds, as a marker at
its start, nil when none is known.")

(defun romacs-treesit--code-hold (code block-beg)
  "Note that the hidden buffer CODE holds the current buffer's block at
BLOCK-BEG, or none when BLOCK-BEG is nil."
  (let ((marker (and block-beg (copy-marker block-beg))))
    (with-current-buffer code
      (when romacs-treesit--code-block (set-marker romacs-treesit--code-block nil))
      (setq romacs-treesit--code-block marker))))

(defun romacs-treesit--code-grow (code block-beg block-end grown)
  "Make the hidden buffer CODE hold the current buffer's block
BLOCK-BEG..BLOCK-END, whose text before GROWN is as it was when CODE last
held it.  Return where CODE's text now differs from what it was, or nil,
CODE as it was, when it holds another block's."
  (let* ((held (buffer-local-value 'romacs-treesit--code-block code))
         (size (buffer-size code))
         (keep (- grown block-beg)))
    (when (and held (eq (marker-buffer held) (current-buffer)) (= held block-beg) (<= keep size))
      ;; The line that grew: its start is as it was, the rest is put anew.
      (let ((text (buffer-substring-no-properties grown block-end)))
        (with-current-buffer code
          (let ((inhibit-read-only t) (at (1+ keep)))
            (if (= at (point-max))
                (progn (goto-char at) (insert text) at)
              (let* ((had (buffer-substring-no-properties at (point-max)))
                     (same (if (string-prefix-p had text) (length had) 0)))
                (unless (= same (length had)) (delete-region (+ at same) (point-max)))
                (goto-char (point-max))
                (insert (if (= same 0) text (substring text same)))
                (+ at same)))))))))

(defun romacs-treesit--code-lines (range)
  "RANGE, (START . END) positions, as whole lines."
  (save-excursion
    (cons (progn (goto-char (min (car range) (point-max))) (line-beginning-position))
          (progn (goto-char (min (cdr range) (point-max))) (line-end-position)))))

(defconst romacs-treesit--skip-threshold 256
  "Minimum prefix characters before GROWN-POS worth snapshotting to omit
unchanged lines from replay.")

(defconst romacs-treesit--bisect-stop 128
  "Window width at which `romacs-treesit--unchanged-prefix' stops bisecting.")

(defun romacs-treesit--unchanged-prefix (before after)
  "Length of the leading prefix where strings BEFORE and AFTER have
identical text and text properties."
  (let ((len (length before)))
    (if (equal-including-properties before after)
        len
      (let ((lo 0) (hi len))
        (while (> (- hi lo) romacs-treesit--bisect-stop)
          (let ((mid (/ (+ lo hi) 2)))
            (if (equal-including-properties (substring before lo mid) (substring after lo mid))
                (setq lo mid)
              (setq hi mid))))
        lo))))

(defun romacs-treesit--changed-snapshot (start end grown-pos)
  "Prepare (START END SPLIT BEFORE) for range START..END before fontifying.
BEFORE snapshots START..SPLIT when GROWN-POS leaves more than
`romacs-treesit--skip-threshold' characters before it, else nil."
  (let* ((split (cond
                 ((not (and grown-pos (< (+ start romacs-treesit--skip-threshold) grown-pos))) start)
                 ((<= end grown-pos) end)
                 (t (save-excursion
                      (goto-char grown-pos)
                      (line-beginning-position)))))
         (before (and (> (- split start) romacs-treesit--skip-threshold)
                      (buffer-substring start split))))
    (list start end split before)))

(defun romacs-treesit--code-changed (code from &optional grown-pos)
  "Fontify what changed in the hidden buffer CODE, whose text from FROM on
is new: that, and what its parse says the new text changed before it, in
whole lines.  When GROWN-POS is non-nil, leading lines before it whose
properties in CODE did not change are omitted from the result.  Return
the ranges to replay, as (START . END) positions there."
  (with-current-buffer code
    (let ((ranges nil) (replay nil))
      (pcase-dolist (`(,start . ,end)
                     (sort (mapcar #'romacs-treesit--code-lines
                                   (cons (cons from (point-max))
                                         (treesit-parser-changed-regions treesit-primary-parser)))
                           (lambda (a b) (< (car a) (car b)))))
        (if (and ranges (<= start (cdar ranges)))
            (setcdr (car ranges) (max end (cdar ranges)))
          (push (cons start end) ranges)))
      (let ((prepared (mapcar (pcase-lambda (`(,start . ,end))
                                (romacs-treesit--changed-snapshot start end grown-pos))
                              ranges)))
        (with-silent-modifications
          (pcase-dolist (`(,start ,end ,split ,before) prepared)
            (treesit-font-lock-fontify-region start end)
            (when before
              (let ((same (romacs-treesit--unchanged-prefix
                           before (buffer-substring start split))))
                (setq start (if (= same (length before))
                                split
                              (save-excursion
                                (goto-char (+ start same))
                                (line-beginning-position))))))
            (when (< start end)
              (push (cons start end) replay)))))
      replay)))

(defun romacs-treesit--code-replay (code block-beg ranges base)
  "Write the faces of the hidden buffer CODE's RANGES over BASE in the
current buffer's block at BLOCK-BEG."
  (let ((offset (1- block-beg)))
    (pcase-dolist (`(,start . ,end) ranges)
      (put-text-property (+ offset start) (+ offset end) 'face base)
      (romacs-treesit--add-faces code start end offset))))

(defun romacs-treesit-fontify-grown (language block-beg block-end grown base)
  "Colour the code block BLOCK-BEG..BLOCK-END as LANGUAGE, coloured as that
already but for its text from GROWN on.  BASE is the face all of it has
under its colours.  Only the text that came and what it changed before it
is written: its faces come out as `romacs-treesit-fontify-code' over all
of it, with BASE there first, would leave them.  Returns nil."
  (when-let* ((mode (romacs-treesit-code-mode language)))
    (let* ((code (romacs-treesit--code-buffer language mode 'romacs-treesit--code-buffers))
           (from (romacs-treesit--code-grow code block-beg block-end grown)))
      (if from
          (progn
            (romacs-treesit--code-hold code nil)
            (romacs-treesit--code-replay
             code block-beg
             (romacs-treesit--code-changed code from (1+ (- grown block-beg)))
             base)
            (romacs-treesit--code-hold code block-beg))
        ;; Another block's text there since: all of it again.
        (put-text-property block-beg block-end 'face base)
        (romacs-treesit-fontify-code language block-beg block-end))))
  nil)

(defun romacs-treesit-fontify-string (language string)
  "A copy of STRING with the faces LANGUAGE's tree-sitter mode gives it.
STRING's own faces stay behind them.  LANGUAGE is as
`romacs-treesit-fontify-code' takes it; with no grammar or mode, the copy
is plain."
  (with-temp-buffer
    (insert string)
    (let ((mode (romacs-treesit-code-mode language))
          (len (buffer-size)))
      (when (and mode (> len 0))
        (let ((code (romacs-treesit--code-buffer language mode 'romacs-treesit--string-buffers)))
          (romacs-treesit--fontify-buffer code string 0 len)
          (romacs-treesit--add-faces code 1 (1+ len) 0))))
    (buffer-string)))

(provide 'romacs-treesit-code)
;;; romacs-treesit-code.el ends here
