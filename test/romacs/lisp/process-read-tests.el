;;; process-read-tests.el --- What a read gives a process filter -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; One read of a process's output: how its bytes are decoded, what an
;; undecoded tail leaves for the next read, and reads made from inside a
;; filter.  Only GNU's functions, so GNU passes the file too: the expected
;; values are its answers.  Where a read ends is the test's doing (a part is
;; sent once the part before it was seen) or is not asserted.

;;; Code:

(require 'ert)

(defun process-read-tests--cat (coding filter)
  "A `cat' on pipes whose output FILTER gets, decoded by CODING."
  (make-process :name "process-read" :command '("cat") :noquery t :buffer nil
                :connection-type 'pipe :coding (cons coding 'no-conversion)
                :filter filter :sentinel #'ignore))

(defun process-read-tests--until (process done)
  "Read PROCESS's output until DONE says t, at most ten seconds."
  (with-timeout (10 (error "Waited too long for %s" process))
    (while (not (funcall done)) (accept-process-output process 0.05))))

(defun process-read-tests--decode (coding parts &optional max)
  "What a filter gets of PARTS, unibyte strings read apart, by CODING:
the whole text, then whether a piece was unibyte, with
`read-process-output-max' MAX."
  (let* ((read-process-output-max (or max read-process-output-max))
         (got nil)
         (process (process-read-tests--cat coding (lambda (_p text) (push text got)))))
    (unwind-protect
        (progn
          (dolist (part parts)
            (process-send-string process part)
            ;; Nothing may be given of a cut character, so this waits on time.
            (accept-process-output process 0.1))
          (process-send-eof process)
          (process-read-tests--until process (lambda () (not (process-live-p process))))
          (while (accept-process-output process 0))
          (list (apply #'concat (reverse got))
                (and (delq t (mapcar #'multibyte-string-p got)) t)))
      (delete-process process))))

(ert-deftest process-read-decodes-by-the-coding-system ()
  (dolist (case '((utf-8-unix ("plain\n") "plain\n" nil)
                  (utf-8-unix ("\316\273x") "λx" nil)
                  (utf-8 ("a\r\nb\r\n") "a\nb\n" nil)
                  (utf-8-dos ("a\r\nb") "a\nb" nil)
                  (utf-8-mac ("a\rb") "a\nb" nil)
                  (undecided ("plain\n") "plain\n" nil)
                  (undecided ("\316\273\n") "λ\n" nil)
                  (latin-1-unix ("\351") "é" nil)
                  (utf-16le-unix ("a\0b\0") "ab" nil)))
    (pcase-let ((`(,coding ,parts ,text ,unibyte) case))
      (should (equal (list coding (process-read-tests--decode coding parts))
                     (list coding (list text unibyte)))))))

(ert-deftest process-read-keeps-raw-bytes ()
  ;; A byte no coding system takes is an eight-bit character; with no
  ;; decoding at all it stays a byte.
  (should (equal (process-read-tests--decode 'utf-8-unix '("a\377b"))
                 (list (concat "a" (string (unibyte-char-to-multibyte 255)) "b") nil)))
  (should (equal (process-read-tests--decode 'binary '("\316\273\r\n"))
                 (list "\316\273\r\n" t)))
  (should (equal (process-read-tests--decode 'raw-text-unix '("\316\273\r\n"))
                 (list "\316\273\r\n" t)))
  (should (equal (process-read-tests--decode 'raw-text-dos '("\316\r\n"))
                 (list "\316\n" t))))

(ert-deftest process-read-carries-an-unfinished-character ()
  ;; A character cut at a read's end is whole in the next text; one never
  ;; finished comes as its bytes at end of file.
  (should (equal (process-read-tests--decode 'utf-8-unix '("a\316" "\273b")) '("aλb" nil)))
  (should (equal (process-read-tests--decode 'utf-8-unix '("\360" "\237" "\230" "\200.")) '("😀." nil)))
  (should (equal (process-read-tests--decode 'utf-8-unix '("a\316"))
                 (list (concat "a" (string (unibyte-char-to-multibyte #o316))) nil)))
  ;; Read both halves of the UTF-16 surrogate pair one byte at a time.
  (should (equal (process-read-tests--decode 'utf-16le-unix '("\075\330\000\336\376") 1)
                 (list (string ?😀 (unibyte-char-to-multibyte #o376)) nil)))
  (should (equal (process-read-tests--decode 'utf-8-dos '("a\r" "\nb")) '("a\nb" nil))))

(ert-deftest process-read-takes-at-most-the-limit ()
  ;; No text is longer than the limit its process was made with, whatever
  ;; an earlier process read; what the limit cuts arrives all the same.
  (let ((big (make-string 200000 ?x)))
    (should (equal (process-read-tests--decode 'utf-8-unix (list big) 65536) (list big nil)))
    (let* ((read-process-output-max 100)
           (sizes nil)
           (process (process-read-tests--cat 'utf-8-unix (lambda (_p text) (push (length text) sizes)))))
      (process-send-string process (make-string 5000 ?y))
      (process-read-tests--until process (lambda () (>= (apply #'+ sizes) 5000)))
      (delete-process process)
      (should (= (apply #'+ sizes) 5000))
      (should (<= (apply #'max sizes) 100)))
    ;; Cut inside characters, at every offset.
    (let ((text (apply #'concat (make-list 3000 "λ😀"))))
      (should (equal (process-read-tests--decode 'utf-8-unix (list (encode-coding-string text 'utf-8-unix)) 7)
                     (list text nil))))))

(ert-deftest process-read-coding-changed-between-reads ()
  (let* ((got nil)
         (process (process-read-tests--cat 'utf-8-unix (lambda (_p text) (push text got)))))
    (unwind-protect
        (progn
          (process-send-string process "\316\273")
          (process-read-tests--until process (lambda () got))
          (set-process-coding-system process 'latin-1-unix 'no-conversion)
          (process-send-string process "\316\273")
          (process-read-tests--until process (lambda () (cdr got)))
          (set-process-coding-system process 'binary 'no-conversion)
          (process-send-string process "\316\273")
          (process-read-tests--until process (lambda () (cddr got)))
          (should (equal (reverse got) (list "λ" "Î»" "\316\273"))))
      (delete-process process))))

(ert-deftest process-read-a-filter-reads-its-process-again ()
  ;; The nested read's text is the next one; the outer filter still holds
  ;; the text it was called with.
  (let* ((log nil) (depth 0) process)
    (setq process
          (process-read-tests--cat
           'utf-8-unix
           (lambda (p text)
             (setq depth (1+ depth))
             (push (list depth text) log)
             (when (equal text "one")
               (process-send-string p "\316\273two")
               (process-read-tests--until p (lambda () (cdr log)))
               (push (list depth text) log))
             (setq depth (1- depth)))))
    (unwind-protect
        (progn
          (process-send-string process "one")
          (process-read-tests--until process (lambda () (and (cddr log) (= depth 0))))
          (should (equal (reverse log) '((1 "one") (2 "λtwo") (1 "one")))))
      (delete-process process))))

(ert-deftest process-read-a-filter-reads-another-process ()
  (let* ((log nil) a b)
    (setq b (process-read-tests--cat 'binary (lambda (_p text) (push (list 'b text) log)))
          a (process-read-tests--cat
             'utf-8-unix
             (lambda (_p text)
               (process-send-string b "\316\273 from b, longer than a's")
               (process-read-tests--until b (lambda () log))
               (push (list 'a text) log))))
    (unwind-protect
        (progn
          (process-send-string a "from a\316\273")
          (process-read-tests--until a (lambda () (cdr log)))
          (should (equal (reverse log)
                         '((b "\316\273 from b, longer than a's") (a "from aλ")))))
      (delete-process a)
      (delete-process b))))

(ert-deftest process-read-a-filter-deletes-its-process ()
  ;; And the read of another process after it.
  (let* ((got nil)
         (process (process-read-tests--cat 'utf-8-unix (lambda (p text) (push text got) (delete-process p)))))
    (process-send-string process "last")
    (process-read-tests--until process (lambda () got))
    (should (equal got '("last")))
    (should-not (process-live-p process))
    (should-not (accept-process-output process 0))
    (should (equal (process-read-tests--decode 'utf-8-unix '("after")) '("after" nil)))))

(ert-deftest process-read-a-filter-kills-its-buffer ()
  (let* ((buffer (generate-new-buffer " *process-read*"))
         (got nil)
         (process (process-read-tests--cat 'utf-8-unix
                                           (lambda (p text) (push text got) (kill-buffer (process-buffer p))))))
    (set-process-buffer process buffer)
    (process-send-string process "last")
    (process-read-tests--until process (lambda () got))
    (should (equal got '("last")))
    (should-not (buffer-live-p buffer))
    ;; Its hangup is noticed by a later wait.
    (process-read-tests--until process (lambda () (not (process-live-p process))))
    (should (equal (process-read-tests--decode 'utf-8-unix '("after")) '("after" nil)))))

(ert-deftest process-read-a-filter-that-signals-loses-no-later-text ()
  (let* ((got nil)
         (process-error-pause-time 0)
         (process (process-read-tests--cat 'utf-8-unix
                                           (lambda (_p text) (push text got) (when (equal text "bad") (error "Bad"))))))
    (unwind-protect
        ;; Batch's own command-error-function would end the session.
        (let ((debug-on-error nil) (command-error-function #'ignore))
          (process-send-string process "bad")
          (process-read-tests--until process (lambda () got))
          (process-send-string process "good\316\273")
          (process-read-tests--until process (lambda () (cdr got)))
          (should (equal (reverse got) '("bad" "goodλ"))))
      (delete-process process))))

(provide 'process-read-tests)
;;; process-read-tests.el ends here
