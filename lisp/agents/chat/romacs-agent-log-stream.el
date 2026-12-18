;;; romacs-agent-log-stream.el --- A streamed reply's text  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; The text a stream puts at a chat's end (romacs-agent-log-blocks.el):
;; its line breaks held and parted, thinking's marks, and blank lines
;; kept in fenced code and parted to one elsewhere.

;;; Code:

(require 'romacs-agent-glyphs)
(require 'romacs-agent-log-core)
(require 'romacs-agent-log-faces)
(require 'romacs-markdown)

(defconst romacs-agent-log--breaks (make-string 64 ?\n)
  "A block of line breaks to skip at once in long runs.")

(defun romacs-agent-log--stream-split (text)
  "TEXT as (LEAD BODY TRAIL): the count of line breaks before its body,
its body, and the count after."
  (let* ((size (length text))
         (lead (or (string-match-p "[^\n]" text) size))
         (end size)
         (span (length romacs-agent-log--breaks)))
    (while (and (> (- end lead) span)
                (eq t (compare-strings text (- end span) end romacs-agent-log--breaks nil nil)))
      (setq end (- end span)))
    (while (and (> end lead) (= (aref text (1- end)) ?\n))
      (setq end (1- end)))
    (list lead (substring text lead end) (- size end))))

(defun romacs-agent-log--whole-lines (text)
  "TEXT as (LINES . REST): its whole lines without their last newline, nil
if none ended, and the start of a line after them."
  (if-let* ((cut (string-match-p "\n[^\n]*\\'" text)))
      (cons (substring text 0 cut) (substring text (1+ cut)))
    (cons nil text)))

(defun romacs-agent-log--thinking-marks (body opens)
  "BODY, thinking, in its face, each paragraph after its first opened with
the mark, its first too if it OPENS one: none reads as the answer."
  (propertize (let* ((mark (concat (romacs-agent-glyph 'thinking) " "))
                     (hang (romacs-agent-glyph-hang mark)))
                (concat (if opens mark "")
                        ;; A paragraph's later lines hang under its first's words.
                        (replace-regexp-in-string "\n\n?" (lambda (breaks) (concat breaks (if (= (length breaks) 2) mark hang)))
                                                  body t t)))
              'face 'romacs-agent-log-thinking))

(defun romacs-agent-log--stream-chunk (kind first held body)
  "What BODY, a stream's text of KIND, puts at its end after HELD line
breaks; its FIRST text, the entry's start, has none before it.  Thinking
keeps at most one blank line between paragraphs.  Text keeps its breaks:
its fenced code may hold more, and `romacs-agent-log--part-paragraphs'
parts the rest once in the transcript."
  (let* ((thinking (eq kind 'thinking))
         (parted (cond (first "")
                       ;; A thinking paragraph's line goes on under its words.
                       ((and thinking (= held 1))
                        (concat "\n" (romacs-agent-glyph-hang (concat (romacs-agent-glyph 'thinking) " "))))
                       (thinking (make-string (min held 2) ?\n))
                       (t (make-string held ?\n))))
         (chunk (concat parted (if thinking
                                   (romacs-agent-log--thinking-marks
                                    (replace-regexp-in-string "\n\n\n+" "\n\n" body)
                                    (or first (>= held 2)))
                                 body))))
    (when first (put-text-property 0 1 'romacs-agent-log-entry kind chunk))
    chunk))

(defun romacs-agent-log--fenced-code (from end)
  "The fenced code blocks of FROM..END, read as Markdown from FROM, a
block's start, as (START . STOP) each, the last first, and where END
is (`romacs-agent-log-stream-fence'): `out' of fenced code, in an open
fence its depth, or nil when its last line may open or close a fence."
  (let ((code nil) (at 'out))
    (pcase-dolist (`(,kind ,start ,stop . ,plist) (romacs-markdown-blocks from end))
      ;; Fenced: its code after its opening fence.
      (when (and (eq kind 'code) (< start (car (plist-get plist :body))))
        (push (cons start stop) code)
        ;; It reaches the end: open, unless what follows its code, a
        ;; last line not read as code, may close it.
        (when (= stop end)
          (setq at (and (< (car (plist-get plist :body)) stop)
                        (not (string-match-p "[`~]" (buffer-substring-no-properties
                                                      (cdr (plist-get plist :body)) stop)))
                        (plist-get plist :depth))))))
    (cons code at)))

(defun romacs-agent-log--part-paragraphs (stream beg end)
  "Leave at most one blank line between paragraphs in BEG..END, text just
streamed into STREAM: its fenced code keeps every blank line, as
written.  It is read as Markdown only for such a run after what may
open or close a fence, three fence marks or, in a fence in a list or
quote, a line not indented."
  (save-excursion
    (save-restriction
      (widen)
      (goto-char (max (point-min) (- beg 2)))
      (when (or (re-search-forward "```\\|~~~" end t)
                (and (natnump (romacs-agent-log-stream-fence stream)) (> (romacs-agent-log-stream-fence stream) 0)
                     (progn (goto-char beg) (re-search-forward "\n[^ \t\n]" end t))))
        (setf (romacs-agent-log-stream-fence stream) nil))
      (let ((runs nil))
        (goto-char beg)
        (while (re-search-forward "\n\n\n+" end t)
          (push (cons (match-beginning 0) (match-end 0)) runs))
        (when runs
          (let* ((fence (romacs-agent-log-stream-fence stream))
                 ;; Code, the last first: known, all of BEG..END or none.
                 (code (if fence
                           (and (natnump fence) (list (cons beg end)))
                         (pcase-let ((`(,blocks . ,at) (romacs-agent-log--fenced-code
                                                        (or romacs-agent-log-faces--current
                                                            (romacs-agent-log-stream-start stream))
                                                        end)))
                           (setf (romacs-agent-log-stream-fence stream) at)
                           blocks))))
            ;; The last first: a run let go moves none before it, and
            ;; the code before it is what is left of CODE.
            (pcase-dolist (`(,run . ,stop) runs)
              ;; The run's first blank line, in code or not.
              (while (and code (> (caar code) (1+ run))) (pop code))
              (unless (and code (<= (1+ run) (cdar code)))
                (delete-region (+ run 2) stop)))))))))

(provide 'romacs-agent-log-stream)
;;; romacs-agent-log-stream.el ends here
