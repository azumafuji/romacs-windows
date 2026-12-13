;;; romacs-evil-agent-tests.el --- Vim keys in agent chats  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later

(require 'cl-lib)
(require 'ert)
(require 'romacs-mcp)

(let ((romacs-mcp-call-function romacs-mcp-call-function)
      (romacs-mcp-tools (copy-alist romacs-mcp-tools)))
  (require 'romacs-agent)
  (require 'romacs-agent-agy)
  (require 'romacs-agent-log)
  (require 'romacs-agent-composer))
(require 'romacs-editing-style)

;; Loaded by the tests that use it: Evil stays out of an Emacs-style session.
(declare-function romacs-evil-agent-enable "romacs-evil-agent" (&optional preserve))
(declare-function romacs-evil-agent-disable "romacs-evil-agent" ())
(defvar romacs-agent-log-navigation-predicate)
(defvar romacs-evil-agent-chat-mode)
(defvar romacs-evil-agent-composer-mode)
(defvar evil-state)
(defvar evil-previous-state)
(defvar evil-repeat-ring)
(defvar romacs-evil-agent--actions)

(defun romacs-evil-agent-tests--chat (floating)
  "A chat buffer, FLOATING or inline, with a transcript, an approval and a plan."
  (cl-letf (((symbol-function 'romacs-agent-composer-active-p) (lambda () floating)))
    (let ((chat (generate-new-buffer " *evil-agent-chat*")))
      (with-current-buffer chat
        (romacs-agent-log-mode)
        (setq romacs-agent-log--session
              (romacs-agent--make :id "evil-1" :harness 'agy :provider "agy" :state 'idle
                                  :caught-up t :options '(:mode "auto")))
        (let ((inhibit-read-only t))
          (insert (propertize "The reply, word by word.\n" 'keymap romacs-agent-log-transcript-map)
                  (propertize "Allow Bash?\n" 'keymap romacs-agent-log-ask-map)
                  (propertize "The plan.\n" 'keymap romacs-agent-log-plan-map)))
        (setq romacs-agent-log--end (point-marker)
              romacs-agent-log--input (point-marker))
        (goto-char (point-min)))
      chat)))

(defmacro romacs-evil-agent-tests--with-style (&rest body)
  "Run BODY with the Vim style and agent keys on, restoring both after."
  (declare (indent 0) (debug t))
  `(let ((transcript (copy-keymap romacs-agent-log-transcript-map))
         (ask (copy-keymap romacs-agent-log-ask-map))
         (buffers nil))
     (require 'romacs-evil-agent)
     (unwind-protect
         (progn
           (romacs-set-editing-style 'vim)
           ,@body)
       (romacs-set-editing-style 'emacs)
       (should (equal romacs-agent-log-transcript-map transcript))
       (should (equal romacs-agent-log-ask-map ask))
       (mapc #'kill-buffer (seq-filter #'buffer-live-p buffers)))))

(defmacro romacs-evil-agent-tests--with-fake-agent (&rest body)
  "Run BODY with a fresh dot-repeat ring and fake agent responders.
Each answer, message and plan proceeded with is pushed to `actions';
the requests in `pending' wait on the user.  Nothing reaches an agent."
  (declare (indent 0) (debug t))
  `(let ((actions nil)
         (pending (make-hash-table :test #'equal))
         (evil-repeat-ring (make-ring 10)))
     (cl-letf (((symbol-function 'romacs-agent-log-source-approvals)
                (lambda (_source _session) pending))
               ((symbol-function 'romacs-agent-log-source-respond)
                (lambda (_source _session id allow reason)
                  (push (list id allow reason) actions)
                  (remhash id pending)))
               ((symbol-function 'romacs-agent-log--submit)
                (lambda (kind) (push kind actions)))
               ((symbol-function 'romacs-agent-proceed)
                (lambda (_id seq) (push (list 'proceed seq) actions)))
               ((symbol-function 'romacs-agent-respond)
                (lambda (&rest _) (error "Real responder called")))
               ((symbol-function 'make-network-process)
                (lambda (&rest _) (error "Network process called")))
               ((symbol-function 'romacs-input-fit) #'ignore))
       ,@body)))

(defun romacs-evil-agent-tests--ask (chat &rest ids)
  "Add approval blocks IDS to CHAT's transcript."
  (with-current-buffer chat
    (set-marker-insertion-type romacs-agent-log--end t)
    (dolist (id ids)
      (romacs-agent-log--ask-block (list :type 'approval :tool "Open" :request-id id)))))

(defun romacs-evil-agent-tests--goto-ask (id)
  "Move point to the start of approval ID's block."
  (goto-char (romacs-agent-log-ask-start (romacs-agent-log--ask-of id))))

(defun romacs-evil-agent-tests--dot ()
  "Press `.', ignoring the error an empty ring or a refused action raises."
  (condition-case nil (execute-kbd-macro ".") (error nil)))

(defun romacs-evil-agent-tests--at (buffer text)
  "Show BUFFER selected with point at the start of TEXT."
  (switch-to-buffer buffer)
  (goto-char (point-min))
  (search-forward text)
  (goto-char (match-beginning 0)))

(ert-deftest romacs-evil-agent-emacs-style-keeps-chat-keys ()
  (should-not (bound-and-true-p romacs-agent-log-navigation-predicate))
  (let ((chat (romacs-evil-agent-tests--chat t)))
    (unwind-protect
        (with-current-buffer chat
          (romacs-evil-agent-tests--at chat "reply")
          (should (eq (key-binding "g") 'romacs-agent-log-composer))
          (should (eq (key-binding " ") 'scroll-up-command))
          (should (string-match-p "type or g to resume"
                                  (romacs-agent-composer--draft-pill "draft"))))
      (kill-buffer chat))))

(ert-deftest romacs-evil-agent-transcript-is-a-vim-view ()
  (romacs-evil-agent-tests--with-style
    (let ((chat (romacs-evil-agent-tests--chat t)))
      (push chat buffers)
      (romacs-evil-agent-tests--at chat "reply")
      (should romacs-evil-agent-chat-mode)
      (should (eq evil-state 'normal))
      (should (eq (key-binding "gg") 'evil-goto-first-line))
      (should (eq (key-binding "G") 'evil-goto-line))
      (should (eq (key-binding "j") 'evil-next-line))
      (should (eq (key-binding "w") 'evil-forward-word-begin))
      (should (eq (key-binding "/") 'evil-search-forward))
      (should (eq (key-binding "n") 'evil-search-next))
      (should (eq (key-binding " ff") 'find-file))
      (should (eq (key-binding "i") 'romacs-agent-log-composer))
      (should (eq (key-binding "a") 'romacs-agent-log-composer))
      (should (eq (key-binding (kbd "RET")) 'romacs-agent-log-open))
      (should (eq (key-binding (kbd "C-c C-c")) 'romacs-agent-log-interrupt))
      (should (string-match-p "· i to resume"
                              (romacs-agent-composer--draft-pill
                               "draft" nil romacs-agent-composer-resume-hint)))
      (execute-kbd-macro "wwvey")
      (should (equal (current-kill 0) "word"))
      (execute-kbd-macro "G")
      (should (= (point) (line-beginning-position)))
      (evil-emacs-state)
      (romacs-evil-agent-tests--at chat "reply")
      (should (eq (key-binding "g") 'romacs-agent-log-composer)))))

(ert-deftest romacs-evil-agent-yanking-never-answers-requests ()
  (romacs-evil-agent-tests--with-style
    (let ((chat (romacs-evil-agent-tests--chat t)))
      (push chat buffers)
      (romacs-evil-agent-tests--at chat "Allow")
      (should (eq (key-binding "j") 'evil-next-line))
      (should (eq (key-binding "y") 'evil-yank))
      (should-not (eq (key-binding "!") 'romacs-agent-log-allow-always))
      (should-not (eq (key-binding "d") 'romacs-agent-log-deny))
      (should (eq (key-binding (kbd "C-c C-y")) 'romacs-agent-log-allow))
      (should (eq (key-binding (kbd "C-c C-d")) 'romacs-agent-log-deny))
      (should (eq (key-binding (kbd "C-c !")) 'romacs-agent-log-allow-always))
      (should (equal (substring-no-properties (romacs-agent-log--ask-keys nil))
                     "C-c C-y allow  C-c ! allow for this session  C-c C-d deny"))
      (execute-kbd-macro "R")
      (should (eq evil-state 'replace))
      (dolist (state '(replace insert normal))
        (evil-change-state state)
        (should-not (eq (key-binding "y") 'romacs-agent-log-allow))
        (should-not (eq (key-binding "!") 'romacs-agent-log-allow-always))
        (should-not (eq (key-binding "d") 'romacs-agent-log-deny)))
      (execute-kbd-macro "yy")
      (should (equal (current-kill 0) "Allow Bash?\n"))
      (romacs-evil-agent-tests--at chat "plan")
      (should (eq (key-binding "y") 'evil-yank))
      (evil-visual-char)
      (should (eq (key-binding "y") 'evil-yank))
      (evil-exit-visual-state)
      (evil-emacs-state)
      (should (eq (key-binding "y") 'romacs-agent-log-proceed))
      (romacs-evil-agent-tests--at chat "Allow")
      (should (eq (key-binding "y") 'romacs-agent-log-allow)))))

(ert-deftest romacs-evil-agent-style-exit-keeps-counted-insert-in-composer ()
  (romacs-evil-agent-tests--with-style
    (romacs-evil-agent-tests--with-fake-agent
      (save-window-excursion
        (let* ((chat (romacs-evil-agent-tests--chat t))
               (comp (romacs-agent-composer-buffer chat)))
          (push chat buffers)
          (switch-to-buffer comp)
          (evil-normal-state)
          (execute-kbd-macro "3iX")
          (with-temp-buffer
            (switch-to-buffer (current-buffer))
            (romacs-set-editing-style 'emacs)
            (should (equal (buffer-string) "")))
          (should (equal (with-current-buffer comp (buffer-string)) "X"))
          (should-not actions))))))

(ert-deftest romacs-evil-agent-composer-opens-in-insert-with-chat-keys ()
  (romacs-evil-agent-tests--with-style
    (cl-letf (((symbol-function 'romacs-input-fit) #'ignore))
      (let* ((chat (romacs-evil-agent-tests--chat t))
             (comp (romacs-agent-composer-buffer chat)))
        (push chat buffers)
        (switch-to-buffer comp)
        (should romacs-evil-agent-composer-mode)
        (evil-normal-state)
        (romacs-agent-composer-open chat)
        (should (eq (buffer-local-value 'evil-state comp) 'insert))
        (execute-kbd-macro "hello")
        (should (equal (buffer-string) "hello"))
        (dolist (binding '(("RET" . romacs-agent-composer-send)
                           ("DEL" . romacs-agent-log-attach-delete-backward)
                           ("C-y" . romacs-agent-log-attach-yank)
                           ("M-p" . romacs-agent-composer-history-previous)
                           ("C-c C-c" . romacs-agent-composer-interrupt)
                           ("C-c C-k" . romacs-agent-composer-interrupt-and-send)
                           ("<escape>" . evil-normal-state)
                           ("SPC" . self-insert-command)))
          (should (eq (key-binding (kbd (car binding))) (cdr binding))))
        (should-not (string-match-p "hide" (format "%s" header-line-format)))
        (execute-kbd-macro [escape])
        (should (eq evil-state 'normal))
        (romacs-agent-composer-open chat)
        (should (eq evil-state 'insert))
        (should (= (point) (point-max)))
        (execute-kbd-macro [escape])
        ;; Its header names the keys of the state it is in.
        (should (string-match-p "ESC hide" (format "%s" header-line-format)))
        (dolist (binding '(("RET" . romacs-agent-composer-send)
                           ("<escape>" . romacs-agent-composer-dismiss)
                           ("SPC" . evil-forward-char)
                           ("M-n" . romacs-agent-composer-history-next)
                           ("C-g" . romacs-agent-composer-quit)))
          (should (eq (key-binding (kbd (car binding))) (cdr binding))))
        (execute-kbd-macro "0cwbye")
        (should (equal (buffer-string) "bye"))))))

(ert-deftest romacs-evil-agent-leaves-inline-chats-and-disable-restores ()
  (romacs-evil-agent-tests--with-style
    (let ((inline (romacs-evil-agent-tests--chat nil))
          (chat (romacs-evil-agent-tests--chat t)))
      (setq buffers (list inline chat))
      (with-current-buffer inline
        (should-not romacs-evil-agent-chat-mode)
        (should (eq evil-state 'emacs)))
      (romacs-evil-agent-disable)
      (should-not romacs-agent-log-navigation-predicate)
      (with-current-buffer chat
        (should-not romacs-evil-agent-chat-mode)
        (should (eq evil-state 'emacs))
        (should-not (local-variable-p 'romacs-agent-composer-resume-hint)))
      (romacs-evil-agent-tests--at chat "reply")
      (should (eq (key-binding "g") 'romacs-agent-log-composer))
      (romacs-evil-agent-enable)
      (with-current-buffer chat (should (eq evil-state 'normal))))))

(ert-deftest romacs-evil-agent-resumes-local-evil-after-style-switch ()
  (require 'evil)
  (let ((chat (romacs-evil-agent-tests--chat t)))
    (unwind-protect
        (with-current-buffer chat
          (should-not evil-mode)
          (evil-local-mode 1)
          (evil-emacs-state)
          (romacs-set-editing-style 'hybrid)
          (should (eq evil-state 'normal))
          (romacs-set-editing-style 'emacs)
          (should-not evil-mode)
          (should evil-local-mode)
          (should (eq evil-state 'emacs))
          (should (eq evil-previous-state 'normal)))
      (romacs-set-editing-style 'emacs)
      (kill-buffer chat))))

(ert-deftest romacs-evil-agent-restores-independently-enabled-evil ()
  (require 'evil)
  (let ((active evil-mode) chat)
    (unwind-protect
        (progn
          (evil-mode 1)
          (setq chat (romacs-evil-agent-tests--chat t))
          (with-current-buffer chat
            (should (eq evil-state 'normal))
            (romacs-set-editing-style 'vim)
            (should romacs-evil-agent-chat-mode)
            (romacs-set-editing-style 'emacs)
            (should-not romacs-evil-agent-chat-mode)
            (should (eq evil-state 'normal))
            (evil-emacs-state)
            (romacs-set-editing-style 'vim)
            (should (eq evil-state 'normal))
            (romacs-set-editing-style 'emacs)
            (should (eq evil-state 'emacs))
            (should (eq evil-previous-state 'normal))))
      (romacs-set-editing-style 'emacs)
      (unless active (evil-mode -1))
      (when (buffer-live-p chat) (kill-buffer chat)))))

(ert-deftest romacs-evil-agent-pending-keys-follow-the-current-state ()
  (let ((chat (romacs-evil-agent-tests--chat t)))
    (unwind-protect
        (with-current-buffer chat
          (set-marker-insertion-type romacs-agent-log--end t)
          (romacs-agent-log--ask-block '(:type approval :tool "Open" :request-id "pending"))
          (should (string-match-p "y allow  ! allow" (buffer-string)))
          (romacs-set-editing-style 'vim)
          (should (string-match-p "C-c C-y allow" (buffer-string)))
          (evil-emacs-state)
          (should (string-match-p "y allow  ! allow" (buffer-string)))
          (evil-normal-state)
          (should (string-match-p "C-c C-y allow" (buffer-string)))
          (romacs-set-editing-style 'emacs)
          (should (string-match-p "y allow  ! allow" (buffer-string)))
          (romacs-agent-log--settle-ask "pending")
          (should-not (string-match-p " allow" (buffer-string))))
      (romacs-set-editing-style 'emacs)
      (kill-buffer chat))))

(ert-deftest romacs-evil-agent-refresh-keeps-point-on-the-same-approval ()
  (romacs-evil-agent-tests--with-style
    (let ((chat (romacs-evil-agent-tests--chat t)))
      (push chat buffers)
      (with-current-buffer chat
        (set-marker-insertion-type romacs-agent-log--end t)
        (dolist (id '("first" "second"))
          (romacs-agent-log--ask-block (list :type 'approval :tool "Open" :request-id id)))
        (dolist (state '(emacs normal))
          (goto-char (point-min))
          (search-forward " allow")
          (should (equal "first" (get-text-property (point) 'romacs-agent-log-request)))
          (call-interactively (key-binding (kbd "C-z")))
          (should (eq evil-state state))
          (should (string-match-p (if (eq state 'emacs) "y allow  ! allow" "C-c C-y allow")
                                  (buffer-substring (line-beginning-position) (line-end-position))))
          (should (equal "first" (get-text-property (point) 'romacs-agent-log-request)))
          (should (get-text-property (point) 'romacs-agent-log-keys)))
        (romacs-agent-log--settle-ask "first")
        (goto-char (point-min))
        (search-forward " allow")
        (should (equal "second" (get-text-property (point) 'romacs-agent-log-request)))))))

;;; Dot repeat

(ert-deftest romacs-evil-agent-dot-never-answers-again ()
  "Dot after an answer never answers the next request, whatever the
key or style, and leaves the last change to repeat."
  (dolist (style '(vim hybrid))
    (dolist (key '("C-c C-y" "C-c !" "C-c C-d RET"))
      (romacs-evil-agent-tests--with-fake-agent
        (romacs-evil-agent-tests--with-style
          (romacs-set-editing-style style)
          (let ((text (generate-new-buffer " *evil-agent-text*"))
                (chat (romacs-evil-agent-tests--chat t)))
            (setq buffers (list text chat))
            (switch-to-buffer text)
            (insert "one\ntwo\n")
            (goto-char (point-min))
            (execute-kbd-macro (vconcat "iX" [escape]))
            (romacs-evil-agent-tests--ask chat "first" "second")
            (puthash "first" t pending)
            (puthash "second" t pending)
            (switch-to-buffer chat)
            (romacs-evil-agent-tests--goto-ask "first")
            (should (eq evil-state 'normal))
            (execute-kbd-macro (kbd key))
            (should (equal (mapcar #'car actions) '("first")))
            (romacs-evil-agent-tests--goto-ask "second")
            (should (eq (key-binding ".") 'evil-repeat))
            (romacs-evil-agent-tests--dot)
            (should (equal (mapcar #'car actions) '("first")))
            (switch-to-buffer text)
            (execute-kbd-macro "j.")
            (should (equal (buffer-string) "Xone\nXtwo\n"))))))))

(ert-deftest romacs-evil-agent-dot-replay-never-answers ()
  "Keys a repeat replays in a chat never answer a request, and every
action the repeat refuses is a command."
  (romacs-evil-agent-tests--with-fake-agent
    (romacs-evil-agent-tests--with-style
      (require 'romacs-agent-menu)
      (should-not (seq-remove #'commandp romacs-evil-agent--actions))
      (let ((chat (romacs-evil-agent-tests--chat t)))
        (push chat buffers)
        (romacs-evil-agent-tests--ask chat "first")
        (puthash "first" t pending)
        (switch-to-buffer chat)
        (romacs-evil-agent-tests--goto-ask "first")
        (ring-insert evil-repeat-ring (list (kbd "C-c C-y")))
        (should-error (execute-kbd-macro ".") :type 'user-error)
        (should-not actions)))))

(ert-deftest romacs-evil-agent-dot-never-sends-again ()
  "Neither a message sent from Insert or Normal state nor a change
recorded elsewhere is sent again by dot."
  (romacs-evil-agent-tests--with-fake-agent
    (romacs-evil-agent-tests--with-style
      (let* ((text (generate-new-buffer " *evil-agent-text*"))
             (chat (romacs-evil-agent-tests--chat t))
             (comp (romacs-agent-composer-buffer chat)))
        (setq buffers (list text chat))
        (switch-to-buffer comp)
        (evil-normal-state)
        (execute-kbd-macro (vconcat "Ahi" [return] [escape]))
        (should (equal actions '(send)))
        (should (ring-empty-p evil-repeat-ring))
        (romacs-evil-agent-tests--dot)
        (execute-kbd-macro [return])
        (should (equal actions '(send send)))
        (romacs-evil-agent-tests--dot)
        (should (equal actions '(send send)))
        ;; A change made elsewhere whose keys send here.
        (switch-to-buffer text)
        (execute-kbd-macro (vconcat "ia" [return] "b" [escape]))
        (should (equal (buffer-string) "a\nb"))
        (switch-to-buffer comp)
        (evil-normal-state)
        (should-error (execute-kbd-macro ".") :type 'user-error)
        (should (equal actions '(send send)))))))

(defmacro romacs-evil-agent-tests--with-plan (&rest body)
  "Run BODY with fake agent responders and plan 7 offered."
  (declare (indent 0) (debug t))
  `(romacs-evil-agent-tests--with-fake-agent
     (cl-letf (((symbol-function 'romacs-agent-menu--session) (lambda () romacs-agent-log--session))
               ((symbol-function 'romacs-agent-log--proceed-offered) (lambda () 7))
               ((symbol-function 'romacs-agent-log--separator) #'ignore)
               ((symbol-function 'romacs-agent-log--header-show) #'ignore))
       ,@body)))

(ert-deftest romacs-evil-agent-dot-never-proceeds-again ()
  "A plan proceeded with by allowing it, nothing else asked, is not
repeated by dot."
  (romacs-evil-agent-tests--with-plan
    (romacs-evil-agent-tests--with-style
      (let ((chat (romacs-evil-agent-tests--chat t)))
        (push chat buffers)
        (romacs-evil-agent-tests--at chat "plan")
        (execute-kbd-macro (kbd "C-c C-y"))
        (should (equal actions '((proceed 7))))
        (romacs-evil-agent-tests--dot)
        (should (equal actions '((proceed 7))))))))

(ert-deftest romacs-evil-agent-dot-never-proceeds-again-under-own-evil ()
  "Under Evil the user enabled, a plan proceeded with by its own key in
Normal state is not repeated by dot."
  (require 'evil)
  (let ((active evil-mode) chat)
    (romacs-evil-agent-tests--with-plan
      (unwind-protect
          (progn
            (evil-mode 1)
            (setq chat (romacs-evil-agent-tests--chat t))
            (romacs-evil-agent-tests--at chat "plan")
            (should (eq evil-state 'normal))
            (should (eq (key-binding "y") 'romacs-agent-log-proceed))
            (execute-kbd-macro "y")
            (should (equal actions '((proceed 7))))
            (romacs-evil-agent-tests--dot)
            (should (equal actions '((proceed 7))))
            (ring-insert evil-repeat-ring (list "y"))
            (should-error (execute-kbd-macro ".") :type 'user-error)
            (should (equal actions '((proceed 7)))))
        (unless active (evil-mode -1))
        (when (buffer-live-p chat) (kill-buffer chat))))))

(ert-deftest romacs-evil-agent-keeps-user-visual-selection ()
  (require 'evil)
  (should-not evil-mode)
  (save-window-excursion
    (dolist (style '(vim hybrid))
      (let ((chat (romacs-evil-agent-tests--chat t))
            (pane (selected-window))
            (other (split-window)))
        (unwind-protect
            (progn
              (switch-to-buffer chat)
              (let ((inhibit-read-only t))
                (goto-char (point-min))
                (insert (propertize "first line\nsecond line\n"
                                    'keymap romacs-agent-log-transcript-map))
                (goto-char (point-min)))
              (evil-local-mode 1)
              (evil-normal-state)
              (execute-kbd-macro "Vj")
              (let ((selection (list (point) (mark) evil-visual-selection)))
                (dolist (target (list style 'emacs))
                  (select-window other)
                  (romacs-set-editing-style target)
                  (select-window pane)
                  (should (eq evil-state 'visual))
                  (should (equal (list (point) (mark) evil-visual-selection) selection))))
              (execute-kbd-macro "y")
              (should (equal (current-kill 0) "first line\nsecond line\n")))
          (romacs-set-editing-style 'emacs)
          (delete-window other)
          (kill-buffer chat))))))

(ert-deftest romacs-evil-agent-style-off-keeps-a-state-the-user-chose ()
  "Under Evil the user enabled, a chat the user moved to Emacs state
under the Vim style stays there after it; an untouched chat returns to
its prior state, here Motion."
  (require 'evil)
  (let ((active evil-mode) touched untouched)
    (unwind-protect
        (progn
          (evil-mode 1)
          (setq touched (romacs-evil-agent-tests--chat t)
                untouched (romacs-evil-agent-tests--chat t))
          (with-current-buffer untouched (evil-motion-state))
          (romacs-set-editing-style 'vim)
          (with-current-buffer untouched (should (eq evil-state 'normal)))
          (romacs-evil-agent-tests--at touched "reply")
          (should (eq evil-state 'normal))
          (execute-kbd-macro (kbd "C-z"))
          (should (eq evil-state 'emacs))
          (romacs-set-editing-style 'emacs)
          (with-current-buffer touched
            (should-not romacs-evil-agent-chat-mode)
            (should (eq evil-state 'emacs))
            (should (eq evil-previous-state 'normal)))
          (with-current-buffer untouched
            (should-not romacs-evil-agent-chat-mode)
            (should (eq evil-state 'motion))))
      (romacs-set-editing-style 'emacs)
      (unless active (evil-mode -1))
      (dolist (chat (list touched untouched))
        (when (buffer-live-p chat) (kill-buffer chat))))))

(provide 'romacs-evil-agent-tests)
;;; romacs-evil-agent-tests.el ends here
