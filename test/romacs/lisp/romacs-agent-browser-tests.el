;;; romacs-agent-browser-tests.el --- The browser tools for agents  -*- lexical-binding: t; -*-
;; SPDX-License-Identifier: GPL-3.0-or-later

;;; Commentary:

;; The tools' checks, shapes, waits and question answers as plain data,
;; and journeys through them on the system's CEF (skipped without it):
;; a page read as its elements, text, outline and found words (no
;; password's value, no footnote marks, no repeated links); fields
;; filled in one act and read back; a hidden page's alert and confirm
;; answered without the user, a download saved without them; a popup
;; it opens told and kept hidden; RET
;; pressed on a hidden page; a submit button, a link, back; a shown page
;; keeping its refs.

;;; Code:

(require 'ert)
(require 'cl-lib)
(require 'subr-x)
(require 'romacs-agent-browser)
(require 'romacs-browser-read)

(declare-function romacs-browser--hidden "prims/browser.rs" (id flag))
(defvar romacs-browser-dialogs--queue)
(defvar romacs-browser-download-directory)
(defvar romacs-browser-download-prompt)

;;;; Checks and shapes

(ert-deftest romacs-agent-browser-check-act-refuses-what-cannot-be-done ()
  (should-error (romacs-agent-browser--check-act "hover" 1 nil nil nil) :type 'user-error)
  (should-error (romacs-agent-browser--check-act "click" nil nil nil nil) :type 'user-error)
  (should-error (romacs-agent-browser--check-act "type" 1 nil nil nil) :type 'user-error)
  (should-error (romacs-agent-browser--check-act nil nil nil nil nil) :type 'user-error)
  (should-error (romacs-agent-browser--check-act "click" 1 nil nil "maybe") :type 'user-error)
  (should-not (romacs-agent-browser--check-act nil nil nil (vector (vector 3 "x")) nil))
  (should-error (romacs-agent-browser--check-act nil nil nil (romacs-mcp--object "3" "x") nil) :type 'user-error)
  (should-error (romacs-agent-browser--check-act nil nil nil [] nil) :type 'user-error)
  (should-not (romacs-agent-browser--check-act "click" 0 nil nil "accept"))
  (should-not (romacs-agent-browser--check-act "press" nil "RET" nil nil)))

(ert-deftest romacs-agent-browser-check-move-needs-one-way-it-can-go ()
  (should-error (romacs-agent-browser--check-move nil nil nil) :type 'user-error)
  (should-error (romacs-agent-browser--check-move "a" "back" nil) :type 'user-error)
  (should-error (romacs-agent-browser--check-move nil "sideways" nil) :type 'user-error)
  (should-error (romacs-agent-browser--check-move nil "back" '(:can-go-back nil)) :type 'user-error)
  (should-not (romacs-agent-browser--check-move nil "back" '(:can-go-back t)))
  (should-not (romacs-agent-browser--check-move "https://example.org" nil nil)))

(ert-deftest romacs-agent-browser-fill-values-are-what-a-page-takes ()
  (should (equal (romacs-agent-browser--fill-value "x") "x"))
  (should (equal (romacs-agent-browser--fill-value 7) "7"))
  (should (eq (romacs-agent-browser--fill-value :false) :false))
  (should-error (romacs-agent-browser--fill-value :null) :type 'user-error))

(ert-deftest romacs-agent-browser-an-act-is-checked-whole-before-it-starts ()
  (should (equal (romacs-agent-browser--fill-steps (vector (vector 3 "x") (vector 10 2.5))) '((3 . "x") (10 . "2.5"))))
  (should (equal (romacs-agent-browser--fill-steps (vector (vector 10 "a") (vector 2 :false))) '((10 . "a") (2 . :false))))
  (should-error (romacs-agent-browser--fill-steps (vector (vector "x" 1))) :type 'user-error)
  (should-not (romacs-agent-browser--fill-steps nil))
  (should-error (romacs-agent-browser--fill-steps (vector (vector 3 "x") (vector 4 (romacs-mcp--object)))) :type 'user-error)
  (should (equal (romacs-agent-browser--presses "RET") '(("Enter" 13 "\r" 0))))
  (should-error (romacs-agent-browser--presses "s-a") :type 'user-error))

(ert-deftest romacs-agent-browser-a-dialog-that-stops-an-act-is-told ()
  (should (equal (romacs-agent-browser--stopped-note '((4 . "x") (5 . "y")) "click" nil)
                 "A dialog interrupted fill 4; not done: fill 5, click"))
  (should (equal (romacs-agent-browser--stopped-note nil "click" nil) "A dialog interrupted click"))
  (should-not (romacs-agent-browser--stopped-note nil "click" t)))

(ert-deftest romacs-agent-browser-a-read-is-its-object ()
  (let ((read (romacs-agent-browser--read-object
               3 '(:loading t) '(:url "u" :title "T" :mutations 4 :quiet 9 :elements "0 link a" :next_from nil))))
    (should (equal (gethash "title" read) "T"))
    (should (eq (gethash "loading" read) t))
    (should (equal (gethash "elements" read) "0 link a"))
    (should (eq (gethash "next_from" read) :null))
    (should-not (gethash "quiet" read))))

(ert-deftest romacs-agent-browser-an-answer-says-what-changed ()
  (let ((before '(:url "u" :title "T" :mutations 4)))
    (should (equal (gethash "changed" (romacs-agent-browser--answer-object 3 nil '(:url "v" :mutations 9) nil nil before nil))
                   "url"))
    (should (equal (gethash "changed" (romacs-agent-browser--answer-object 3 nil '(:url "u" :mutations 9) nil nil before nil))
                   "content"))
    (should (equal (gethash "changed" (romacs-agent-browser--answer-object 3 nil '(:url "u" :mutations 4) nil nil before nil))
                   "nothing"))
    (should (equal (gethash "changed" (romacs-agent-browser--answer-object
                                       3 nil '(:url "u" :mutations 4 :token "b") nil nil (append '(:token "a") before) nil))
                   "content")))
  (let ((answer (romacs-agent-browser--answer-object 3 '(:url "s" :title "S") nil "n"
                                                     '(:questions ("alert: hi (accepted)") :opened (7) :downloads ("/d/a.pdf"))
                                                     nil '("1 text q = x"))))
    (should (equal (gethash "title" answer) "S"))
    (should (equal (gethash "note" answer) "n"))
    (should (equal (gethash "dialogs" answer) "alert: hi (accepted)"))
    (should (equal (gethash "opened" answer) [7]))
    (should (equal (gethash "downloads" answer) "/d/a.pdf"))
    (should (equal (gethash "fields" answer) "1 text q = x"))
    (should-not (gethash "changed" answer)))
  (should (string-prefix-p "The page is dead"
                           (gethash "note" (romacs-agent-browser--answer-object 3 '(:dead t) nil nil nil nil nil)))))

(ert-deftest romacs-agent-browser-a-hidden-page-answers-its-questions ()
  (should (romacs-agent-browser--question-answer '(:type alert) nil))
  (should (romacs-agent-browser--question-answer '(:type before-unload) nil))
  (should-not (romacs-agent-browser--question-answer '(:type confirm) nil))
  (should (romacs-agent-browser--question-answer '(:type confirm) "accept"))
  (should-not (romacs-agent-browser--question-answer '(:type prompt) "dismiss"))
  (should-not (romacs-agent-browser--question-answer '(:type permission) "accept"))
  (should (equal (romacs-agent-browser--question-line '(:type confirm :message "Sure?") nil) "confirm: Sure? (dismissed)")))

(ert-deftest romacs-agent-browser-a-watch-hears-its-page ()
  (let ((heard (lambda (watch &rest events)
                 (dolist (event events watch)
                   (setq watch (romacs-agent-browser--heard watch (car event) (cdr event)))))))
    (should-not (funcall heard nil '(state :loading nil)))
    (should (plist-get (funcall heard nil '(state :loading t)) :seen-loading))
    (should (plist-get (funcall heard nil '(state :loading t) '(state :loading nil)) :loaded))
    (should-not (plist-get (funcall heard nil '(load-finished) '(state :loading t)) :loaded))
    (should (plist-get (funcall heard nil '(load-failed)) :loaded))
    (should (plist-get (funcall heard '(:before (:url "a")) '(state :url "b")) :moved))
    (should-not (plist-get (funcall heard '(:before (:url "a")) '(state :url "a")) :moved))
    (should-not (plist-get (funcall heard '(:kind session) '(state :url "b")) :moved))
    (should-not (plist-get (funcall heard '(:before (:url "a")) '(state :loading t)) :moved))
    (should (plist-get (funcall heard nil '(popup :popup-page 9)) :popped))
    (should (eq (plist-get (funcall heard nil '(crashed)) :gone) 'crashed))
    (should (equal (plist-get (funcall heard nil '(prompt :message "Sure?")) :asked) "Sure?"))
    (should (equal (plist-get (funcall heard nil '(prompt :message "" :type alert)) :asked) "alert"))))

(ert-deftest romacs-agent-browser-a-wait-ends-on-its-load-or-its-deadline ()
  (let ((session '(:kind session :until 30 :until-start 30))
        (act '(:kind act :until 30 :until-start 2)))
    (should (eq (romacs-agent-browser--verdict session 1 nil) 'wait))
    (should (eq (romacs-agent-browser--verdict (append '(:loaded t) session) 1 nil) 'wait))
    (should (eq (romacs-agent-browser--verdict (append '(:loaded t) session) 1 t) 'done))
    (should (eq (romacs-agent-browser--verdict (append '(:loaded t :seen-loading t) session) 1 nil) 'done))
    (should (eq (romacs-agent-browser--verdict session 30 nil) 'late))
    (should (eq (romacs-agent-browser--verdict act 1 nil) 'wait))
    (should (eq (romacs-agent-browser--verdict act 2 nil) 'done))
    (should (eq (romacs-agent-browser--verdict (append '(:popped t) act) 1 nil) 'done))
    (should (eq (romacs-agent-browser--verdict (append '(:moved t) act) 1 nil) 'done))
    (should (eq (romacs-agent-browser--verdict (append '(:started t) act) 3 nil) 'extend))
    (should (eq (romacs-agent-browser--verdict (append '(:started t) act) 30 nil) 'late))
    (should (eq (romacs-agent-browser--verdict (append '(:started t :loaded t) act) 3 nil) 'done))
    (should (eq (romacs-agent-browser--verdict (append '(:gone closed) session) 1 nil) 'done))
    (should (eq (romacs-agent-browser--verdict (append '(:asked "?") act) 1 nil) 'done))
    (should (equal (romacs-agent-browser--note '(:gone closed) 'done) "The page closed"))
    (should (string-prefix-p "Still loading" (romacs-agent-browser--note nil 'late)))
    (should-not (romacs-agent-browser--note nil 'done))))

(ert-deftest romacs-agent-browser-route-keeps-its-document-through-load-events ()
  "A route can keep its document even when the browser reports a load."
  (let* ((before '(:url "https://a/x" :title "Old" :token "a"))
         (watch (list :before before :routes t :settle-by 10.0))
         (loaded (romacs-agent-browser--heard watch 'load-finished nil))
         (head '(:quiet 500 :url "https://a/y" :title "Old")))
    (should (= (romacs-agent-browser--settle loaded (append '(:token "a") head) 1.0) 1.1))
    (should (eq (romacs-agent-browser--settle loaded (append '(:token "b") head) 1.0) t))))

(ert-deftest romacs-agent-browser-route-waits-for-a-readable-head ()
  "A missed head read cannot settle a route before the existing deadline."
  (let* ((now (float-time))
         (watch (list 1 :kind 'act :routes t :moved t :settle-by (+ now 1.0))))
    (cl-letf (((symbol-function 'romacs-agent-browser--head) #'ignore)
              ((symbol-function 'romacs-agent-browser--reply) (lambda (&rest _) 'answered))
              ((symbol-function 'romacs-mcp-deferred-retime) #'ignore))
      (should-not (romacs-agent-browser--settled watch 'done now))
      (should (<= (plist-get (cdr watch) :deadline) (plist-get (cdr watch) :settle-by)))
      (setcdr watch (plist-put (cdr watch) :settle-by (- now 1.0)))
      (should (equal (romacs-agent-browser--settled watch 'done now) '(answered))))))

(ert-deftest romacs-agent-browser-an-answer-waits-for-its-page-to-settle ()
  (let ((watch '(:settle-by 10.0 :before (:title "Old" :url "https://a/x")))
        (routed '(:settle-by 10.0 :routes t :before (:title "Old" :url "https://a/x")))
        (loads '(:settle-by 10.0 :new-document t :before (:title "Old" :url "https://a/x" :token "a"))))
    (should (eq (romacs-agent-browser--settle watch '(:quiet 500 :url "https://a/y") 1.0) t))
    (should (= (romacs-agent-browser--settle watch '(:quiet 50 :url "https://a/x") 1.0) 1.1))
    (should (eq (romacs-agent-browser--settle watch '(:quiet 0 :url "https://a/x") 10.0) 'capped))
    (ert-info ("A routed page waits for its new title, a while")
      (should (= (romacs-agent-browser--settle routed '(:quiet 1000 :title "Old" :url "https://a/y") 1.0) 1.1))
      (should (eq (romacs-agent-browser--settle routed '(:quiet 1700 :title "Old" :url "https://a/y") 1.0) t))
      (should (eq (romacs-agent-browser--settle routed '(:quiet 500 :title "New" :url "https://a/y") 1.0) t))
      (should (eq (romacs-agent-browser--settle routed '(:quiet 500 :title "Old" :url "https://a/x#b") 1.0) t))
      (should (eq (romacs-agent-browser--settle (append '(:started t) routed)
                                                '(:quiet 500 :title "Old" :url "https://a/y") 1.0)
                  t)))
    (ert-info ("A document quiet since before the click (a router's) counts from the click")
      (let ((since (append '(:since 0.85) routed)))
        (should (= (romacs-agent-browser--settle since '(:quiet 5000 :title "Old" :url "https://a/y") 1.0) 1.1))
        (should (= (romacs-agent-browser--settle since '(:quiet 5000 :title "Old" :url "https://a/y") 2.0) 2.1))
        (should (eq (romacs-agent-browser--settle since '(:quiet 5000 :title "Old" :url "https://a/y") 2.6) t))
        (should (eq (romacs-agent-browser--settle since '(:quiet 5000 :title "New" :url "https://a/y") 1.1) t))
        (should (= (romacs-agent-browser--settle (append '(:since 0.95) watch) '(:quiet 5000 :url "https://a/y") 1.0)
                   1.1))))
    (ert-info ("A load that left the document as it was waits for a download")
      (should (= (romacs-agent-browser--settle loads '(:quiet 500 :url "https://a/x" :token "a") 1.0) 1.1))
      (should (eq (romacs-agent-browser--settle (append '(:downloaded t) loads) '(:quiet 500 :url "https://a/x" :token "a")
                                                1.0)
                  t))
      (should (eq (romacs-agent-browser--settle loads '(:quiet 500 :url "https://a/x" :token "b") 1.0) t))
      (should (= (romacs-agent-browser--settle '(:settle-by 10.0 :new-document t) '(:quiet 500 :url "about:blank") 1.0)
                 1.1)))
    (ert-info ("Only a load to another document can become a download")
      (should (romacs-agent-browser--new-document-p "https://a/y" "https://a/x"))
      (should (romacs-agent-browser--new-document-p "https://a/x" "https://a/x"))
      (should (romacs-agent-browser--new-document-p "https://a/y#b" "https://a/x"))
      (should-not (romacs-agent-browser--new-document-p "https://a/x#b" "https://a/x"))
      (should-not (romacs-agent-browser--new-document-p "about:blank" nil))
      (should-not (romacs-agent-browser--new-document-p nil "https://a/x")))
    (should (string-prefix-p "The page's title may be"
                             (romacs-agent-browser--settle-note routed '(:title "Old" :url "https://a/y"))))
    (should-not (romacs-agent-browser--settle-note routed '(:title "New" :url "https://a/y")))
    (should-not (romacs-agent-browser--settle-note watch '(:title "Old" :url "https://a/y")))))

(ert-deftest romacs-agent-browser-an-answer-reads-what-it-is-asked-or-a-new-documents-outline ()
  (should (equal (romacs-agent-browser--inline '(:kind session) nil nil)
                 (list :include "outline" :budget romacs-agent-browser--outline-budget)))
  (should (romacs-agent-browser--inline '(:kind act) "url" nil))
  (should-not (romacs-agent-browser--inline '(:kind act) "content" nil))
  (should (equal (plist-get (romacs-agent-browser--inline '(:kind act) "content" t) :include) "elements"))
  (should-not (romacs-agent-browser--inline '(:kind session :read none) nil nil))
  (should (equal (romacs-agent-browser--inline '(:kind act :read (:find "x")) "nothing" t) '(:find "x")))
  (let ((answer (romacs-agent-browser--with-read (romacs-mcp--object "page" 1 "note" "n")
                                                 '(:url "u" :token "t" :outline "0 @0 # A" :next nil :error "no-section"))))
    (should (equal (gethash "outline" answer) "0 @0 # A"))
    (should (eq (gethash "next" answer) :null))
    (should-not (gethash "token" answer))
    (should (string-prefix-p "n. No such section" (gethash "note" answer))))
  (let ((url (concat "https://a/" (make-string 900 ?x))))
    (should (= (length (romacs-agent-browser--clip-url url)) romacs-agent-browser--url-limit))
    (should (equal (romacs-agent-browser--clip-url "https://a") "https://a"))
    (should (equal (romacs-agent-browser--clip-url (concat "data:text/plain," (make-string 1185 ?x)))
                   "data:text/plain,\u2026(1.2 kB)"))
    (should (equal (romacs-agent-browser--clip-url "data:text/plain,hi") "data:text/plain,hi")))
  (should (equal (romacs-agent-browser--title "" '(:title "a.html")) "a.html"))
  (should (equal (romacs-agent-browser--title "T" '(:title "a.html")) "T"))
  (should (equal (romacs-agent-browser--mark-focus '("1 text A = x" "12 text B = y") "12 text B = y [focused]")
                 '("1 text A = x" "12 text B = y [focused]")))
  (should (equal (romacs-agent-browser--mark-focus '("1 text A = x") nil) '("1 text A = x")))
  (should (equal (romacs-agent-browser--question-line '(:type prompt :message "who?") t "Ada")
                 "prompt: who? (accepted: \"Ada\")"))
  (let ((options (romacs-agent-browser--read-options (romacs-mcp--object "section" "History" "limit" 99999) nil)))
    (should (equal (plist-get options :include) "text"))
    (should (= (plist-get options :textLimit) romacs-agent-browser--text-limit)))
  (should (eq (romacs-agent-browser--read-options (romacs-mcp--object "include" "none") "both") 'none))
  (should-not (romacs-agent-browser--read-options (romacs-mcp--object) nil))
  (should (equal (plist-get (romacs-agent-browser--read-options (romacs-mcp--object "find" "x" "word" t) nil) :word) t))
  (should-error (romacs-agent-browser--read-options (romacs-mcp--object "include" "all") nil) :type 'user-error))

(ert-deftest romacs-agent-browser-a-wait-never-spins-nor-asks-a-page-it-need-not ()
  "A wait looks again only past now: a session's at its load deadline
however its start deadline moved; a settling wait an event wakes early
asks the page nothing, nor one whose answer has a note; C-g answers."
  (let ((session '(:kind session :until 30.0 :until-start 5.0))
        (act '(:kind act :until 30.0 :until-start 5.0)))
    (should (= (romacs-agent-browser--wake-at session 'wait 10.0) 30.0))
    (should (= (romacs-agent-browser--wake-at act 'wait 1.0) 5.0))
    (should (= (romacs-agent-browser--wake-at act 'wait 10.0) 10.01))
    (should (= (romacs-agent-browser--wake-at act 'extend 10.0) 30.0)))
  (should (romacs-agent-browser--early-p '(:look-at 2.0) 1.0))
  (should-not (romacs-agent-browser--early-p '(:look-at 2.0) 2.0))
  (should-not (romacs-agent-browser--early-p '(:look-at 2.0 :gone closed) 1.0))
  (should-not (romacs-agent-browser--early-p '(:look-at 2.0 :asked "?") 1.0))
  (should-not (romacs-agent-browser--early-p (romacs-agent-browser--heard '(:look-at 2.0) 'download '(:download 1)) 1.0))
  (should-not (romacs-agent-browser--early-p '(:settle-by 9.0 :deadline 2.0) 1.0))
  (let ((asked 0))
    (cl-letf (((symbol-function 'romacs-agent-browser--head) (lambda (&rest _) (cl-incf asked) '(:quiet 0)))
              ((symbol-function 'romacs-agent-browser--state) (lambda (_) '(:url "u")))
              ((symbol-function 'romacs-mcp-deferred-retime) #'ignore))
      (let ((now (float-time)))
        (should-not (romacs-agent-browser--answer (list 1 :kind 'act :settle-by (+ now 9) :look-at (+ now 5)
                                                        :started t :loaded t :until (+ now 30))))
        (should (= asked 0))
        (let ((reloads (list 1 :kind 'act :settle-by (+ now 9) :look-at (+ now 0.1) :started t :until (+ now 30))))
          (should-not (romacs-agent-browser--answer reloads))
          (should-not (plist-get (cdr reloads) :look-at))
          (setcdr reloads (plist-put (cdr reloads) :loaded t))
          (should-not (romacs-agent-browser--answer reloads))
          (should (= asked 1)))
        (should (equal (gethash "note" (car (romacs-agent-browser--settled (list 1 :kind 'session :gone 'closed) 'done now)))
                       "The page closed"))
        (should (= asked 1))
        (let ((watch (list 1 :kind 'act :until (+ now 30) :until-start (- now 1))))
          (should-not (romacs-agent-browser--answer watch))
          (should (= asked 2))
          (should (> (plist-get (cdr watch) :deadline) now))))))
  (let* ((romacs-agent-browser--watches nil)
         (watch (list 1 :kind 'session :until (+ (float-time) 30) :until-start (+ (float-time) 30)))
         (deferred (progn (push watch romacs-agent-browser--watches)
                          (cl-letf (((symbol-function 'romacs-browser-load-ended) #'ignore)
                                    ((symbol-function 'romacs-mcp-deferred-retime) #'ignore))
                            (romacs-agent-browser--wait watch)))))
    (should (eq (car deferred) 'romacs-mcp--deferred))
    (cl-letf (((symbol-function 'romacs-agent-browser--answer) (lambda (_) (signal 'quit nil)))
              ((symbol-function 'romacs-agent-browser--state) (lambda (_) nil)))
      (should (string-match-p "C-g" (gethash "note" (car (funcall (nth 1 deferred)))))))
    (funcall (nth 3 deferred))
    (should-not romacs-agent-browser--watches)))

(ert-deftest romacs-agent-browser-only-what-may-load-waits-for-a-load ()
  (should (= (romacs-agent-browser--act-start "click" '(:loads t) nil) romacs-agent-browser--click-start))
  (should (= (romacs-agent-browser--act-start "click" '(:routes t) nil) romacs-agent-browser--click-start))
  (should (= (romacs-agent-browser--act-start "click" '(:downloads t) nil) romacs-agent-browser--click-start))
  (should (= (romacs-agent-browser--act-start "click" nil nil) 0))
  (should (= (romacs-agent-browser--act-start nil nil nil) 0))
  (should (= (romacs-agent-browser--act-start "click" nil t) romacs-agent-browser--question-start))
  (should (= (romacs-agent-browser--act-start "press" nil nil) romacs-agent-browser--press-start)))

(ert-deftest romacs-agent-browser-fill-is-advertised-as-pairs ()
  "Clients that read schemas as OpenAPI take an array of typed pairs, and
no list of types; the handler still takes an object."
  (let* ((schema (romacs-mcp--normalize-schema (romacs-agent-browser--schema
                                                `(("fill" . ,romacs-agent-browser--fill-schema)) nil)))
         (fill (gethash "fill" (gethash "properties" schema)))
         (pair (gethash "items" fill)))
    (should (equal (gethash "type" fill) "array"))
    (should (equal (gethash "type" pair) "array"))
    (should (= (gethash "minItems" pair) 2))
    (should (= (gethash "maxItems" pair) 2))
    (should (equal (mapcar (lambda (one) (gethash "type" one)) (gethash "anyOf" (gethash "items" pair)))
                   '("number" "string" "boolean")))))

(ert-deftest romacs-agent-browser-a-download-is-told-once-while-it-runs ()
  "Its id is forgotten once it ends or a page dies: a new browser counts
ids from 1 again."
  (let ((romacs-agent-browser--late (make-hash-table))
        (romacs-agent-browser--last (make-hash-table))
        (romacs-agent-browser--owners (make-hash-table))
        (romacs-agent-browser--downloads (make-hash-table))
        (romacs-agent-browser--watches nil))
    (puthash 6 "agent" romacs-agent-browser--owners)
    (romacs-agent-browser--hear 6 'download '(:download 1 :path "/d/a" :status progress))
    (romacs-agent-browser--hear 6 'download '(:download 1 :path "/d/a" :status complete))
    (should-not (gethash 1 romacs-agent-browser--downloads))
    (romacs-agent-browser--hear 6 'download '(:download 2 :path "/d/b" :status progress))
    (romacs-agent-browser--hear 6 'dead nil)
    (should (hash-table-empty-p romacs-agent-browser--downloads))
    (romacs-agent-browser--hear 6 'download '(:download 1 :path "/d/c" :status complete))
    (should (equal (gethash 6 romacs-agent-browser--late) '("download: /d/a" "download: /d/b" "download: /d/c")))))

(ert-deftest romacs-agent-browser-what-comes-late-is-told-apart ()
  "A page's events go to the answer a tool waits on it for; with none,
to its next answer, as what came after its last; the user's own pages
tell none."
  (let ((romacs-agent-browser--late (make-hash-table))
        (romacs-agent-browser--last (make-hash-table))
        (romacs-agent-browser--owners (make-hash-table))
        (romacs-agent-browser--downloads (make-hash-table))
        (romacs-agent-browser--watches nil))
    (romacs-agent-browser--hear 5 'popup '(:popup-page 9 :url "https://x"))
    (should-not (gethash 5 romacs-agent-browser--late))
    (puthash 6 "agent" romacs-agent-browser--owners)
    (puthash 6 "browser_act click 3" romacs-agent-browser--last)
    (romacs-agent-browser--hear 6 'popup '(:popup-page 10 :url "https://x"))
    (romacs-agent-browser--hear 6 'download '(:download 4 :path "/d/a"))
    (romacs-agent-browser--hear 6 'download '(:download 4 :path "/d/a" :status complete))
    (should (equal (gethash 6 romacs-agent-browser--late)
                   '("after browser_act click 3: opened page 10 https://x" "after browser_act click 3: download: /d/a")))
    (let ((watch (list 6 :kind 'act)))
      (push watch romacs-agent-browser--watches)
      (romacs-agent-browser--tell 6 :questions "alert: hi (accepted)")
      (should (equal (plist-get (cdr watch) :questions) '("alert: hi (accepted)"))))))

(ert-deftest romacs-agent-browser-reply-includes-events-during-read ()
  (let* ((romacs-agent-browser--watches nil)
         (romacs-agent-browser--late (make-hash-table))
         (romacs-agent-browser--last (make-hash-table))
         (watch (romacs-agent-browser--watch 6 'session nil :label "current")))
    (romacs-agent-browser--tell 6 :questions "first")
    (cl-letf (((symbol-function 'romacs-agent-browser--state) #'ignore)
              ((symbol-function 'romacs-browser-read)
               (lambda (page &rest _)
                 (romacs-agent-browser--tell page :questions "second")
                 (romacs-agent-browser--tell page :downloads "/d/a")
                 (romacs-agent-browser--tell page :opened '(7 . "u"))
                 '(:text "read"))))
      (let ((answer (romacs-agent-browser--reply watch '(:url "v") nil)))
        (should (equal (gethash "dialogs" answer) "first\nsecond"))
        (should (equal (gethash "downloads" answer) "/d/a"))
        (should (equal (gethash "page" (aref (gethash "opened" answer) 0)) 7))
        (should (equal (gethash "text" answer) "read"))
        (should (equal (gethash 6 romacs-agent-browser--last) "current"))))))

(ert-deftest romacs-agent-browser-retired-reply-leaves-late-events-during-read ()
  (let* ((romacs-agent-browser--watches nil)
         (romacs-agent-browser--late (make-hash-table))
         (romacs-agent-browser--last (make-hash-table))
         (watch (romacs-agent-browser--watch 6 'session nil :label "retired")))
    (puthash 6 "previous" romacs-agent-browser--last)
    (cl-letf (((symbol-function 'romacs-agent-browser--state) #'ignore)
              ((symbol-function 'romacs-browser-read)
               (lambda (page &rest _)
                 (romacs-agent-browser--unwatch watch)
                 (romacs-agent-browser--tell page :questions "later")
                 '(:text "read"))))
      (romacs-agent-browser--reply watch '(:url "v") nil)
      (should (equal (gethash 6 romacs-agent-browser--late) '("after previous: later")))
      (should (equal (gethash 6 romacs-agent-browser--last) "previous")))))

(ert-deftest romacs-agent-browser-idle-pages-are-the-unused ()
  (should (equal (romacs-agent-browser--idle '((1 . 0.0) (2 . 90.0)) 100.0 50) '(1))))

;;;; Journeys on the system's CEF

(defun romacs-agent-browser-tests--answer (result)
  "RESULT, a tool's value or deferred answer, once it is in."
  (if (not (eq (car-safe result) 'romacs-mcp--deferred))
      result
    (let ((until (+ (float-time) 40)) answer)
      (unwind-protect
          (while (not (setq answer (funcall (nth 1 result))))
            (when (> (float-time) until) (error "No answer"))
            (romacs--browser-dispatch)
            (sleep-for 0.02))
        (when (nth 3 result) (funcall (nth 3 result))))
      (car answer))))

(defun romacs-agent-browser-tests--until (predicate)
  "Whether PREDICATE holds within 10 seconds, the page events delivered
meanwhile."
  (let ((until (+ (float-time) 10)))
    (while (and (not (funcall predicate)) (< (float-time) until))
      (romacs--browser-dispatch)
      (sleep-for 0.05))
    (funcall predicate)))

(defun romacs-agent-browser-tests--call (function &rest pairs)
  "FUNCTION's answer to the arguments PAIRS make."
  (romacs-agent-browser-tests--answer (funcall function (apply #'romacs-mcp--object pairs))))

(defun romacs-agent-browser-tests--ref (lines regexp)
  "The ref of the first of LINES, elements lines, REGEXP matches."
  (let ((line (seq-find (lambda (line) (string-match-p regexp line)) (split-string (or lines "") "\n" t))))
    (and line (string-to-number line))))

(defun romacs-agent-browser-tests--value (page expression)
  "The value of EXPRESSION on PAGE."
  (gethash "value" (romacs-agent-browser-tests--call #'romacs-agent-browser--eval "page" page "expression" expression)))

(defmacro romacs-agent-browser-tests--on-cef (files &rest body)
  "Run BODY with `url', a function of a file's name, over FILES, an
alist (NAME . HTML), on the system's CEF; skip without it."
  (declare (indent 1))
  `(progn
     (unless (file-exists-p "/usr/lib/cef/libcef.so") (ert-skip "no CEF at /usr/lib/cef"))
     (unless (file-executable-p (expand-file-name "romacs-browser" invocation-directory)) (ert-skip "no browser helper"))
     (let* ((dir (make-temp-file "romacs-agent-browser" t))
            (url (lambda (name) (concat "file://" (expand-file-name name dir))))
            (romacs-browser-cef-path '("/usr/lib/cef")))
       (pcase-dolist (`(,name . ,html) ,files) (write-region html nil (expand-file-name name dir)))
       (unwind-protect (progn ,@body)
         (dolist (page (romacs-browser-pages))
           (when-let* ((buffer (romacs-agent-browser--buffer page))) (kill-buffer buffer)))
         (romacs-browser-shutdown)
         (romacs--browser-dispatch)
         (delete-directory dir t)))))

(ert-deftest romacs-agent-browser-upload-on-cef ()
  "Upload by ref even when a drop area hides its input."
  (romacs-agent-browser-tests--on-cef
      '(("upload.html" . "<title>Upload</title><p>Drop files</p><input hidden type=file accept='.txt'
onchange='document.title=this.files[0].name'><input type=file webkitdirectory><button>Other</button>")
        ("sample.txt" . "hello"))
    (let* ((open (romacs-agent-browser-tests--call #'romacs-agent-browser--open
                                                  "url" (funcall url "upload.html") "include" "elements"))
           (lines (gethash "elements" open))
           (file (expand-file-name "sample.txt" dir))
           (ref (romacs-agent-browser-tests--ref lines "file .*\\.txt"))
           (upload (lambda (id paths)
                     (romacs-agent-browser-tests--call #'romacs-agent-browser--act "page" (gethash "page" open)
                                                       "action" "upload" "ref" id "files" paths))))
      (should (natnump ref))
      (should-error (funcall upload ref ["relative.txt"]) :type 'user-error)
      (should-error (funcall upload (romacs-agent-browser-tests--ref lines "file .*directory") (vector file)))
      (should-error (funcall upload ref []) :type 'user-error)
      (should-error (funcall upload ref (vector dir)) :type 'user-error)
      (should-error (funcall upload ref (vector file file)))
      (should-error (funcall upload (romacs-agent-browser-tests--ref lines "button Other") (vector file)))
      (should (equal (gethash "title" (funcall upload ref (vector file))) "sample.txt")))))

(ert-deftest romacs-agent-browser-async-controls-on-cef ()
  "Wait for a busy region and find portalled choices and nested navigation."
  (romacs-agent-browser-tests--on-cef
      '(("busy.html" . "<title>App</title><nav><a href='/settings'>Settings<br>Manage account</a></nav>
<main aria-busy=true><div aria-haspopup=listbox aria-expanded=false hidden>Projects</div></main>
<script>setTimeout(()=>{document.querySelector('main').removeAttribute('aria-busy');
document.querySelector('div').hidden=false},450)</script>"))
    (let* ((open (romacs-agent-browser-tests--call #'romacs-agent-browser--open
                                                  "url" (funcall url "busy.html") "include" "elements"))
           (page (gethash "page" open))
           (find (lambda (words ms)
                   (romacs-agent-browser-tests--call #'romacs-agent-browser--snapshot
                                                     "page" page "find" words "include" "elements" "waitMs" ms))))
      (should (string-match-p "Projects" (gethash "elements" open)))
      (should (= 1 (gethash "elementCount" (funcall find "Manage account" 0))))
      (should-error (funcall find "Projects" -1) :type 'user-error)
      (should-error (funcall find "Projects" 10001) :type 'user-error)
      (romacs-agent-browser-tests--value
       page "setTimeout(()=>document.body.insertAdjacentHTML('beforeend',
'<div role=listbox><div role=option>Production</div></div>'),350)")
      (should (string-match-p "option Production" (gethash "elements" (funcall find "Production" 2000))))
      (should (eq t (gethash "timedOut" (funcall find "missing" 100)))))))

(defconst romacs-agent-browser-tests--one
  (concat "<!doctype html><title>One</title><main><h1>One</h1><p>first page, long enough to be the main part of "
          "this document, as a reader takes the part a page marks main for its text.</p>"
          "<div><h2>Section</h2><a href=\"#section\">edit</a></div><p>second words<a href=\"#n1\">[1]</a></p>"
          "<form action=\"two.html\"><input name=q aria-label=Query><input type=password name=pw value=secret123>"
          "<input type=time name=at aria-label=When><label><input type=checkbox name=c> Box</label>"
          "<select id=s aria-label=Fruit><option value=a>Apple</option><option value=b>Banana</option></select>"
          "<button>Send</button></form>"
          "<a href=\"two.html\">go two</a> <a href=\"two.html\">two again</a> "
          "<a href=\"two.html\" target=\"_blank\">pop</a>"
          "<a href=\"#\">Settings</a> <a href=\"#\">Log out</a> <input type=reset> "
          "<a href=\"one.html?routed\" onclick=\"event.preventDefault(); history.pushState({}, '', this.href); "
          "setTimeout(() => { document.title = 'Routed'; }, 300)\">route</a>"
          "<a href=\"data:text/plain,hello\" download=\"saved.txt\">save</a>"
          "<button type=button onclick=\"alert('hi')\">warn</button>"
          "<button type=button onclick=\"setTimeout(() => alert('late'), 600)\">later</button>"
          "<button type=button onclick=\"document.title = prompt('Name?', 'x') || 'none'\">name</button>"
          "<button type=button onclick=\"document.title = confirm('Sure?') ? 'yes' : 'no'\">ask</button>"
          "<div tabindex=0>1\n2\n3</div></main>"))

(ert-deftest romacs-agent-browser-a-gone-ref-finds-only-its-own-link-on-cef ()
  "A ref whose element is gone acts on nothing, but a link the page drew
again, the only one of its name and URL, on the page it was read on."
  (romacs-agent-browser-tests--on-cef
      `(("docs.html" . "<!doctype html><title>Docs</title><p>docs</p>")
        ("rows.html" . ,(concat "<!doctype html><title>Rows</title><main>"
                                "<div id=r1>one <button onclick=\"document.title = 'deleted 1'\">Delete</button></div>"
                                "<div id=r2>two <button onclick=\"document.title = 'deleted 2'\">Delete</button></div>"
                                "<p id=save><button onclick=\"document.title = 'saved'\">Save</button></p>"
                                "<p id=act><a href=\"#\" onclick=\"document.title = 'removed'\">Remove</a></p>"
                                "<p id=docs><a href=\"docs.html\">Docs</a></p></main>")))
    (let* ((page (gethash "page" (romacs-agent-browser-tests--call #'romacs-agent-browser--open "url" (funcall url "rows.html"))))
           (act (lambda (&rest pairs) (apply #'romacs-agent-browser-tests--call #'romacs-agent-browser--act "page" page pairs)))
           (lines (lambda () (gethash "elements" (romacs-agent-browser-tests--call #'romacs-agent-browser--snapshot
                                                                                 "page" page "include" "elements"))))
           (deletes (lambda (text) (mapcar #'string-to-number (seq-filter (lambda (line) (string-match-p "button Delete\\(?: (\\|$\\)" line))
                                                                           (split-string text "\n")))))
           (first-delete (car (funcall deletes (funcall lines))))
           (save (romacs-agent-browser-tests--ref (funcall lines) "button Save"))
           (remove (romacs-agent-browser-tests--ref (funcall lines) "link Remove"))
           (docs (romacs-agent-browser-tests--ref (funcall lines) "link Docs")))
      (should (natnump first-delete))
      (ert-info ("Of two buttons alike, the one gone is gone: its twin is not clicked")
        (romacs-agent-browser-tests--value page "document.getElementById('r1').remove()")
        (should-error (funcall act "action" "click" "ref" first-delete) :type 'user-error)
        (should (equal (romacs-agent-browser-tests--value page "document.title") "Rows")))
      (ert-info ("A button drawn again, the only one of its name, is gone too")
        (romacs-agent-browser-tests--value page "(() => { const p = document.getElementById('save'); \
p.innerHTML = p.innerHTML; return true; })()")
        (should-error (funcall act "action" "click" "ref" save) :type 'user-error)
        (should (equal (romacs-agent-browser-tests--value page "document.title") "Rows")))
      (ert-info ("A link that acts on its own page, drawn again, is gone too")
        (romacs-agent-browser-tests--value page "(() => { const p = document.getElementById('act'); \
p.innerHTML = p.innerHTML; return true; })()")
        (should-error (funcall act "action" "click" "ref" remove) :type 'user-error)
        (should (equal (romacs-agent-browser-tests--value page "document.title") "Rows")))
      (ert-info ("A unique link drawn again is found again")
        (romacs-agent-browser-tests--value page "(() => { const p = document.getElementById('docs'); \
p.innerHTML = p.innerHTML; return true; })()")
        (should (equal (gethash "title" (funcall act "action" "click" "ref" docs)) "Docs")))
      (romacs-agent-browser-tests--call #'romacs-agent-browser--navigate "page" page "go" "back")
      (let ((docs (romacs-agent-browser-tests--ref (funcall lines) "link Docs"))
            (delete (car (funcall deletes (funcall lines)))))
        (should (natnump delete))
        (ert-info ("A page a router drew anew has none of the refs before")
          (romacs-agent-browser-tests--value page "(() => { history.pushState({}, '', 'rows.html?other'); \
document.querySelector('main').innerHTML = '<button onclick=\"document.title = \\'wrong\\'\">Delete</button> \
<a href=\"docs.html\">Docs</a>'; return true; })()")
          (should-error (funcall act "action" "click" "ref" delete) :type 'user-error)
          (should-error (funcall act "action" "click" "ref" docs) :type 'user-error)
          (should (equal (romacs-agent-browser-tests--value page "document.title") "Rows")))))))

(ert-deftest romacs-agent-browser-reads-say-more-in-fewer-bytes-on-cef ()
  "find takes all its words, near each other, and gives only what include
asks; a section with no heading of its name is where its words occur
most; elements alike say their row; a ref never comes back with a new
document; a fill alone says its fields changed."
  (romacs-agent-browser-tests--on-cef
      `(("plain.html" . "<!doctype html><p>no title here</p>")
        ("find.html" . ,(concat "<!doctype html><title>Find</title><main><h1>Lisp</h1>"
                                "<p>Richard M. Stallman wrote Emacs.</p>"
                                "<h2>Dialects</h2><p>Scheme is a dialect. Scheme is small.</p>"
                                "<h2>Other</h2><p>Richard, alone, and a long way after him, as far as can be, Stallman.</p>"
                                "<p>py " (make-string 52 ?x) " documentation</p>"
                                "<ul><li>Item 1 <button>Delete</button></li><li>Item 2 <button>Delete</button></li></ul>"
                                "<a href=\"https://example.org/richard-stallman\">RMS</a> "
                                "<a href=\"data:text/html," (make-string 1200 ?x) "\">blob</a>"
                                "<input aria-label=Name>"
                                "<table><tr><td>Alice</td><td><input></td></tr>"
                                "<tr><td>Bob 😀</td><td><input></td></tr></table>"
                                "<span id=g1>First</span><span id=g2>Second</span><span id=h1>group</span>"
                                "<div aria-labelledby=\"g1 h1\"><button>Edit</button></div>"
                                "<div aria-labelledby=\"g2 h1\"><button>Edit</button></div></main>")))
    (let* ((page (gethash "page" (romacs-agent-browser-tests--call #'romacs-agent-browser--open "url" (funcall url "find.html"))))
           (snap (lambda (&rest pairs) (apply #'romacs-agent-browser-tests--call #'romacs-agent-browser--snapshot "page" page pairs)))
           (text (funcall snap "find" "richard stallman" "include" "text"))
           (elements (funcall snap "find" "richard stallman" "include" "elements"))
           (lines (gethash "elements" (funcall snap "include" "elements"))))
      (should (= (gethash "matchCount" text) 1))
      (should (string-match-p "\\`@[0-9]+ \\[0 Lisp\\] .*Richard M\\. Stallman" (gethash "matches" text)))
      (should-not (gethash "elements" text))
      (should (string-match-p "link RMS" (gethash "elements" elements)))
      (should-not (gethash "matches" elements))
      (let ((most (funcall snap "find" "stallman zebra" "include" "text")))
        (should (= (gethash "matchCount" most) 2))
        (should (string-match-p "\\`@[0-9]+ \\[0 Lisp\\] .*Stallman" (gethash "matches" most)))
        (should (equal (gethash "note" most) "No place has all 2 words near each other: these have 1 of them")))
      (let ((both (funcall snap "section" "small scheme" "find" "dialect zebra zebra" "include" "text")))
        (should (= (gethash "matchCount" both) 1))
        (should (string-match-p "occur most\\. No place has all 2 words" (gethash "note" both))))
      (should (equal (gethash "note" (funcall snap "find" "stallman stallman zebra" "include" "text"))
                     "No place has all 2 words near each other: these have 1 of them"))
      (let ((far (funcall snap "find" "py documentation" "include" "text")))
        (should (= (gethash "matchCount" far) 1))
        (should-not (gethash "note" far)))
      (should-not (gethash "note" text))
      (let ((part (funcall snap "section" "scheme")))
        (should (equal (gethash "section" part) "## Dialects"))
        (should (string-match-p "words occur most" (gethash "note" part))))
      (let ((none (funcall snap "section" "zebra")))
        (should (gethash "outline" none))
        (should (= (gethash "elementCount" none) 9)))
      (let ((blank (funcall snap "section" "   ")))
        (should (gethash "outline" blank))
        (should (string-match-p "No such section" (gethash "note" blank)))
        (should-not (gethash "section" blank)))
      (let ((spaces (funcall snap "find" "\u00a0\u2003")))
        (should (eql (gethash "matchCount" spaces) 0))
        (should (string-empty-p (or (gethash "elements" spaces) ""))))
      (should (string-match-p "[0-9]+ text (Alice) = $" lines))
      (should (string-match-p "[0-9]+ text (Bob 😀) = $" lines))
      (should (string-match-p "button Edit (First group)" lines))
      (should (string-match-p "button Edit (Second group)" lines))
      (should (string-match-p "button Delete (Item 1)" lines))
      (should (string-match-p "button Delete (Item 2)" lines))
      (should (string-match-p "link blob -> data:text/html,\u2026(1\\.2 kB)" lines))
      (let ((filled (romacs-agent-browser-tests--call #'romacs-agent-browser--act "page" page
                                                      "fill" (vector (vector (romacs-agent-browser-tests--ref lines "text Name") "Ada")))))
        (should (equal (gethash "changed" filled) "fields"))
        (should (string-match-p "text Name = Ada \\[focused\\]$" (gethash "fields" filled))))
      (let ((last (apply #'max (mapcar #'string-to-number (split-string lines "\n" t))))
            (old (romacs-agent-browser-tests--ref lines "link RMS")))
        (romacs-agent-browser-tests--call #'romacs-agent-browser--navigate "page" page "url" (funcall url "plain.html"))
        (let ((title (gethash "title" (romacs-agent-browser-tests--call #'romacs-agent-browser--snapshot "page" page
                                                                        "include" "outline"))))
          (should (equal title (gethash "title" (seq-find (lambda (p) (eql (gethash "page" p) page))
                                                          (gethash "pages" (romacs-agent-browser--pages nil))))))
          (should-not (string-empty-p title)))
        (romacs-agent-browser-tests--call #'romacs-agent-browser--navigate "page" page "url" (funcall url "find.html"))
        (should-error (romacs-agent-browser-tests--call #'romacs-agent-browser--act "page" page "action" "click" "ref" old)
                      :type 'user-error)
        (should (> (apply #'min (mapcar #'string-to-number
                                        (split-string (gethash "elements" (funcall snap "include" "elements")) "\n" t)))
                   last)))
      (let ((other (gethash "page" (romacs-agent-browser-tests--call #'romacs-agent-browser--open "url" (funcall url "plain.html"))))
            (mine (current-buffer)))
        (dolist (wrong (list (romacs-mcp--object "pages" (vector :null))
                             (romacs-mcp--object "pages" [])
                             (romacs-mcp--object "pages" (vector "1"))
                             (romacs-mcp--object "page" page "pages" (vector other))))
          (should-error (romacs-agent-browser--close wrong) :type 'user-error))
        (should (eq (current-buffer) mine))
        (should (romacs-agent-browser--buffer page))
        (should (romacs-agent-browser--buffer other))
        (should-error (romacs-agent-browser-tests--call #'romacs-agent-browser--close "pages" (vector page 999999))
                      :type 'user-error)
        (should (romacs-agent-browser--buffer page))
        (should (equal (gethash "pages" (romacs-agent-browser-tests--call #'romacs-agent-browser--close
                                                                          "pages" (vector page other page)))
                       (vector page other)))
        (should (buffer-live-p mine))
        (should (eq (current-buffer) mine))
        (should-not (romacs-agent-browser--buffer other))))))

(ert-deftest romacs-agent-browser-twins-say-their-card-on-cef ()
  "Controls that share a name say their card: the largest box they share
with no twin, by its heading, else its first other link, else its text,
cut short; one alone says nothing more.  find searches what they say,
so the right twin is one call away."
  (romacs-agent-browser-tests--on-cef
      `(("shop.html" . ,(let ((card (lambda (inside product)
                                      (format "<div class=card>%s<form><button type=button \
onclick=\"document.title = 'added %s'\">Add to cart</button></form></div>" inside product))))
                          (concat "<!doctype html><title>Shop</title><main><div class=grid>"
                                  (funcall card "<a href=\"wool.html\"><img alt=\"\" src=\"data:,\"></a>\
<div><h3><a href=\"wool.html\">Wool socks, 3 pairs</a></h3><span>12.99</span></div>" "wool")
                                  (funcall card "<div><h3>Cotton socks</h3></div>" "cotton")
                                  (funcall card "<a href=\"silk.html\">Silk socks</a>" "silk")
                                  (funcall card "<p>Linen socks</p>" "linen")
                                  (funcall card (format "<h3>%s</h3>" (make-string 80 ?z)) "long")
                                  "</div><button>Checkout</button>"
                                  "<div><div><div aria-label=Shipping><button>Edit</button></div></div>"
                                  "<div><div aria-label=Billing><button>Edit</button></div></div></div>"
                                  "<table><tr><td>Ann</td><td><input></td><td><input></td></tr>"
                                  "<tr><td>Ben</td><td><input></td><td><input></td></tr></table>"
                                  "<div><h2 style=\"display:none\">Hidden</h2><h2></h2><h3>Merino</h3><button>S</button></div>"
                                  "<div><p>Small Socks</p><button>S</button></div>"
                                  "<div><textarea>SECRET</textarea><button aria-label=Copy></button></div>"
                                  "<div><textarea>TOKEN</textarea><button aria-label=Copy></button></div>"
                                  "<article><h1>Guide</h1><div><h3>Step 1</h3><pre>foo</pre><button>Run</button></div>"
                                  "<div><h3>Step 2</h3><pre>bar</pre><button>Run</button></div></article>"
                                  "<ul><li><h2>Bookmarks</h2><div><a href=\"x.html\">Emacs Manual</a><button>Remove</button></div>"
                                  "<div><a href=\"y.html\">Org Manual</a><button>Remove</button></div></li></ul>"
                                  "<ol><li><span>3.16</span> <span>pre-release</span> <a href=\"d16.html\">Download</a> "
                                  "<a href=\"p826.html\">PEP 826</a></li><li><span>3.15</span> <span>bugfix</span> "
                                  "<a href=\"d15.html\">Download</a> <a href=\"p790.html\">PEP 790</a></li></ol>"
                                  "<ul><li><span>Published December 7, 2026 in Engineering and Infrastructure</span> "
                                  "<a href=\"a.html\">Rust parser</a> <button>Bookmark</button></li>"
                                  "<li><span>Published December 7, 2026 in Engineering and Infrastructure</span> "
                                  "<a href=\"b.html\">Zero-copy IO</a> <button>Bookmark</button></li></ul>"
                                  "<section><h2>Deals</h2><button>Subscribe</button></section></main>"
                                  "<footer><button>Subscribe</button></footer>"))))
    (let* ((page (gethash "page" (romacs-agent-browser-tests--call #'romacs-agent-browser--open "url" (funcall url "shop.html"))))
           (snap (lambda (&rest pairs) (apply #'romacs-agent-browser-tests--call #'romacs-agent-browser--snapshot "page" page pairs)))
           (lines (gethash "elements" (funcall snap "include" "elements"))))
      (dolist (product '("Wool socks, 3 pairs" "Cotton socks" "Silk socks" "Linen socks"))
        (should (string-match-p (format "^[0-9]+ button Add to cart (%s)$" (regexp-quote product)) lines)))
      (should (string-match-p (format "^[0-9]+ button Add to cart (%s\u2026)$" (make-string 59 ?z)) lines))
      (should (string-match-p "^[0-9]+ button Checkout$" lines))
      (should (string-match-p "^[0-9]+ button Edit (Shipping)$" lines))
      (should (string-match-p "^[0-9]+ button Edit (Billing)$" lines))
      (should (= (cl-count-if (lambda (line) (string-match-p "text (Ann) = $" line)) (split-string lines "\n")) 2))
      (should (= (cl-count-if (lambda (line) (string-match-p "text (Ben) = $" line)) (split-string lines "\n")) 2))
      (should (string-match-p "^[0-9]+ button S (Merino)$" lines))
      (should (string-match-p "^[0-9]+ button S (Small Socks)$" lines))
      (should-not (string-match-p "button Copy (" lines))
      (should (string-match-p "^[0-9]+ button Subscribe (Deals)$" lines))
      (should (string-match-p "^[0-9]+ link Download (3\\.16 pre-release PEP 826) -> " lines))
      (should (string-match-p "^[0-9]+ link Download (3\\.15 bugfix PEP 790) -> " lines))
      (should (string-match-p "^[0-9]+ button Bookmark (Rust parser)$" lines))
      (should (string-match-p "^[0-9]+ button Bookmark (Zero-copy IO)$" lines))
      (should (string-match-p "^[0-9]+ button Run (Step 1)$" lines))
      (should (string-match-p "^[0-9]+ button Run (Step 2)$" lines))
      (should (string-match-p "^[0-9]+ button Remove (Emacs Manual)$" lines))
      (should (string-match-p "^[0-9]+ button Remove (Org Manual)$" lines))
      (should (equal (length (split-string (gethash "elements" (funcall snap "find" "ann" "include" "elements")) "\n" t)) 2))
      (should (string-match-p "^[0-9]+ link Wool socks, 3 pairs -> [^(]*$" lines))
      (let ((cotton (gethash "elements" (funcall snap "find" "cotton cart" "include" "elements"))))
        (should (string-match-p "\\`[0-9]+ button Add to cart (Cotton socks)\\'" cotton))
        (should (equal (gethash "title" (romacs-agent-browser-tests--call #'romacs-agent-browser--act "page" page
                                                                          "action" "click" "ref" (string-to-number cotton)))
                       "added cotton"))))))

(ert-deftest romacs-agent-browser-dialogs-come-first-on-cef ()
  "An act that opens a dialog says so and lists the dialog's elements
first; a change of state alone is a change; a button the page draws
again, in a dialog or known by its card, is found again."
  (romacs-agent-browser-tests--on-cef
      `(("shop.html" . ,(concat "<!doctype html><title>Shop</title><main>"
                                "<div><h3>Wool</h3><button type=button onclick=\"buy(this, 'wool')\">Add</button></div>"
                                "<div><h3>Silk</h3><button type=button onclick=\"buy(this, 'silk')\">Add</button></div>"
                                "<button type=button onclick=\"this.classList.toggle('on')\">Mark</button>"
                                "<button type=button onclick=\"document.getElementById('d').showModal()\">Choose size</button>"
                                "<button type=button class=x onclick=\"this.className = this.className\">Noop</button>"
                                "</main><dialog id=d aria-label=Size><button type=button onclick=\"pick()\">M</button>"
                                "<div id=cart><button type=button onclick=\"add()\">Add to cart</button></div>"
                                "<button type=button onclick=\"swap()\">Swap</button></dialog>"
                                "<div role=dialog aria-label=\"Live chat\"><button type=button>Ask support</button></div>"
                                "<script>let size = '', bought = 0;"
                                "function add() { document.title = 'added ' + size; }"
                                "function swap() { const d = document.querySelector('dialog[open]'); d.close(); d.remove();"
                                " const n = document.createElement('dialog'); n.setAttribute('aria-label', 'Size');"
                                " n.innerHTML = '<button type=button onclick=\"document.title = 1\">Add to cart</button>"
                                "<button type=button onclick=\"swap()\">Swap</button>';"
                                " document.body.append(n); n.showModal(); }"
                                "function pick() { size = 'M'; const cart = document.getElementById('cart');"
                                " cart.innerHTML = cart.innerHTML; }"
                                "function buy(button, what) { const card = button.parentElement;"
                                " card.innerHTML = card.innerHTML; document.title = what + ' ' + ++bought; }</script>")))
    (let* ((page (gethash "page" (romacs-agent-browser-tests--call #'romacs-agent-browser--open "url" (funcall url "shop.html"))))
           (act (lambda (&rest pairs) (apply #'romacs-agent-browser-tests--call #'romacs-agent-browser--act "page" page pairs)))
           (lines (gethash "elements" (romacs-agent-browser-tests--call #'romacs-agent-browser--snapshot
                                                                         "page" page "include" "elements")))
           (wool (romacs-agent-browser-tests--ref lines "button Add (Wool)")))
      (should (equal (gethash "changed" (funcall act "action" "click" "ref" (romacs-agent-browser-tests--ref lines "button Mark")))
                     "content"))
      (should (equal (gethash "changed" (funcall act "action" "click" "ref" (romacs-agent-browser-tests--ref lines "button Noop")))
                     "nothing"))
      (should (equal (gethash "title" (funcall act "action" "click" "ref" wool)) "wool 1"))
      (should (equal (gethash "title" (funcall act "action" "click" "ref" wool)) "wool 2"))
      (let* ((opened (funcall act "action" "click" "ref" (romacs-agent-browser-tests--ref lines "button Choose size")))
             (shown (gethash "elements" opened))
             (add (romacs-agent-browser-tests--ref shown "button Add to cart")))
        (should (equal (gethash "changed" opened) "content"))
        (should (equal (gethash "dialog" opened) "Size"))
        (should (string-match-p "\\`[0-9]+ button M \\[focused\\]\n[0-9]+ button Add to cart\n" shown))
        (funcall act "action" "click" "ref" (romacs-agent-browser-tests--ref shown "button M"))
        (should (equal (gethash "title" (funcall act "action" "click" "ref" add)) "added M"))
        (let ((swapped (funcall act "action" "click" "ref" (romacs-agent-browser-tests--ref shown "button Swap")
                                "include" "none")))
          (should (equal (gethash "dialog" swapped) "Size"))
          (should-not (gethash "elements" swapped))
          (should-error (funcall act "action" "click" "ref" add) :type 'user-error)
          (should (equal (romacs-agent-browser-tests--value page "document.title") "added M")))
        (let* ((swap (romacs-agent-browser-tests--ref
                      (gethash "elements" (romacs-agent-browser-tests--call #'romacs-agent-browser--snapshot "page" page
                                                                            "find" "swap" "include" "elements"))
                      "button Swap"))
               (again (funcall act "action" "click" "ref" swap)))
          (should (equal (gethash "dialog" again) "Size"))
          (should (string-match-p "\\`[0-9]+ button Add to cart" (gethash "elements" again))))))))

(ert-deftest romacs-agent-browser-journey-on-cef ()
  "An agent's journey on its hidden page; no question of its page reaches
the user's dialogs, which in batch answer unasked and tell nothing, so
the test records each that would be asked."
  (let ((asked nil))
    (cl-letf (((symbol-function 'romacs-browser-dialogs--settle)
               (lambda (page plist) (push (list page (plist-get plist :type) (plist-get plist :message)) asked))))
      (romacs-agent-browser-tests--journey))
    (should-not asked)))

(defun romacs-agent-browser-tests--journey ()
  "The journey `romacs-agent-browser-journey-on-cef' takes."
  (romacs-agent-browser-tests--on-cef
      `(("two.html" . "<!doctype html><title>Two</title><p>second page</p><a href=\"one.html\">home</a>")
        ("alert.html" . "<!doctype html><title>Alerted</title><script>alert('loading')</script><p>after</p>")
        ("blob.html" . ,(concat "<!doctype html><title>Blob</title><main><h1>Blob</h1><div><div>1<br>2<br>3</div>"
                                "<div>fn alpha_function() {}</div><textarea readonly aria-readonly=true>"
                                "fn alpha_function() {}\nfn beta_function() {}\nfn gamma_function() {}</textarea></div></main>"))
        ("terms.html" . ,(concat "<!doctype html><title>Terms</title><div><h1>Terms</h1><p>Permission is hereby granted</p>"
                                 "<h2>More</h2><p>prose here</p><textarea readonly>Permission is hereby granted\nto all</textarea>"
                                 "<textarea readonly>ab\ncd</textarea></div>"))
        ("bounce.html" . "<!doctype html><title>Bounce</title><script>onload = () => setTimeout(() => { location.href = 'two.html'; }, 50)</script>")
        ("one.html" . ,romacs-agent-browser-tests--one))
    (let* ((opened (romacs-agent-browser-tests--call #'romacs-agent-browser--open "url" (funcall url "one.html")))
           (page (gethash "page" opened))
           (act (lambda (&rest pairs) (apply #'romacs-agent-browser-tests--call #'romacs-agent-browser--act "page" page pairs))))
      (should (equal (gethash "title" opened) "One"))
      (should (string-match-p "^1 @[0-9]+ ## Section$" (gethash "outline" opened)))
      (let ((listed (seq-find (lambda (p) (eql (gethash "page" p) page))
                              (gethash "pages" (romacs-agent-browser--pages nil)))))
        (should (eq (gethash "mine" listed) t))
        (should (eq (gethash "hidden" listed) t)))
      (let* ((read (romacs-agent-browser-tests--call #'romacs-agent-browser--snapshot "page" page))
             (lines (gethash "elements" read))
             (field (romacs-agent-browser-tests--ref lines "text Query")))
        (should (string-match-p "^## Section$" (gethash "text" read)))
        (should-not (string-match-p "Section edit\\|Sectionedit" (gethash "text" read)))
        (should-not (string-match-p "secret123\\|\\[1\\]\\|tabindex\\|clickable" lines))
        (should (string-match-p "link go two -> " lines))
        (should-not (string-match-p "two again" lines))
        (should (string-match-p "link pop -> " lines))
        (should (string-match-p "link Settings -> " lines))
        (should (string-match-p "link Log out -> " lines))
        (should (string-match-p "reset Reset" lines))
        (should (string-match-p "^[0-9]+ @[0-9]+ ## Section$"
                                (gethash "outline" (romacs-agent-browser-tests--call #'romacs-agent-browser--snapshot
                                                                                     "page" page "include" "outline"))))
        (let ((found (romacs-agent-browser-tests--call #'romacs-agent-browser--snapshot "page" page "find" "second")))
          (should (= (gethash "matchCount" found) 1))
          (should (string-match-p "second words" (gethash "matches" found))))
        (should (= (gethash "matchCount" (romacs-agent-browser-tests--call #'romacs-agent-browser--snapshot
                                                                           "page" page "find" "secon" "word" t))
                   0))
        (let* ((all (romacs-agent-browser-tests--call #'romacs-agent-browser--snapshot "page" page "find" "e"))
               (rest (romacs-agent-browser-tests--call #'romacs-agent-browser--snapshot "page" page "find" "e"
                                                       "offset" (gethash "next" all))))
          (should (> (gethash "matchCount" all) romacs-agent-browser--match-limit))
          (should (string-prefix-p (format "@%d " (gethash "next" all)) (gethash "matches" rest))))
        (let ((part (romacs-agent-browser-tests--call #'romacs-agent-browser--snapshot "page" page "section" "section" "limit" 12)))
          (should (equal (gethash "section" part) "## Section"))
          (should (equal (gethash "text" part) "## Section\ne"))
          (should (gethash "next" part)))
        (let ((filled (funcall act "fill" (vector (vector field "hello")
                                                  (vector (romacs-agent-browser-tests--ref lines "time When") "19:30")
                                                  (vector (romacs-agent-browser-tests--ref lines "checkbox Box") t)
                                                  (vector (romacs-agent-browser-tests--ref lines "select Fruit") "Banana")))))
          (should (equal (split-string (gethash "fields" filled) "\n")
                         (list (format "%d text Query = hello [focused]" field)
                               (format "%d time When = 19:30" (romacs-agent-browser-tests--ref lines "time When"))
                               (format "%d checkbox Box [x]" (romacs-agent-browser-tests--ref lines "checkbox Box"))
                               (format "%d select Fruit = Banana {Apple|Banana}" (romacs-agent-browser-tests--ref lines "select Fruit")))))
          (should (equal (romacs-agent-browser-tests--value page "document.querySelector('#s').value") "b")))
        (let ((filled (funcall act "fill" (vector (vector (romacs-agent-browser-tests--ref lines "checkbox Box") :false)
                                                  (vector field "again")))))
          (should (equal (split-string (gethash "fields" filled) "\n")
                         (list (format "%d checkbox Box [ ]" (romacs-agent-browser-tests--ref lines "checkbox Box"))
                               (format "%d text Query = again [focused]" field)))))
        (should-error (funcall act "fill" (vector (vector field t))) :type 'user-error)
        (funcall act "action" "type" "ref" field "text" "")
        (should (equal (romacs-agent-browser-tests--value page "document.forms[0].q.value") ""))
        (funcall act "action" "type" "ref" field "text" "hello")
        (let ((warned (funcall act "action" "click" "ref" (romacs-agent-browser-tests--ref lines "button warn"))))
          (should (equal (gethash "dialogs" warned) "alert: hi (accepted)"))
          (should-not (gethash "note" warned)))
        (let ((later (romacs-agent-browser-tests--ref lines "button later")))
          (should-not (gethash "dialogs" (funcall act "action" "click" "ref" later)))
          (should (romacs-agent-browser-tests--until (lambda () (gethash page romacs-agent-browser--late))))
          (should (equal (gethash "earlier" (romacs-agent-browser-tests--call #'romacs-agent-browser--snapshot
                                                                              "page" page "include" "outline"))
                         (format "after browser_act click %d: alert: late (accepted)" later)))
          (should-not (gethash page romacs-agent-browser--late)))
        (let ((named (funcall act "action" "click" "ref" (romacs-agent-browser-tests--ref lines "button name")
                              "dialog" "accept" "text" "Ada")))
          (should (equal (gethash "title" named) "Ada"))
          (should (equal (gethash "dialogs" named) "prompt: Name? (accepted: \"Ada\")")))
        (let ((pressed (funcall act "action" "press" "text" "TAB")))
          (should (string-match-p "\\[focused\\]$" (gethash "focus" pressed))))
        (let ((routed (funcall act "action" "click" "ref" (romacs-agent-browser-tests--ref lines "link route"))))
          (should (equal (gethash "title" routed) "Routed"))
          (should (equal (gethash "changed" routed) "url")))
        (let* ((romacs-browser-download-directory (expand-file-name "saved/" dir))
               (romacs-browser-download-prompt t)
               (saved (funcall act "action" "click" "ref" (romacs-agent-browser-tests--ref lines "link save"))))
          (should (equal (gethash "downloads" saved) (expand-file-name "saved/saved.txt" dir)))
          (should (romacs-agent-browser-tests--until
                   (lambda () (file-exists-p (expand-file-name "saved/saved.txt" dir)))))
          (let ((fetched (romacs-agent-browser-tests--call #'romacs-agent-browser--navigate
                                                           "page" page "url" "data:application/octet-stream,bytes")))
            (should (string-prefix-p (expand-file-name "saved/" dir) (gethash "downloads" fetched)))
            (should-not (gethash "earlier" fetched))))
        (let ((asked (funcall act "action" "click" "ref" (romacs-agent-browser-tests--ref lines "button ask") "dialog" "accept")))
          (should (equal (gethash "dialogs" asked) "confirm: Sure? (accepted)"))
          (should (equal (gethash "title" asked) "yes")))
        (let* ((popped (funcall act "action" "click" "ref" (romacs-agent-browser-tests--ref lines "link pop")))
               (popup (gethash "page" (aref (gethash "opened" popped) 0))))
          (should (string-match-p "two.html$" (gethash "url" (aref (gethash "opened" popped) 0))))
          (should (equal (gethash "title" popped) "yes"))
          (should (gethash popup romacs-agent-browser--opened)))
        ;; A page the session hides holds the browser's own keys: a press is no such key.
        (romacs-browser--hidden page t)
        (let ((pressed (funcall act "action" "press" "ref" field "text" "RET")))
          (should (equal (gethash "title" pressed) "Two"))
          (should (equal (gethash "changed" pressed) "url"))
          (should (string-match-p "two.html\\?q=hello" (gethash "url" pressed)))
          (should (string-match-p "^0 @0 # \\|^$" (or (gethash "outline" pressed) "")))))
      ;; Back restores the document as it was, or loads it again.
      (should (member (gethash "title" (romacs-agent-browser-tests--call #'romacs-agent-browser--navigate "page" page "go" "back"))
                      '("yes" "One")))
      (let ((lines (gethash "elements" (romacs-agent-browser-tests--call #'romacs-agent-browser--snapshot
                                                                         "page" page "include" "elements"))))
        (should (equal (gethash "title" (funcall act "action" "click" "ref" (romacs-agent-browser-tests--ref lines "button Send")))
                       "Two")))
      (let ((lines (gethash "elements" (romacs-agent-browser-tests--call #'romacs-agent-browser--snapshot "page" page "find" "home"))))
        (let ((home (funcall act "action" "click" "ref" (romacs-agent-browser-tests--ref lines "link home") "find" "second")))
          (should (equal (gethash "title" home) "One"))
          (should (= (gethash "matchCount" home) 1))))
      (let* ((start (float-time))
             (bounced (romacs-agent-browser-tests--call #'romacs-agent-browser--navigate "page" page "url" (funcall url "bounce.html"))))
        (should (member (gethash "title" bounced) '("Bounce" "Two")))
        (should (< (- (float-time) start) 5)))
      (let ((alerted (romacs-agent-browser-tests--call #'romacs-agent-browser--navigate "page" page "url" (funcall url "alert.html"))))
        (should (equal (gethash "title" alerted) "Alerted"))
        (should (equal (gethash "dialogs" alerted) "alert: loading (accepted)"))
        (should-not romacs-browser-dialogs--queue))
      (let ((text (gethash "text" (romacs-agent-browser-tests--call #'romacs-agent-browser--navigate "page" page
                                                                    "url" (funcall url "blob.html") "include" "text"))))
        (should (string-match-p "fn gamma_function" text))
        (should (= (length (split-string text "fn alpha_function")) 2)))
      (let ((text (gethash "text" (romacs-agent-browser-tests--call #'romacs-agent-browser--navigate "page" page
                                                                    "url" (funcall url "terms.html") "include" "text"))))
        (should (string-match-p "^# Terms$" text))
        (should (string-match-p "^## More$" text))
        (should (string-match-p "prose here" text))
        (should (string-match-p "ab\ncd" text)))
      (let ((shot (gethash "path" (romacs-agent-browser-tests--call #'romacs-agent-browser--screenshot "page" page))))
        (should (file-exists-p shot))
        (delete-file shot))
      (romacs-agent-browser-tests--call #'romacs-agent-browser--close "page" page)
      (should (romacs-agent-browser-tests--until
               (lambda () (not (seq-find (lambda (key) (eql (car key) page)) (hash-table-keys romacs-browser--worlds))))))
      (should-not (romacs-agent-browser--buffer page))
      (should-not (gethash page romacs-agent-browser--opened)))))

(ert-deftest romacs-agent-browser-show-keeps-the-refs-on-cef ()
  (romacs-agent-browser-tests--on-cef '(("one.html" . "<!doctype html><title>One</title><input aria-label=Q>"))
    (let* ((page (gethash "page" (romacs-agent-browser-tests--call #'romacs-agent-browser--open "url" (funcall url "one.html"))))
           (lines (gethash "elements" (romacs-agent-browser-tests--call #'romacs-agent-browser--snapshot "page" page))))
      (romacs-agent-browser-tests--call #'romacs-agent-browser--show-tool "page" page)
      (should (eq (buffer-local-value 'major-mode (romacs-agent-browser--buffer page)) 'romacs-browser-mode))
      (should-not (string-prefix-p " " (buffer-name (romacs-agent-browser--buffer page))))
      (should-not (gethash page romacs-agent-browser--opened))
      (romacs-agent-browser-tests--call #'romacs-agent-browser--act "page" page "action" "type"
                                        "ref" (romacs-agent-browser-tests--ref lines "text Q") "text" "kept")
      (should (equal (romacs-agent-browser-tests--value page "document.querySelector('input').value") "kept")))))

(provide 'romacs-agent-browser-tests)
;;; romacs-agent-browser-tests.el ends here
