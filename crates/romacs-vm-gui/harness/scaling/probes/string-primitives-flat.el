;;; string-primitives-flat.el --- scaling probe  -*- lexical-binding: t -*-

;; A fixed number of calls of each string primitive on an ASCII and a
;; multibyte string of N characters, each at the start or at the middle,
;; where the setup has already placed the string's cursor: each call reads
;; what it needs in place, so N costs nothing (#128).
(defun scaling--string-calls (s mid)
  "One call of each primitive on S, from character MID where it takes a start."
  (string-to-char s) (string-bytes s) (length< s 5) (length= s 5)
  (string-prefix-p "aaa" s) (string-suffix-p "aaa " s)
  (string-search " " s mid) (string-match " " s mid) (string-match-p " " s mid)
  (substring s mid (+ mid 10)) (substring-no-properties s mid (+ mid 10))
  (compare-strings "aaa" nil nil s mid (+ mid 3)))

(scaling-probe string-primitives-flat :n 68000 :k 4 :slope 1
  :setup (let ((strings (mapcar (lambda (c) (apply #'concat (make-list (/ n 34) (concat (make-string 33 c) " "))))
                                '(?a ?λ))))
           (dolist (s strings) (scaling--string-calls s (/ (length s) 2)))
           strings)
  :body (dolist (s it)
          (let ((mid (/ (length s) 2)))
            (dotimes (_ 200) (scaling--string-calls s mid)))))
