;;; romacs-agent-remote-connection.el --- Connections to remote agent services  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Open and reconnect a remote service over SSH.  See
;; romacs-agent-remote-commands.el for actions sent over the connection.

;;; Code:

(require 'cl-lib)
(require 'subr-x)
(require 'romacs-agent-core)
(require 'romacs-agent-client)
(require 'romacs-agent-log-source)
(require 'romacs-agent-board-view)

(defgroup romacs-agent-remote nil
  "Another machine's agent sessions."
  :group 'romacs-agent)

(defcustom romacs-agent-remote-hosts nil
  "The other machines whose agent sessions this editor shows, each
\\(NAME . PLACE), NAME how it is called here.  PLACE is either
\\(:ssh DESTINATION :relay COMMAND), the machine reached over ssh, where
DESTINATION is what ssh takes (a host, USER@HOST, a Host of its config)
and COMMAND runs `romacs-relay' in the remote shell, which is no login
shell (`romacs-agent-remote-relay-command' when it is left out); or
\\(:url URL), the machine's relay URL (wss://HOST/agents), reached through
`romacs-relay connect'."
  :type '(alist :key-type (string :tag "Name")
                :value-type (choice (list :tag "SSH" (const :ssh) (string :tag "Destination")
                                          (const :relay) (string :tag "Remote romacs-relay"))
                                    (list :tag "Relay URL" (const :url) string)))
  :group 'romacs-agent-remote)

(defcustom romacs-agent-remote-relay "romacs-relay"
  "The `romacs-relay' program here, which `romacs-relay connect' runs."
  :type 'string :group 'romacs-agent-remote)

(defcustom romacs-agent-remote-relay-command "romacs-relay"
  "How the remote shell runs `romacs-relay' over ssh, for a host that names
no command of its own: an absolute path, or one from the remote home
\\(as ~/PATH), since ssh's remote shell is no login shell."
  :type 'string :group 'romacs-agent-remote)

(defcustom romacs-agent-remote-ssh "ssh"
  "The ssh program."
  :type 'string :group 'romacs-agent-remote)

(defconst romacs-agent-remote--ssh-options
  '("-T" "-x" "-o" "BatchMode=yes" "-o" "ServerAliveInterval=15" "-o" "ServerAliveCountMax=3"
    "-o" "RemoteCommand=none")
  "ssh's options for a pipe to a service: no pty and no X; never a prompt;
a dead link ended within a minute; the relay run whatever command the
host's ssh configuration names.")

(defconst romacs-agent-remote--master-options '("-o" "ControlMaster=auto" "-o" "ControlPersist=600")
  "ssh's options for a master connection kept ten minutes, so connecting
again costs a channel, not a handshake.")

(defconst romacs-agent-remote--socket-path-most 107
  "The most bytes of a Unix socket's file name.")

(defconst romacs-agent-remote--retry-first 0.25
  "The seconds before a machine whose connection ended is connected again
the first time: a master connection makes it a channel's cost.")

(defconst romacs-agent-remote--retry-most 30
  "The most seconds between attempts to connect a machine again.")

(cl-defstruct (romacs-agent-remote (:constructor romacs-agent-remote--make) (:copier nil))
  "Another machine's sessions as a chat's source: its NAME and PLACE
\\(`romacs-agent-remote-hosts'; a socket's file name for one reached
directly), the CLIENT of its service, the RELAY process that carries it
here, the mirror of each of its sessions, by id (SESSIONS), their CHATS by
id, while it connects the DIAL its one attempt is named by, the PROJECTS
and PROVIDERS its service last listed (`agents/projects.list',
`agents/providers.list'), and, while it is to be connected again, the
RETRY timer and the seconds it waits (DELAY)."
  name place client relay dial projects providers retry (delay romacs-agent-remote--retry-first)
  (sessions (make-hash-table :test #'equal))
  (chats (make-hash-table :test #'equal)))

(defvar romacs-agent-remote--sources (make-hash-table :test #'equal)
  "Each machine this editor is connected to, by name: its source.")

(defvar romacs-agent-remote--source nil
  "The other machine whose sessions the board shows, or nil.")

(defun romacs-agent-remote--kept-p (source)
  "Whether SOURCE still represents its machine at its current address."
  (eq source (gethash (romacs-agent-remote-name source) romacs-agent-remote--sources)))

(defun romacs-agent-remote--of (client)
  "The machine whose service CLIENT is connected to, or nil."
  (if (and romacs-agent-remote--source (eq client (romacs-agent-remote-client romacs-agent-remote--source)))
      romacs-agent-remote--source
    (cl-find client (hash-table-values romacs-agent-remote--sources) :key #'romacs-agent-remote-client)))

;;; Connecting

(defun romacs-agent-remote--machine-place (entry)
  "The place of ENTRY, a machine of `romacs-agent-machines' other than this
one: reached over ssh, to the agents service of the Romacs that runs
there and holds its sessions, never one started for it (`:owner')."
  (let ((plist (cdr entry)))
    (list :ssh (or (plist-get plist :ssh) (car entry))
          :relay (or (plist-get plist :relay) romacs-agent-remote-relay-command)
          :owner t)))

(defun romacs-agent-remote--hosts ()
  "Every other machine named, each (NAME . PLACE): those of
`romacs-agent-machines' but this one, then `romacs-agent-remote-hosts';
the first of a name wins."
  (cl-remove-duplicates
   (append (mapcar (lambda (entry) (cons (car entry) (romacs-agent-remote--machine-place entry)))
                   (romacs-agent-machines-other))
           romacs-agent-remote-hosts)
   :key #'car :test #'equal :from-end t))

(defun romacs-agent-remote--socket (name)
  "The local socket `romacs-relay connect' listens on for the machine NAME:
in a directory of its own, which the relay makes the user's alone (the
editor makes `romacs-agent--runtime-root' 0755)."
  (expand-file-name (format "remote/%s.sock" (substring (secure-hash 'sha256 name) 0 16))
                    (romacs-agent--runtime-root)))

(defun romacs-agent-remote--control-dir ()
  "The directory of ssh's master connections' sockets, made the user's
alone, in the agents' runtime directory; nil when a socket there would
not fit a socket's name (ssh's digest, 40 bytes, and the suffix of its
temporary name, 17, after it), or when ssh would read its name otherwise
\(a space, a quote, a backslash, a % or a $)."
  (let ((dir (expand-file-name "ssh" (romacs-agent--runtime-root))))
    (when (and (<= (+ (string-bytes dir) 1 40 17) romacs-agent-remote--socket-path-most)
               (not (string-match-p "[[:space:]%\"'$\\]" dir)))
      (make-directory dir t)
      (set-file-modes dir #o700)
      dir)))

(defconst romacs-agent-remote--owner-socket
  "\"$XDG_RUNTIME_DIR\"/romacs/agents/service/service-relay.sock"
  "Where the far side's shell finds the relay socket of the agents service
its Romacs serves (`romacs-agent-service-start'): named, `romacs-relay
stdio' connects there and starts no service of its own.")

(defun romacs-agent-remote--ssh-command (place control)
  "The command whose pipes carry the protocol to the service of PLACE, a
machine reached over ssh, its master connection's socket in the directory
CONTROL, named by ssh's digest of the destination (%C); with no CONTROL,
no master.  A PLACE with :owner reaches the service its Romacs serves
only: a headless one started beside it would be refused the sessions
that Romacs holds."
  `(,romacs-agent-remote-ssh ,@romacs-agent-remote--ssh-options
                             ,@(if control
                                   `(,@romacs-agent-remote--master-options
                                     "-o" ,(concat "ControlPath=" (expand-file-name "%C" control)))
                                 '("-o" "ControlMaster=no" "-o" "ControlPath=none"))
                             "--" ,(plist-get place :ssh)
                             ,(or (plist-get place :relay) romacs-agent-remote-relay-command) "stdio"
                             ,@(and (plist-get place :owner) (list "--service" romacs-agent-remote--owner-socket))))

(defun romacs-agent-remote--stderr (source)
  "The buffer of what SOURCE's ssh says on its standard error, emptied."
  (with-current-buffer (get-buffer-create (format " *romacs-agent ssh %s*" (romacs-agent-remote-name source)))
    (erase-buffer)
    (current-buffer)))

(defun romacs-agent-remote--said-last (source)
  "The last line SOURCE's ssh said on its standard error, or nil."
  (when-let* ((buffer (get-buffer (format " *romacs-agent ssh %s*" (romacs-agent-remote-name source)))))
    (with-current-buffer buffer
      (car (last (split-string (buffer-string) "[\r\n]+" t "[ \t]+"))))))

(defun romacs-agent-remote--host-source (name place)
  "The source of the machine NAME at PLACE: the one this editor keeps for
NAME while it is at PLACE, else a new one, kept.  One kept for NAME at
another place is another machine's: let go of, its relay with it."
  (let ((kept (gethash name romacs-agent-remote--sources)))
    (if (and kept (equal (romacs-agent-remote-place kept) place))
        kept
      (when kept (romacs-agent-remote-disconnect kept))
      ;; Its own copy, strings too: PLACE edited where it came from is
      ;; another place.
      (puthash name (romacs-agent-remote--make
                     :name name :place (if (stringp place) (copy-sequence place)
                                         (mapcar (lambda (x) (if (stringp x) (copy-sequence x) x)) place)))
               romacs-agent-remote--sources))))

(defun romacs-agent-remote-source (name)
  "The source of NAME, another machine (`romacs-agent-remote--hosts'),
connecting it in the background unless it is connected or connecting;
the board left as it is."
  (let* ((place (or (cdr (assoc name (romacs-agent-remote--hosts)))
                    (user-error "No machine %s in `romacs-agent-machines'" name)))
         (source (romacs-agent-remote--host-source name place)))
    (unless (or (romacs-agent-remote-client source) (romacs-agent-remote-dial source)
                (timerp (romacs-agent-remote-retry source)))
      (romacs-agent-remote--open source))
    source))

(defun romacs-agent-remote--cancel-retry (source)
  "Cancel any scheduled attempt to reconnect SOURCE."
  (let ((retry (romacs-agent-remote-retry source)))
    (when (timerp retry) (cancel-timer retry))))

(defun romacs-agent-remote--open (source)
  "Connect SOURCE to its machine's service afresh, by its place: a socket,
an ssh pipe, or a relay URL through `romacs-relay connect'.  A connection
that cannot be made, or that ends as it is made, is one that ended: it is
tried again (`romacs-agent-remote--again'), what failed said."
  (romacs-agent-remote--cancel-retry source)
  (let ((old (romacs-agent-remote-client source)) (place (romacs-agent-remote-place source)))
    ;; Not SOURCE's once closed: its end is no reason to connect again.
    (setf (romacs-agent-remote-client source) nil (romacs-agent-remote-dial source) nil
          (romacs-agent-remote-retry source) nil)
    (when old (romacs-agent-client-close old))
    (condition-case err
        (cond
         ((stringp place) (romacs-agent-remote--connected source (romacs-agent-client-connect place)))
         ((plist-get place :ssh)
          (romacs-agent-remote--connected
           source (romacs-agent-client-connect
                   (romacs-agent-remote--ssh-command place (romacs-agent-remote--control-dir))
                   (romacs-agent-remote--stderr source))))
         (t (romacs-agent-remote--relay source (plist-get place :url))))
      (error (message "Agents on %s: not connected: %s" (romacs-agent-remote-name source) (error-message-string err))
             (romacs-agent-remote--again source)))))

(defun romacs-agent-remote--relay (source url)
  "Connect SOURCE through `romacs-relay connect' to URL, started unless it
runs, once it listens; the editor not waiting."
  (let ((socket (romacs-agent-remote--socket (romacs-agent-remote-name source))))
    (unless (process-live-p (romacs-agent-remote-relay source))
      ;; Its socket's directory the relay's to make: the user's alone.
      (setf (romacs-agent-remote-relay source)
            (make-process :name "romacs-relay" :noquery t
                          :buffer (with-current-buffer (get-buffer-create (format " *romacs-relay %s*" (romacs-agent-remote-name source)))
                                    (erase-buffer)
                                    (current-buffer))
                          :command (list romacs-agent-remote-relay "connect" url "--socket" socket))))
    (let ((dial (list 'dial)))
      (setf (romacs-agent-remote-dial source) dial)
      (romacs-agent-remote--dial source dial (+ (float-time) 10)))))

(defun romacs-agent-remote--dial (source dial deadline)
  "Connect SOURCE through its relay once it listens, trying again a moment
later until DEADLINE, while DIAL is its attempt: a socket there before
it, a stale one, refuses until the relay replaces it."
  (let ((relay (romacs-agent-remote-relay source)))
    (when (eq dial (romacs-agent-remote-dial source))
      (if-let* ((client (ignore-error file-error
                          (romacs-agent-client-connect (romacs-agent-remote--socket (romacs-agent-remote-name source))))))
          (progn (setf (romacs-agent-remote-dial source) nil)
                 (romacs-agent-remote--connected source client))
        (if (and (process-live-p relay) (< (float-time) deadline))
            (run-at-time 0.05 nil #'romacs-agent-remote--dial source dial deadline)
          (when (process-live-p relay) (delete-process relay))
          (message "No relay to %s: %s" (romacs-agent-remote-name source)
                   (with-current-buffer (process-buffer relay) (string-trim (buffer-string))))
          (romacs-agent-remote--again source))))))

(defun romacs-agent-remote--lists (source)
  "Ask SOURCE's service what a session may start in and under, kept for
the next start."
  (let ((client (romacs-agent-remote-client source)))
    (romacs-agent-client-request client "agents/projects.list" (romacs-agent-rpc-object)
                                 (lambda (result _) (when result (setf (romacs-agent-remote-projects source)
                                                                        (append (gethash "projects" result) nil)))))
    (romacs-agent-client-request client "agents/providers.list" (romacs-agent-rpc-object)
                                 (lambda (result _) (when result (setf (romacs-agent-remote-providers source)
                                                                        (append (gethash "providers" result) nil)))))))

(defconst romacs-agent-remote--answer-within 20
  "Seconds a machine's service has to answer: to list its sessions once
connected, then each check after (`romacs-agent-remote--check'); past
them the connection is closed and made again.")

(defun romacs-agent-remote--connected (source client)
  "SOURCE connected through CLIENT: each chat it shows followed through it.
A CLIENT ended already, or whose service stops answering
\(`romacs-agent-remote--check'), is one that ended."
  (setf (romacs-agent-remote-client source) client)
  (if (not (romacs-agent-client-live-p client))
      (romacs-agent-remote--again source)
    (romacs-agent-remote--lists source)
    (maphash (lambda (id buffer)
               (when (buffer-live-p buffer)
                 (romacs-agent-client-follow client id romacs-agent-log-turns romacs-agent-log-records)))
             (romacs-agent-remote-chats source))
    (romacs-agent-remote--check client source nil)))

(defun romacs-agent-remote--check (client source asked)
  "Close CLIENT, SOURCE's, when its service has not answered: its list not
watched, or ASKED, a check's (ANSWERED), still unanswered, after
`romacs-agent-remote--answer-within' seconds; else ask a request any
service answers at once (an unknown method's refusal answers it too),
and check again that long later, for as long as CLIENT is SOURCE's.  A
live ssh link does not make a live service."
  (run-at-time romacs-agent-remote--answer-within nil
               (lambda ()
                 (when (and (eq client (romacs-agent-remote-client source)) (romacs-agent-client-live-p client))
                   (if (or (not (romacs-agent-client-revision client)) (and asked (not (car asked))))
                       (romacs-agent-client-close client)
                     (let ((answered (list nil)))
                       (romacs-agent-client-request client "agents/ping" (romacs-agent-rpc-object)
                                                    (lambda (_result _error) (setcar answered t)))
                       (romacs-agent-remote--check client source answered)))))))

(defun romacs-agent-remote--again (source)
  "Connect SOURCE again after its delay, doubled for the next time up to
`romacs-agent-remote--retry-most' seconds, while this editor keeps it;
one attempt waits at a time."
  (romacs-agent-remote--cancel-retry source)
  (let ((delay (romacs-agent-remote-delay source)))
    (setf (romacs-agent-remote-delay source) (min romacs-agent-remote--retry-most (* 2 delay))
          (romacs-agent-remote-retry source)
          (run-at-time delay nil (lambda ()
                                   (when (romacs-agent-remote--kept-p source)
                                     (romacs-agent-remote--open source)))))))

(defun romacs-agent-remote--rows-changed (client _changed _removed)
  "CLIENT's list changed: its machine answers, so a connection that ends
is tried again soon; the board shows it again when it shows that machine."
  (when-let* ((source (romacs-agent-remote--of client)))
    (setf (romacs-agent-remote-delay source) romacs-agent-remote--retry-first)
    (when (eq source romacs-agent-remote--source) (romacs-agent-board--refresh))))

(add-hook 'romacs-agent-client-rows-functions #'romacs-agent-remote--rows-changed)

(defun romacs-agent-remote--ended (client)
  "CLIENT's connection ended: its machine, while this editor keeps it, is
connected again a little later (`romacs-agent-remote--again'), and what
its ssh said last is told."
  (when-let* ((source (romacs-agent-remote--of client)))
    (message "Agents on %s: the connection ended%s; connecting again in %g s"
             (romacs-agent-remote-name source)
             (if-let* ((said (romacs-agent-remote--said-last source))) (format " (%s)" said) "")
             (romacs-agent-remote-delay source))
    (romacs-agent-remote--again source)))

(add-hook 'romacs-agent-client-ended-functions #'romacs-agent-remote--ended)

(defun romacs-agent-remote-disconnect (&optional source)
  "Let go of SOURCE, another machine, the one the board shows by default:
its connection closed, its relay stopped, connected no more; the board
shows this editor's own sessions again when it showed SOURCE's."
  (when-let* ((source (or source romacs-agent-remote--source)))
    (when (romacs-agent-remote--kept-p source)
      (remhash (romacs-agent-remote-name source) romacs-agent-remote--sources))
    (romacs-agent-remote--cancel-retry source)
    (when (eq source romacs-agent-remote--source)
      (setq romacs-agent-remote--source nil romacs-agent-board-source romacs-agent-log-local))
    (setf (romacs-agent-remote-dial source) nil)
    (when (romacs-agent-remote-client source) (romacs-agent-client-close (romacs-agent-remote-client source)))
    (when (process-live-p (romacs-agent-remote-relay source)) (delete-process (romacs-agent-remote-relay source)))
    (romacs-agent-board--refresh)))

(defun romacs-agent-remote--live-client (source)
  "SOURCE's client, connected, or a user error saying what its ssh said last."
  (let ((client (and source (romacs-agent-remote-client source))))
    (unless (and client (romacs-agent-client-live-p client))
      (user-error "%s: not connected%s" (if source (romacs-agent-remote-name source) "Another machine")
                  (if-let* ((said (and source (romacs-agent-remote--said-last source)))) (format " (%s)" said) "")))
    client))

(provide 'romacs-agent-remote-connection)
;;; romacs-agent-remote-connection.el ends here
