;;; romacs-agent-log-links-tests.el --- Inspect and follow links in agent chats -*- lexical-binding: t; -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

(require 'ert)
(require 'cl-lib)
(require 'romacs-mcp)

(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent)
  (require 'romacs-agent-log)
  (require 'romacs-agent-menu))

(defmacro romacs-agent-log-links-tests--with (width &rest body)
  "Run BODY in an agent chat buffer whose window leaves WIDTH columns."
  (declare (indent 1))
  `(let ((width ,width)
         (session (romacs-agent--make :id "L1" :harness 'claude :state 'running
                                      :cwd default-directory
                                      :tools (make-hash-table :test #'equal)
                                      :streamed (make-hash-table :test #'equal))))
     (with-temp-buffer
       (romacs-agent-log-mode)
       (setq romacs-agent-log--session session
             romacs-agent-log--end (point-min-marker)
             romacs-agent-log--input (point-min-marker))
       (set-marker-insertion-type romacs-agent-log--end t)
       (cl-letf (((symbol-function 'romacs-agent-log-tables--window-width) (lambda () width)))
         (save-window-excursion
           (set-window-buffer (selected-window) (current-buffer))
           (cl-flet* ((draw (&rest event) (romacs-agent-log-draw session event))
                      (reply (text) (draw :type 'delta :text text) (draw :type 'message-end)))
             (ignore #'reply)
             ,@body))))))

(ert-deftest romacs-agent-log-links-open-inline-file-and-conversation ()
  (let* ((dir (make-temp-file "romacs-chat-links-" t))
         (file (expand-file-name "sample.el" dir))
         (opened-buf nil))
    (unwind-protect
        (progn
          (with-temp-file file (insert "a\nb\nc\nd\n"))
          (let ((default-directory dir))
            (romacs-agent-log-links-tests--with 80
              (reply (format "Check [sample](file://%s%s#L3-L4), [rel](sample.el:2), [web](https://example.org), and [other](conversation://S99).\n"
                      (if (eq system-type 'windows-nt) "/" "") file))
              ;; RET on file:// link opens at line 3 in another window.
              (goto-char (point-min))
              (search-forward "sample")
              (backward-char 1)
              (save-window-excursion
                (romacs-agent-log-open)
                (setq opened-buf (current-buffer))
                (should (equal (file-truename (buffer-file-name)) (file-truename file)))
                (should (= (line-number-at-pos) 3)))
              ;; RET on relative link resolves against session cwd.
              (goto-char (point-min))
              (search-forward "rel")
              (backward-char 1)
              (save-window-excursion
                (romacs-agent-log-open)
                (should (= (line-number-at-pos) 2)))
              ;; RET on https:// calls browse-url.
              (let (browsed)
                (cl-letf (((symbol-function 'browse-url) (lambda (url &rest _) (setq browsed url))))
                  (goto-char (point-min))
                  (search-forward "web")
                  (backward-char 1)
                  (romacs-agent-log-open)
                  (should (equal browsed "https://example.org"))))
              ;; RET on conversation:// opens the session via romacs-agent-show.
              (let ((target (romacs-agent--make :id "S99" :harness 'claude :state 'idle))
                    shown)
                (cl-letf (((symbol-function 'romacs-agent-get)
                           (lambda (id &rest _) (and (equal id "S99") target)))
                          ((symbol-function 'romacs-agent-show)
                           (lambda (s &rest _) (setq shown s))))
                  (goto-char (point-min))
                  (search-forward "other")
                  (backward-char 1)
                  (romacs-agent-log-open)
                  (should (eq shown target)))))))
      (when (buffer-live-p opened-buf) (kill-buffer opened-buf))
      (delete-directory dir t))))

(ert-deftest romacs-agent-log-links-in-rendered-tables ()
  ;; Links inside rendered chat table grids resolve in descriptive and literal
  ;; modes, distinguish repeated labels and prefix labels ([ab] vs [a]), and
  ;; honor external reference definitions while ignoring fenced code blocks.
  (romacs-agent-log-links-tests--with 80
    (reply (concat "| Item | Ref |\n|---|---|\n"
                   "| [ab](https://one.example) | [doc](https://first.example) |\n"
                   "| [a](https://two.example) | [doc](https://second.example) |\n"
                   "| [ext][r] | [**bold** link](https://bold.example) |\n\n"
                   "```markdown\n[r]: https://fake.example\n```\n\n"
                   "[r]: https://real.example\n"))
    (let (opened)
      (cl-letf (((symbol-function 'browse-url) (lambda (url &rest _) (setq opened url))))
        ;; Exact match beats substring ([a] must open two.example, not one.example).
        (goto-char (point-min))
        (search-forward "| a ")
        (goto-char (+ (match-beginning 0) 2))
        (romacs-agent-log-open)
        (should (equal opened "https://two.example"))
        ;; Repeated identical labels match by occurrence index.
        (goto-char (point-min))
        (search-forward "doc")
        (backward-char 1)
        (romacs-agent-log-open)
        (should (equal opened "https://first.example"))
        (search-forward "doc")
        (backward-char 1)
        (romacs-agent-log-open)
        (should (equal opened "https://second.example"))
        ;; External reference definition skips fenced code block.
        (goto-char (point-min))
        (search-forward "ext")
        (backward-char 1)
        (romacs-agent-log-open)
        (should (equal opened "https://real.example"))
        ;; Formatted link label inside a table cell resolves cleanly.
        (goto-char (point-min))
        (search-forward "bold link")
        (backward-char 1)
        (romacs-agent-log-open)
        (should (equal opened "https://bold.example"))
        ;; Literal mode: RET on the URL itself inside the table still opens it.
        (romacs-markdown-toggle-link-display)
        (goto-char (point-min))
        (search-forward "https://first.example")
        (backward-char 2)
        (romacs-agent-log-open)
        (should (equal opened "https://first.example"))))))

(ert-deftest romacs-agent-log-links-inspect-copy-picker-and-eldoc ()
  (romacs-agent-log-links-tests--with 80
    (reply "First reply with [alpha](https://alpha.example).\n")
    (reply (concat "Second reply:\n\n"
                   "| Col |\n|---|\n| [beta](https://beta.example) |\n\n"
                   "And [gamma](https://gamma.example).\n"))
    ;; Inspect on a link echoes and copies with C-u.
    (goto-char (point-min))
    (search-forward "gamma")
    (backward-char 1)
    (let (kill-ring)
      (should (equal (romacs-agent-log-link) "https://gamma.example"))
      (should-not kill-ring)
      (should (equal (romacs-agent-log-link t) "https://gamma.example"))
      (should (equal (car kill-ring) "https://gamma.example")))
    ;; Eldoc reports link destination on both paragraph links and table links.
    (let (reported)
      (should (romacs-markdown--eldoc-link (lambda (doc &rest props) (setq reported (cons doc props)))))
      (should (equal (substring-no-properties (car reported)) "https://gamma.example"))
      (setq reported nil)
      (goto-char (point-min))
      (search-forward "beta")
      (backward-char 1)
      (should (romacs-markdown--eldoc-link (lambda (doc &rest props) (setq reported (cons doc props)))))
      (should (equal (substring-no-properties (car reported)) "https://beta.example")))
    ;; Off a link inside second reply: picker collects both table and paragraph links of that reply.
    (goto-char (point-min))
    (search-forward "Second")
    (let (offered browsed)
      (cl-letf (((symbol-function 'completing-read)
                 (lambda (_prompt table &rest _)
                   (let ((cands (all-completions "" table)))
                     (setq offered (mapcar #'substring-no-properties cands))
                     (car cands))))
                ((symbol-function 'browse-url)
                 (lambda (url &rest _) (setq browsed url))))
        (romacs-agent-log-link)
        (should (equal offered '("beta  →  https://beta.example"
                                 "gamma  →  https://gamma.example")))
        (should (equal browsed "https://beta.example"))))
    ;; In an entry with no links, picker falls back to all links in the chat.
    (reply "No links in this reply.\n")
    (goto-char (point-min))
    (search-forward "No links")
    (let (offered kill-ring)
      (cl-letf (((symbol-function 'completing-read)
                 (lambda (_prompt table &rest _)
                   (let ((cands (all-completions "" table)))
                     (setq offered (mapcar #'substring-no-properties cands))
                     (car cands)))))
        (romacs-agent-log-link t)
        (should (equal offered '("alpha  →  https://alpha.example"
                                 "beta  →  https://beta.example"
                                 "gamma  →  https://gamma.example")))
        (should (equal (car kill-ring) "https://alpha.example"))))))

(ert-deftest romacs-agent-log-links-menu-and-keys ()
  (romacs-agent-log-links-tests--with 80
    (reply "See [site](https://example.org).\n")
    (goto-char (point-min))
    (search-forward "site")
    (backward-char 1)
    (should (eq (key-binding (kbd "C-c C-l")) #'romacs-agent-log-link))
    (should (eq (key-binding (kbd "l")) #'romacs-agent-log-link))
    (should (eq (key-binding (kbd "L")) #'romacs-markdown-toggle-link-display))
    (should (equal (substring-no-properties (romacs-agent-menu--links-label)) "Links: descriptive"))
    (romacs-markdown-toggle-link-display)
    (should (equal (substring-no-properties (romacs-agent-menu--links-label)) "Links: literal"))))

(ert-deftest romacs-agent-log-links-wrapped-adjacent-and-cached-table-links ()
  ;; S1: wrapped cell link vs adjacent cell with suffix label, adjacent links
  ;; in one cell, and O(1) Eldoc without reparsing the table.
  (romacs-agent-log-links-tests--with 24
    (reply (concat "| A | B |\n|---|---|\n"
                   "| [one two shared](https://long.example) | [shared](https://short.example) |\n"
                   "| [a](https://a.example)[b](https://b.example) | x |\n"))
    (let (opened)
      (cl-letf (((symbol-function 'browse-url) (lambda (url &rest _) (setq opened url))))
        ;; Point on the wrapped `shared' in col 0 must open long.example,
        ;; while `shared' in col 1 opens short.example.
        (goto-char (point-min))
        (search-forward "shared") ; col 1 on first visual row
        (backward-char 1)
        (romacs-agent-log-open)
        (should (equal opened "https://short.example"))
        (search-forward "shared") ; col 0 wrapped onto second visual row
        (backward-char 1)
        (romacs-agent-log-open)
        (should (equal opened "https://long.example"))
        ;; Adjacent links [a](...)[b](...) remain distinct.
        (goto-char (point-min))
        (search-forward "| ab ")
        (goto-char (+ (match-beginning 0) 2))
        (romacs-agent-log-open)
        (should (equal opened "https://a.example"))
        (forward-char 1)
        (romacs-agent-log-open)
        (should (equal opened "https://b.example"))
        ;; Repeated Eldoc calls reuse pre-stamped metadata without reparsing.
        (let ((parses 0) reported)
          (cl-letf (((symbol-function 'romacs-markdown-links-in-string)
                     (lambda (&rest _) (setq parses (1+ parses)) nil)))
            (dotimes (_ 3)
              (should (romacs-markdown--eldoc-link (lambda (doc &rest _) (setq reported doc))))))
          (should (= parses 0))
          (should (equal (substring-no-properties reported) "https://b.example")))))))

(ert-deftest romacs-agent-log-links-incoming-preview-and-autolink ()
  ;; S2: RET on a link inside an incoming preview opens the link, RET elsewhere
  ;; opens the full message, and autolink-only arrivals carry metadata.
  (romacs-agent-log-links-tests--with 80
    (draw :type 'arrival :from "Alice" :state "message"
          :text "Look at [guide](https://one.example).\nMore text."
          :full "Look at [guide](https://one.example).\nMore text.")
    (draw :type 'arrival :from "Bob" :state "message"
          :text "<https://auto.example>"
          :full "<https://auto.example>")
    (let (opened displayed)
      (cl-letf (((symbol-function 'browse-url) (lambda (url &rest _) (setq opened url)))
                ((symbol-function 'romacs-agent-display) (lambda (buf &rest _) (setq displayed buf))))
        (goto-char (point-min))
        (search-forward "guide")
        (backward-char 1)
        (romacs-agent-log-open)
        (should (equal opened "https://one.example"))
        (should-not displayed)
        ;; RET on plain text of the same arrival opens the full message.
        (goto-char (point-min))
        (search-forward "Look")
        (backward-char 1)
        (romacs-agent-log-open)
        (should (buffer-live-p displayed))
        ;; Autolink-only arrival resolves on RET and appears in picker.
        (goto-char (point-min))
        (search-forward "auto.example")
        (backward-char 2)
        (romacs-agent-log-open)
        (should (equal opened "https://auto.example"))))
    (let (offered)
      (goto-char (point-min))
      (cl-letf (((symbol-function 'completing-read)
                 (lambda (_prompt table &rest _)
                   (setq offered (mapcar #'substring-no-properties (all-completions "" table)))
                   (car (all-completions "" table))))
                ((symbol-function 'browse-url) #'ignore))
        (romacs-agent-log-link)
        (should (member "guide  →  https://one.example" offered))))
    (let (offered)
      (goto-char (point-max))
      (cl-letf (((symbol-function 'completing-read)
                 (lambda (_prompt table &rest _)
                   (setq offered (mapcar #'substring-no-properties (all-completions "" table)))
                   (car (all-completions "" table))))
                ((symbol-function 'browse-url) #'ignore))
        (romacs-agent-log-link)
        (should (member "https://auto.example" offered))))))

(ert-deftest romacs-agent-log-links-blockquote-def-narrowing-and-subagent ()
  ;; S4: blockquote ref def resolves for paragraph, table, and picker.
  ;; S6: narrowing inside a reply still supports RET and l.
  ;; S7: subagent reply links resolve while tool output links stay excluded.
  (romacs-agent-log-links-tests--with 80
    (reply (concat "Para [outside][r].\n\n"
                   "| Col |\n|---|\n| [table][r] |\n\n"
                   "> [r]: https://real.example\n\n"
                   "Tail [docs](https://narrow.example) trailing.\n"))
    (draw :type 'tool :state 'started :id "sub1" :name "Agent" :input '((description . "dig")))
    (draw :type 'delta :text "Found [child](https://sub.example).\n" :parent "sub1")
    (draw :type 'tool :state 'completed :id "sub1" :output "Raw [ignored](https://tool.example)\n")
    (let (opened)
      (cl-letf (((symbol-function 'browse-url) (lambda (url &rest _) (setq opened url))))
        ;; S4: blockquote ref def works in table and paragraph.
        (goto-char (point-min))
        (search-forward "table")
        (backward-char 1)
        (romacs-agent-log-open)
        (should (equal opened "https://real.example"))
        ;; S6: narrowed to `[docs](https://narrow.example)' inside reply with trailing text.
        (goto-char (point-min))
        (search-forward "docs")
        (let ((lbeg (match-beginning 0))
              (lend (progn (search-forward "narrow.example)") (point))))
          (save-restriction
            (narrow-to-region (1- lbeg) lend)
            (goto-char (+ (point-min) 2))
            (should (equal (romacs-agent-log-link) "https://narrow.example"))
            (romacs-agent-log-open)
            (should (equal opened "https://narrow.example"))))
        ;; S7: subagent reply link resolves, tool output link does not.
        (goto-char (point-min))
        (search-forward "child")
        (backward-char 1)
        (romacs-agent-log-open)
        (should (equal opened "https://sub.example"))
        (goto-char (point-min))
        (search-forward "ignored")
        (backward-char 1)
        (should-not (romacs-agent-log-links-at (point)))))
    ;; S4 + S7: whole-chat picker includes blockquote-resolved links and subagent links, not tool output.
    (let (offered)
      (goto-char (point-max))
      (cl-letf (((symbol-function 'completing-read)
                 (lambda (_prompt table &rest _)
                   (setq offered (mapcar #'substring-no-properties (all-completions "" table)))
                   (car (all-completions "" table))))
                ((symbol-function 'browse-url) #'ignore))
        (romacs-agent-log-link)
        (should (member "outside  →  https://real.example" offered))
        (should (member "table  →  https://real.example" offered))
        (should (member "child  →  https://sub.example" offered))
        (should-not (seq-some (lambda (s) (string-search "tool.example" s)) offered))))))

(ert-deftest romacs-agent-log-links-multipanel-empty-cutoff-narrow-and-streamed-subagent ()
  ;; S1 R2: multi-panel table at width 22 and empty-dest link before real link.
  (romacs-agent-log-links-tests--with 22
    (reply (concat "| C1 | C2 | C3 | C4 | C5 | C6 |\n"
                   "|---|---|---|---|---|---|\n"
                   "| [a1](https://a1.test) | [a2](https://a2.test) | [a3](https://a3.test) | [a4](https://a4.test) | [a5](https://a5.test) | [a6](https://a6.test) |\n"
                   "| [xx]() [xx](https://real.test) | b2 | b3 | b4 | b5 | [b6](https://b6.test) |\n"))
    (let (opened)
      (cl-letf (((symbol-function 'browse-url) (lambda (url &rest _) (setq opened url))))
        ;; Second panel cells (C5, C6) carry their targets.
        (goto-char (point-min))
        (search-forward "a5")
        (backward-char 1)
        (romacs-agent-log-open)
        (should (equal opened "https://a5.test"))
        (search-forward "b6")
        (backward-char 1)
        (romacs-agent-log-open)
        (should (equal opened "https://b6.test"))
        ;; [xx]() must NOT steal real.test from the second [xx](https://real.test).
        (goto-char (point-min))
        (search-forward "xx")
        (backward-char 1)
        (should-not (romacs-agent-log-links-at (point)))
        (search-forward "xx")
        (backward-char 1)
        (romacs-agent-log-open)
        (should (equal opened "https://real.test")))))
  ;; S2 R2: incoming preview resolves reference defined beyond 4096-char cutoff.
  (romacs-agent-log-links-tests--with 80
    (let ((big (concat "See [guide][r].\n\n" (make-string 4200 ?a) "\n\n[r]: https://right.example\n")))
      (draw :type 'arrival :from "Peer" :state "message" :text big :full big)
      (goto-char (point-min))
      (should-not (search-forward "[guide][r]" nil t))
      (goto-char (point-min))
      (search-forward "guide")
      (backward-char 1)
      (let (opened)
        (cl-letf (((symbol-function 'browse-url) (lambda (url &rest _) (setq opened url))))
          (romacs-agent-log-open)
          (should (equal opened "https://right.example"))))))
  ;; S6 R2: narrowed picker on a link-free second reply does not offer reply 1's link.
  (romacs-agent-log-links-tests--with 80
    (reply "First [one](https://one.example).\n")
    (let ((r2-start (marker-position romacs-agent-log--end)))
      (reply "Second reply has no links.\n")
      (save-restriction
        (narrow-to-region r2-start romacs-agent-log--end)
        (goto-char (point-min))
        (should-error (romacs-agent-log-link) :type 'user-error))))
  ;; S7 R2: streamed fenced code across 3 deltas is ignored; ref+def with indent bars works.
  (romacs-agent-log-links-tests--with 80
    (draw :type 'tool :state 'started :id "s2" :name "Agent" :input '((description . "sub")))
    (draw :type 'delta :text "```\n" :parent "s2")
    (draw :type 'delta :text "[fake](https://fake.example)\n" :parent "s2")
    (draw :type 'delta :text "```\n" :parent "s2")
    (draw :type 'delta :text "[ref][r]\n\n[r]: https://sub-ref.example\n" :parent "s2")
    (draw :type 'tool :state 'completed :id "s2" :output "done")
    (goto-char (point-min))
    (search-forward "fake")
    (backward-char 1)
    (should-not (romacs-agent-log-links-at (point)))
    (goto-char (point-min))
    (search-forward "ref")
    (backward-char 1)
    (let (opened)
      (cl-letf (((symbol-function 'browse-url) (lambda (url &rest _) (setq opened url))))
        (romacs-agent-log-open)
        (should (equal opened "https://sub-ref.example"))))
    (let (offered)
      (goto-char (point-max))
      (cl-letf (((symbol-function 'completing-read)
                 (lambda (_prompt table &rest _)
                   (setq offered (mapcar #'substring-no-properties (all-completions "" table)))
                   (car (all-completions "" table))))
                ((symbol-function 'browse-url) #'ignore))
        (romacs-agent-log-link)
        (should (member "ref  →  https://sub-ref.example" offered))
        (should-not (seq-some (lambda (s) (string-search "fake.example" s)) offered))))))

(ert-deftest romacs-agent-log-links-round3-theme-narrow-and-subagent-boundaries ()
  ;; S1 R3: unset link face must not attach link target to neighboring plain text.
  (let ((romacs-markdown-faces (cons '(link . nil) (assq-delete-all 'link (copy-alist romacs-markdown-faces)))))
    (romacs-agent-log-links-tests--with 80
      (reply "| Col |\n|---|\n| same [same](https://real.example) |\n")
      (goto-char (point-min))
      (search-forward "same")
      (backward-char 1)
      (should-not (romacs-agent-log-links-at (point)))
      (search-forward "same")
      (backward-char 1)
      (should (equal (nth 3 (romacs-agent-log-links-at (point))) "https://real.example"))))
  ;; S6 R3: narrowing inside a 2-link table or 2-link incoming quote only offers visible links.
  (romacs-agent-log-links-tests--with 80
    (reply "| Row |\n|---|\n| plain [one](https://one.test) |\n| [two](https://two.test) |\n")
    (goto-char (point-min))
    (search-forward "plain")
    (let ((bol (line-beginning-position)) (eol (line-end-position)) offered)
      (save-restriction
        (narrow-to-region bol eol)
        (goto-char bol)
        (cl-letf (((symbol-function 'completing-read)
                   (lambda (_prompt table &rest _)
                     (setq offered (mapcar #'substring-no-properties (all-completions "" table)))
                     (car (all-completions "" table))))
                  ((symbol-function 'browse-url) #'ignore))
          (romacs-agent-log-link)
          (should (equal offered '("one  →  https://one.test")))))))
  (romacs-agent-log-links-tests--with 80
    (let ((txt "Lead [first](https://first.test)\nSecond [second](https://second.test)"))
      (draw :type 'arrival :from "Peer" :state "message" :text txt :full txt)
      (goto-char (point-min))
      (search-forward "Lead")
      (let ((bol (line-beginning-position)) (eol (line-end-position)) offered)
        (save-restriction
          (narrow-to-region bol eol)
          (goto-char bol)
          (cl-letf (((symbol-function 'completing-read)
                     (lambda (_prompt table &rest _)
                       (setq offered (mapcar #'substring-no-properties (all-completions "" table)))
                       (car (all-completions "" table))))
                    ((symbol-function 'browse-url) #'ignore))
            (romacs-agent-log-link)
            (should (equal offered '("first  →  https://first.test"))))))))
  ;; S7 R3: blank-line delta preserves paragraph break; message-end isolates [r] defs.
  (romacs-agent-log-links-tests--with 80
    (draw :type 'tool :state 'started :id "s3" :name "Agent" :input '((description . "sub")))
    (draw :type 'delta :text "See [ref1][r].\n" :parent "s3")
    (draw :type 'delta :text "\n" :parent "s3")
    (draw :type 'delta :text "[r]: https://first-sub.example\n" :parent "s3")
    (draw :type 'message-end :parent "s3")
    (draw :type 'delta :text "See [ref2][r].\n\n[r]: https://second-sub.example\n" :parent "s3")
    (draw :type 'message-end :parent "s3")
    (draw :type 'tool :state 'completed :id "s3" :output "done")
    (goto-char (point-min))
    (search-forward "ref1")
    (backward-char 1)
    (should (equal (nth 3 (romacs-agent-log-links-at (point))) "https://first-sub.example"))
    (search-forward "ref2")
    (backward-char 1)
    (should (equal (nth 3 (romacs-agent-log-links-at (point))) "https://second-sub.example"))))

(ert-deftest romacs-agent-log-links-subagent-teardown-and-linear-streaming ()
  ;; S7 R4: redraw via `--clear' releases unfinished subagent messages and markers.
  (romacs-agent-log-links-tests--with 80
    (let (tracked-markers)
      (dotimes (i 3)
        (let ((id (format "clr-%d" i)))
          (draw :type 'tool :state 'started :id id :name "Agent" :input '((description . "sub")))
          (draw :type 'delta :text "See [link](https://leak.example).\n" :parent id)
          (let* ((blk (romacs-agent-log--block id))
                 (st (and romacs-agent-log--subagent-msgs (gethash blk romacs-agent-log--subagent-msgs))))
            (should st)
            (pcase-dolist (`(,_ ,_ ,mb ,me) (nth 3 st))
              (push mb tracked-markers)
              (push me tracked-markers)))
          (romacs-agent-log--clear)))
      (should (= (hash-table-count romacs-agent-log--subagent-msgs) 0))
      (dolist (m tracked-markers)
        (should-not (marker-buffer m)))))
  ;; S10 R4: streaming 64 link-bearing deltas does ZERO parses until message-end
  ;; (and then parses the message once), while mid-stream lookup still resolves live.
  (romacs-agent-log-links-tests--with 80
    (let ((parse-calls 0)
          (parsed-chars 0)
          (orig (symbol-function 'romacs-markdown-links-in-string)))
      (cl-letf (((symbol-function 'romacs-markdown-links-in-string)
                 (lambda (text &rest rest)
                   (setq parse-calls (1+ parse-calls)
                         parsed-chars (+ parsed-chars (length text)))
                   (apply orig text rest))))
        (draw :type 'tool :state 'started :id "lin" :name "Agent" :input '((description . "sub")))
        (dotimes (i 64)
          (draw :type 'delta :text (format "Row %d [item](https://ex.test/%d)\n" i i) :parent "lin"))
        ;; Zero parses while streaming.
        (should (= parse-calls 0))
        ;; Live mid-stream lookup before message-end syncs once and caches.
        (goto-char (point-min))
        (search-forward "item")
        (backward-char 1)
        (should (equal (nth 3 (romacs-agent-log-links-at (point))) "https://ex.test/0"))
        (should (= parse-calls 1))
        (should (equal (nth 3 (romacs-agent-log-links-at (point))) "https://ex.test/0"))
        (should (= parse-calls 1))
        ;; A final delta + message-end parses once more; total parsed chars stay linear.
        (draw :type 'delta :text "Final [end](https://ex.test/end)\n" :parent "lin")
        (draw :type 'message-end :parent "lin")
        (should (= parse-calls 2))
        (should (< parsed-chars 5000))
        (goto-char (point-min))
        (search-forward "end")
        (backward-char 1)
        (should (equal (nth 3 (romacs-agent-log-links-at (point))) "https://ex.test/end")))))
  ;; S10 R5: Eldoc on an unrelated root link must NOT reparse a growing subagent.
  (romacs-agent-log-links-tests--with 80
    (reply "Earlier [root](https://root.test).\n")
    (draw :type 'tool :state 'started :id "bg" :name "Agent" :input '((description . "sub")))
    (goto-char (point-min))
    (search-forward "root")
    (backward-char 1)
    (let ((sub-parses 0)
          (orig (symbol-function 'romacs-agent-log--subagent-annotate)))
      (cl-letf (((symbol-function 'romacs-agent-log--subagent-annotate)
                 (lambda (state)
                   (when (and (nth 4 state) (nth 5 state))
                     (setq sub-parses (1+ sub-parses)))
                   (funcall orig state))))
        (dotimes (i 64)
          (draw :type 'delta :text (format "Sub %d [x](https://sub.test/%d)\n" i i) :parent "bg")
          (let (doc)
            (should (romacs-markdown--eldoc-link (lambda (d &rest _) (setq doc d))))
            (should (equal (substring-no-properties doc) "https://root.test"))))
        (should (= sub-parses 0)))))
  ;; S11 R5: Eldoc must not report a stale target after a later delta turns it into code.
  (romacs-agent-log-links-tests--with 80
    (draw :type 'tool :state 'started :id "code" :name "Agent" :input '((description . "sub")))
    (draw :type 'delta :text "`[before](https://example.test)\n" :parent "code")
    (goto-char (point-min))
    (search-forward "before")
    (backward-char 1)
    (let (doc)
      (should (equal (nth 3 (romacs-agent-log-links-at (point))) "https://example.test"))
      (should (romacs-markdown--eldoc-link (lambda (d &rest _) (setq doc d))))
      (should (equal (substring-no-properties doc) "https://example.test"))
      ;; Closing backtick turns the earlier link into a code span.
      (draw :type 'delta :text "after`\n" :parent "code")
      (setq doc nil)
      (should-not (romacs-markdown--eldoc-link (lambda (d &rest _) (setq doc d))))
      (should-not doc))))

(provide 'romacs-agent-log-links-tests)
;;; romacs-agent-log-links-tests.el ends here
