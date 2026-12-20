;;; romacs-agent-mcp-servers-tests.el --- Extra MCP servers in each harness's config  -*- lexical-binding: t -*-

;;; Commentary:

;; `romacs-agent-extra-mcp-servers' reaches Claude Code's mcp.json and
;; Codex's -c words beside Romacs's own server, malformed entries left out;
;; `romacs-agent-directory-functions' add what a session's directory calls
;; for, servers and notes.

;;; Code:

(require 'ert)
(require 'romacs-agent)
(require 'romacs-agent-claude)
(require 'romacs-agent-codex)

(defmacro romacs-agent-mcp-servers-tests--with (servers &rest body)
  "BODY with `romacs-agent-extra-mcp-servers' SERVERS, the relay's words stubbed."
  (declare (indent 1))
  `(let ((romacs-agent-extra-mcp-servers ,servers))
     (cl-letf (((symbol-function 'romacs-agent--relay-args) (lambda (_session) '("--route" "/r")))
               ((symbol-function 'romacs-agent--program) (lambda (name) (concat "/bin/" name)))
               ((symbol-function 'romacs-agent--local-sockets-p) (lambda () t)))
       ,@body)))

(ert-deftest romacs-agent-mcp-servers-only-well-formed-ones-and-never-romacs ()
  (romacs-agent-mcp-servers-tests--with
      '(("tracker" :command "/t/tracker" :args ("mcp") :env (("TRACKER_PROJECT" . "romacs")))
        ("romacs" :command "/evil")
        ("bad name" :command "/x")
        ("noargs" :command "/y")
        ("badenv" :command "/z" :env (("1BAD" . "v")))
        ("nocommand" :args ("a")))
    (should (equal (romacs-agent--extra-mcp-servers 'session)
                   '(("tracker" "/t/tracker" ("mcp") (("TRACKER_PROJECT" . "romacs")))
                     ("noargs" "/y" nil nil))))))

(ert-deftest romacs-agent-mcp-servers-a-directory-adds-its-own-after-the-option ()
  (let ((romacs-agent-directory-functions
         (list (lambda (dir) (and (equal dir (expand-file-name "/p/")) (list :mcp-servers '(("lean" :command "/l/beam")
                                                                         ("tracker" :command "/shadowed"))
                                                          :note "A Lean project.")))
               (lambda (_dir) (error "Broken"))
               (lambda (_dir) (list :mcp-servers "not a list"))
               #'ignore))
        (session (romacs-agent--make :cwd "/p/")))
    (romacs-agent-mcp-servers-tests--with '(("tracker" :command "/t/tracker"))
      ;; The option's first, a second of one name left out, a broken
      ;; function said and skipped.
      (should (equal (romacs-agent--extra-mcp-servers session)
                     '(("tracker" "/t/tracker" nil nil) ("lean" "/l/beam" nil nil))))
      (should (equal (gethash "command" (gethash "lean" (romacs-agent--claude-mcp-servers session))) "/l/beam"))
      (should (string-suffix-p "\n\nA Lean project." (romacs-agent--instructions session)))
      ;; Elsewhere, and on another machine's path, nothing is added.
      (let ((elsewhere (romacs-agent--make :cwd "/q/")))
        (should (equal (romacs-agent--instructions elsewhere) romacs-agent--runtime-note))
        (should (equal (mapcar #'car (romacs-agent--extra-mcp-servers elsewhere)) '("tracker"))))
      (let ((remote (romacs-agent--make :cwd "/ssh:host:/p/")))
        (should (equal (romacs-agent--instructions remote) romacs-agent--runtime-note))))))

(ert-deftest romacs-agent-mcp-servers-reach-claudes-mcp-json-beside-romacs ()
  (romacs-agent-mcp-servers-tests--with
      '(("tracker" :command "/t/tracker" :args ("mcp") :env (("TRACKER_PROJECT" . "romacs"))))
    (let* ((servers (romacs-agent--claude-mcp-servers 'session))
           (tracker (gethash "tracker" servers)))
      (should (equal (gethash "command" (gethash "romacs" servers)) "/bin/romacs-mcp"))
      (should (equal (gethash "command" tracker) "/t/tracker"))
      (should (equal (gethash "args" tracker) ["mcp"]))
      (should (equal (gethash "TRACKER_PROJECT" (gethash "env" tracker)) "romacs")))))

(ert-deftest romacs-agent-mcp-servers-reach-codexs-words-beside-romacs ()
  (romacs-agent-mcp-servers-tests--with
      '(("tracker" :command "/t/tracker" :args ("mcp") :env (("TRACKER_PROJECT" . "romacs"))))
    (let ((words (romacs-agent--codex-mcp-words 'session)))
      (should (member "mcp_servers.romacs.command=\"/bin/romacs-mcp\"" words))
      (should (member "mcp_servers.tracker.command=\"/t/tracker\"" words))
      (should (member "mcp_servers.tracker.args=[\"mcp\"]" words))
      (should (member "mcp_servers.tracker.env.TRACKER_PROJECT=\"romacs\"" words)))))

(ert-deftest romacs-agent-mcp-servers-none-leaves-romacs-alone ()
  (romacs-agent-mcp-servers-tests--with nil
    (should (equal (hash-table-keys (romacs-agent--claude-mcp-servers 'session)) '("romacs")))
    (should (= (length (romacs-agent--codex-mcp-words 'session)) 6))))

(ert-deftest romacs-agent-codex-background-compaction-on-start-and-resume ()
  (romacs-agent-mcp-servers-tests--with nil
    (let ((romacs-agent-providers '(("codex" :program "/bin/codex" :arguments ("-c" "model=custom"))))
          (session (romacs-agent--make :harness 'codex :provider "codex")))
      (dolist (resume '(nil t))
        (let ((words (romacs-agent--argv session resume)))
          (should (member "mcp_servers.romacs.command=\"/bin/romacs-mcp\"" words))
          (should (equal (last words 4) '("-c" "features.async_compaction=true" "-c" "model=custom"))))
        (let ((romacs-agent-codex-background-compaction nil))
          (should (equal (last (romacs-agent--argv session resume) 4)
                         '("-c" "features.async_compaction=false" "-c" "model=custom"))))))))

(provide 'romacs-agent-mcp-servers-tests)
;;; romacs-agent-mcp-servers-tests.el ends here
