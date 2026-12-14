;;; html-raw-tags.el --- scaling probe  -*- lexical-binding: t -*-

;; `libxml-parse-html-region' (crate::html): N <script> raw-text elements
;; and an element with N attributes both stay linear in N.
(scaling-probe html-raw-tags :n 500 :k 4
  :setup (concat "<html><body>"
                 (mapconcat (lambda (_) "<script>var x = 1; aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa;</script>\n")
                            (number-sequence 1 n) "")
                 "<div"
                 (mapconcat (lambda (i) (format " a%d=\"v%d\"" i i))
                            (number-sequence 1 n) "")
                 ">end</div></body></html>")
  :body (with-temp-buffer (insert it) (libxml-parse-html-region)))
