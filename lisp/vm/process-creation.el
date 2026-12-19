;;; process-creation.el --- Start programs, pipes and sockets  -*- lexical-binding: t -*-

;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:

;; The first process prelude sets up children and connections, including
;; the environment and coding systems that subprocess.el also uses.
;; Network processes support TCP and local stream sockets (VM2-PROC1).

;;; Code:

;;;; Helpers

(defun romacs--check-keyword-args (args)
  "CHECK_KEYWORD_ARGS: ARGS has an even length."
  (if (= (% (length args) 2) 1)
      (signal 'malformed-keyword-arg-list nil)))

(defun romacs--required-string-keyword (contact keyword)
  "get_required_string_keyword_param."
  (let ((arg (plist-member contact keyword)))
    (if (not (and (consp arg) (consp (cdr arg))))
        (error "Missing %s keyword parameter" (symbol-name keyword)))
    (if (not (stringp (car (cdr arg))))
        (error "%s value not a string" (symbol-name keyword)))
    (car (cdr arg))))

(defun romacs--remove-slash-colon (name)
  "remove_slash_colon: strip a leading \"/:\" quoting prefix."
  (if (and (stringp name) (> (length name) 1)
           (eq (aref name 0) ?/) (eq (aref name 1) ?:))
      (substring name 2)
    name))

;; fileio.c Funhandled_file_name_directory.
(defun unhandled-file-name-directory (filename)
  "Return a directly usable directory name somehow associated with FILENAME."
  (let ((handler (find-file-name-handler filename 'unhandled-file-name-directory)))
    (if handler
        (let ((handled (funcall handler 'unhandled-file-name-directory filename)))
          (if (stringp handled) (file-name-as-directory handled) nil))
      (file-name-as-directory filename))))

(defun romacs--current-directory ()
  "callproc.c get_current_directory: the unhandled `default-directory', checked."
  (let* ((curdir default-directory)
         (dir (unhandled-file-name-directory curdir)))
    (if (null dir) (setq dir "~"))
    (setq dir (directory-file-name (expand-file-name dir)))
    (setq dir (romacs--remove-slash-colon dir))
    (romacs--check-directory dir curdir)
    dir))

(defun romacs--find-program (program)
  "make-process's openp over `exec-path' and `exec-suffixes', for X_OK."
  (let ((found (locate-file-internal program exec-path (default-value 'exec-suffixes) 1)))
    (if (null found)
        (signal 'file-missing (list "Searching for program" "No such file or directory" program)))
    found))

(defun romacs--environment-block (current-dir)
  "callproc.c make_environment_block: the child's environment for CURRENT-DIR."
  (let ((pwd (let ((dir current-dir))
               (while (and (> (length dir) 2) (eq (aref dir (1- (length dir))) ?/))
                 (setq dir (substring dir 0 -1)))
               (concat "PWD=" dir)))
        (display nil)
        (env nil)
        (tem process-environment))
    (while (and (consp tem) (stringp (car tem)))
      (let ((entry (car tem)))
        (if (and (>= (length entry) 7) (string= (substring entry 0 7) "DISPLAY")
                 (or (= (length entry) 7) (eq (aref entry 7) ?=)))
            (setq display t)))
      (setq tem (cdr tem)))
    (if (null display)
        (let ((value (frame-parameter (selected-frame) 'display)))
          (if (and (not (stringp value)) (consp initial-environment))
              (setq value (getenv-internal "DISPLAY" initial-environment)))
          (if (stringp value) (setq display value) (setq display nil))))
    (if (getenv-internal "PWD") (setq env (cons pwd env)))
    (if (stringp display) (setq env (cons (concat "DISPLAY=" display) env)))
    (setq tem process-environment)
    (while (and (consp tem) (stringp (car tem)))
      (setq env (cons (car tem) env))
      (setq tem (cdr tem)))
    (romacs--environment-entries (nreverse env))))

(defun romacs--environment-entries (strings)
  "add_env over STRINGS in order: each name's first entry, with a value.
A lone name is a placeholder that hides the later definitions of its name,
and is left out itself."
  (let ((seen (make-hash-table :test #'equal))
        (result nil))
    (dolist (string strings)
      (let* ((eq (string-search "=" string))
             (name (if eq (substring string 0 eq) string)))
        (unless (gethash name seen)
          (puthash name t seen)
          (if eq (setq result (cons string result))))))
    (nreverse result)))

(defun romacs--encode-file (name)
  "ENCODE_FILE: NAME as bytes for the operating system."
  (if (multibyte-string-p name)
      (encode-coding-string name (or file-name-coding-system default-file-name-coding-system 'utf-8-unix) t)
    name))

(defun romacs--coding-type (coding)
  (plist-get (coding-system-plist coding) :coding-type))

(defun romacs--complement-process-encoding-system (coding)
  "coding.c complement_process_encoding_system."
  (let ((base nil) (eol nil) (i 0) (found nil) (cs coding))
    (while (and (< i 3) (not found))
      (setq cs (cond ((= i 0) coding)
                     ((= i 1) (cdr-safe default-process-coding-system))
                     (t (car (coding-system-priority-list t)))))
      (when (and cs (coding-system-p cs))
        (if (and (null base) (not (eq (romacs--coding-type cs) 'undecided)))
            (setq base (coding-system-base cs)))
        (if (and (null eol) (not (vectorp (coding-system-eol-type cs))))
            (setq eol cs)))
      (if (and base eol) (setq found t) (setq i (1+ i))))
    (if (> i 0)
        ;; coding_inherit_eol_type (BASE, EOL).
        (let ((eols (and base (coding-system-eol-type base)))
              (index (and eol (coding-system-eol-type eol))))
          (if (and (vectorp eols) (integerp index)) (aref eols index) base))
      coding)))

(defun romacs--update-process-mark (proc)
  "update_process_mark: point PROC's mark at its buffer's end."
  (let ((buffer (process-buffer proc))
        (mark (process-mark proc)))
    (if (and (bufferp buffer) (buffer-live-p buffer)
             (not (eq (marker-buffer mark) buffer)))
        (set-marker mark (with-current-buffer buffer (point-max)) buffer))))

(defun romacs--setup-process-coding-systems (proc)
  "setup_process_coding_systems: the coding systems must exist; the
default filter of a unibyte buffer decodes as raw text."
  (let ((decode (romacs--proc-get proc 'decode))
        (encode (romacs--proc-get proc 'encode)))
    (if decode (check-coding-system decode))
    (if encode (check-coding-system encode))
    (romacs--proc-setup-decoder proc)))

;;;; Creating processes

(defun romacs--pty-from-symbol (symbol)
  "is_pty_from_symbol."
  (cond ((eq symbol 'pty) t)
        ((eq symbol 'pipe) nil)
        ((null symbol) (not (null process-connection-type)))
        (t (signal 'file-error (list "Unknown connection type" symbol)))))

(defun make-process (&rest args)
  "Start a program in a subprocess.  Return the process object for it.
GNU process.c Fmake_process."
  (when args
    (romacs--check-keyword-args args)
    (let ((handler (and (plist-get args :file-handler)
                        (find-file-name-handler default-directory 'make-process))))
      (if handler
          (apply handler 'make-process args)
        (romacs--make-process args)))))

(defun romacs--child-stderr (stderr program name noquery)
  "Check PROGRAM and return the pipe for STDERR, creating it for a buffer."
  (when program
    (or (stringp program) (signal 'wrong-type-argument (list 'stringp program))))
  (cond ((processp stderr)
         (unless (eq (process-type stderr) 'pipe) (error "Process is not a pipe process"))
         stderr)
        (stderr
         (or (stringp program) (signal 'wrong-type-argument (list 'stringp program)))
         (make-pipe-process :name (concat name " stderr")
                            :buffer (get-buffer-create stderr) :noquery (and noquery t)))))

(defun romacs--set-child-connection (proc contact stderr)
  (let ((stop (plist-get contact :stop)))
    (when stop (signal 'wrong-type-argument (list 'null stop))))
  (let ((type (plist-get contact :connection-type)))
    (if (consp type)
        (progn
          (romacs--proc-set proc 'pty-in (romacs--pty-from-symbol (car type)))
          (romacs--proc-set proc 'pty-out (romacs--pty-from-symbol (cdr type))))
      (let ((pty (romacs--pty-from-symbol type)))
        (romacs--proc-set proc 'pty-in pty)
        (romacs--proc-set proc 'pty-out pty))))
  (when stderr (romacs--proc-set proc 'stderrproc stderr)))

(defun romacs--set-child-coding (proc coding name buffer command program)
  "Resolve missing halves of CODING from one start-process lookup."
  (let ((systems t)
        (decode (cond ((consp coding) (car coding)) (coding) (coding-system-for-read))))
    (unless decode
      (when program
        (setq systems (apply #'find-operation-coding-system 'start-process name buffer command)))
      (setq decode (if (consp systems) (car systems) (car-safe default-process-coding-system))))
    (romacs--proc-set proc 'decode decode)
    (let ((encode (cond ((consp coding) (cdr coding)) (coding) (coding-system-for-write))))
      (unless encode
        (when (and (eq systems t) program)
          (setq systems (apply #'find-operation-coding-system 'start-process name buffer command)))
        (setq encode (if (consp systems) (cdr systems) (cdr-safe default-process-coding-system))))
      (romacs--proc-set proc 'encode encode)))
  (romacs--proc-set proc 'inherit-coding (and buffer inherit-process-coding-system)))

(defun romacs--start-child (proc program command current-dir stderr)
  "Start PROGRAM with COMMAND's arguments, or open a pty alone."
  (let (argv arg-encoding)
    (when program
      (let ((path (if (file-name-absolute-p program)
                      (progn
                        (when (file-directory-p program)
                          (error "Specified program for new process is a directory"))
                        program)
                    (expand-file-name (romacs--find-program program) default-directory))))
        (setq argv (list (romacs--encode-file (romacs--remove-slash-colon path)))))
      (dolist (arg (cdr command))
        (or (stringp arg) (signal 'wrong-type-argument (list 'stringp arg)))
        (when (multibyte-string-p arg)
          (unless arg-encoding
            (setq arg-encoding (romacs--complement-process-encoding-system
                                (romacs--proc-get proc 'encode))))
          (let ((last-coding-system-used nil))
            (setq arg (encode-coding-string arg arg-encoding t))))
        (push arg argv)))
    (romacs--setup-process-coding-systems proc)
    (if program
        (romacs--proc-spawn proc (nreverse argv) (romacs--environment-block current-dir)
                            (romacs--encode-file current-dir) stderr
                            (and (fboundp 'w32-system-shell-p) (w32-system-shell-p program)))
      (romacs--proc-pty proc))))

(defun romacs--make-process (contact)
  (let* ((buffer (plist-get contact :buffer))
         (buffer (and buffer (get-buffer-create buffer)))
         (current-dir (romacs--current-directory))
         (name (romacs--required-string-keyword contact :name))
         (command (plist-get contact :command))
         (program (car-safe command))
         (noquery (plist-get contact :noquery))
         (given (plist-get contact :stderr))
         (stderr (romacs--child-stderr given program name noquery))
         proc)
    (unwind-protect
        (progn
          (setq proc (romacs--proc-make name))
          (romacs--proc-set proc 'childp t)
          (romacs--proc-set proc 'type 'real)
          (romacs--proc-set proc 'buffer buffer)
          (romacs--proc-set proc 'sentinel (or (plist-get contact :sentinel) 'internal-default-process-sentinel))
          (romacs--proc-set proc 'filter (or (plist-get contact :filter) 'internal-default-process-filter))
          (romacs--proc-set proc 'command (copy-sequence command))
          (when noquery (romacs--proc-set proc 'kill-without-query t))
          (romacs--set-child-connection proc contact stderr)
          (romacs--update-process-mark proc)
          (romacs--set-child-coding proc (plist-get contact :coding) name buffer command program)
          (romacs--start-child proc program command current-dir stderr))
      (romacs--remove-unstarted-child proc (unless (processp given) stderr)))
    proc))

(defun romacs--remove-unstarted-child (proc made-stderr)
  "start_process_unwind: remove PROC unless it started, with MADE-STDERR.
MADE-STDERR is the pipe `make-process' made for a :stderr buffer, or nil;
GNU keeps that pipe (VM2-PROC-STDERR1).  Removal runs no sentinel."
  (let ((pid (or (and proc (process-id proc)) 0)))
    (when (and (<= pid 0) (/= pid -2))
      (when proc (romacs--proc-remove proc))
      (when made-stderr (romacs--proc-remove made-stderr)))))

(defun romacs--set-stream-contact (proc type contact)
  (romacs--proc-set proc 'childp contact)
  (romacs--proc-set proc 'plist (copy-sequence (plist-get contact :plist)))
  (romacs--proc-set proc 'type type))

(defun romacs--set-stream-flags (proc contact)
  (when (plist-get contact :noquery) (romacs--proc-set proc 'kill-without-query t))
  (when (plist-get contact :stop) (romacs--proc-set proc 'command t)))

(defun romacs--set-stream-coding (proc contact buffer &optional name host service)
  "Set coding for a pipe or socket.  An explicit pair keeps its nil halves.
Only an Internet socket looks up the service's coding systems."
  (let ((coding (plist-get contact :coding)) (systems t))
    (romacs--proc-set
     proc 'decode
     (cond ((consp coding) (car coding))
           (coding)
           (coding-system-for-read)
           ((if buffer (buffer-local-value 'enable-multibyte-characters buffer)
              (default-value 'enable-multibyte-characters))
            (setq systems (and host service
                               (find-operation-coding-system 'open-network-stream name buffer host service)))
            (if (consp systems) (car systems) (car-safe default-process-coding-system)))))
    (romacs--proc-set
     proc 'encode
     (cond ((consp coding) (cdr coding))
           (coding)
           (coding-system-for-write)
           (enable-multibyte-characters
            (when (eq systems t)
              (setq systems (and host service
                                 (find-operation-coding-system 'open-network-stream name buffer host service))))
            (if (consp systems) (cdr systems) (cdr-safe default-process-coding-system)))))))

(defun make-pipe-process (&rest args)
  "Create and return a bidirectional pipe process.
GNU process.c Fmake_pipe_process."
  (when args
    (romacs--check-keyword-args args)
    (let* ((name (romacs--required-string-keyword args :name))
           (proc (romacs--proc-make name))
           done)
      (unwind-protect
          (let* ((member (plist-member args :buffer))
                 (buffer (if member (car (cdr member)) name)))
            (romacs--proc-pipe proc)
            (when buffer (setq buffer (get-buffer-create buffer)))
            (romacs--proc-set proc 'buffer buffer)
            (romacs--set-stream-contact proc 'pipe args)
            (romacs--proc-set proc 'sentinel (or (plist-get args :sentinel) 'internal-default-process-sentinel))
            (romacs--proc-set proc 'filter (or (plist-get args :filter) 'internal-default-process-filter))
            (romacs--set-stream-flags proc args)
            (unless (or (eq (process-command proc) t) (eq (process-filter proc) t))
              (romacs--proc-set proc 'reading t))
            (romacs--update-process-mark proc)
            (romacs--set-stream-coding proc args buffer)
            (romacs--setup-process-coding-systems proc)
            (setq done t))
        (unless done (romacs--proc-remove proc)))
      proc)))

(defun romacs--network-service (service)
  "The TCP port SERVICE names: t for any, an integer, or a numeric string."
  (let (port)
    (cond ((eq service t) (setq port 0))
          ((integerp service) (setq port service))
          ((stringp service)
           (let ((i 0))
             (while (and (< i (length service)) (<= ?0 (aref service i) ?9))
               (setq i (1+ i)))
             (unless (and (> i 0) (= i (length service)))
               (error "Romacs VM resolves only numeric network services: %s" service)))
           (setq port (string-to-number service)))
          (t (signal 'wrong-type-argument (list 'stringp service))))
    (unless (and (<= 0 port) (< port 65536))
      (signal 'error (list (format "Unknown service: %s" service))))
    port))

(defun romacs--network-family (contact address)
  "An explicit ADDRESS names a local socket, regardless of CONTACT's family."
  (cond ((stringp address) 'local)
        (address (error "Romacs VM network processes take only a local socket's path as :local or :remote"))
        (t (let ((family (plist-get contact :family)))
             (cond ((memq family '(nil local ipv4 ipv6)) family)
                   ((integerp family) (error "Romacs VM network processes do not support numeric address families"))
                   (t (error "Unknown address family")))))))

(defun romacs--network-host (host family)
  (cond ((or (eq host 'local) (and (null host) (not (eq family 'local))))
         (if (eq family 'ipv6) "::1" "127.0.0.1"))
        ((or (null host) (stringp host)) host)
        (t (signal 'wrong-type-argument (list 'stringp host)))))

(defun romacs--configure-network-process (proc contact buffer sentinel filter)
  (romacs--set-stream-contact proc 'network contact)
  (romacs--proc-set proc 'buffer buffer)
  (romacs--proc-set proc 'sentinel (or sentinel 'internal-default-process-sentinel))
  (romacs--proc-set proc 'filter (or filter 'internal-default-process-filter))
  (romacs--proc-set proc 'log (plist-get contact :log))
  (romacs--set-stream-flags proc contact))

(defun romacs--network-opened (proc contact server nowait port addresses)
  "Record the socket's ADDRESSES and initial status, before the first wait.
An immediate failure of a :nowait connection runs no sentinel."
  (let ((failed (eq (car-safe addresses) 'failed))
        (local (nth 0 addresses))
        (remote (nth 1 addresses)))
    (when (and addresses server (eql port 0))
      (setq contact (plist-put contact :service (nth 2 addresses))))
    (unless failed
      (unless server (setq contact (plist-put contact :remote remote)))
      (setq contact (plist-put contact :local local)))
    (romacs--proc-set proc 'childp contact)
    (when server (romacs--proc-set proc 'status 'listen))
    (romacs--update-process-mark proc)
    (cond (failed (romacs--proc-set proc 'status (list 'failed (cdr addresses))))
          (nowait (romacs--proc-set proc 'status (list 'connect)))
          (t (romacs--proc-set proc 'reading
                               (or (and (not (eq (process-filter proc) t))
                                        (not (eq (process-command proc) t)))
                                   (and server (null (process-command proc)))))))
    (romacs--setup-process-coding-systems proc)
    (when (and (not failed) (not server) (plist-get contact :tls-parameters))
      (romacs--boot-tls-parameters proc))))

(defun make-network-process (&rest args)
  "Create and return a network server or client process.
GNU process.c Fmake_network_process, for TCP and local stream sockets."
  (when args
    (romacs--check-keyword-args args)
    (when (plist-get args :type) (error "Unsupported connection type"))
    (let* ((name (romacs--required-string-keyword args :name))
           (buffer (plist-get args :buffer))
           (filter (plist-get args :filter))
           (sentinel (plist-get args :sentinel))
           (server (plist-get args :server))
           (nowait (plist-get args :nowait))
           (address (plist-get args (if server :local :remote))))
      (when (and server nowait) (error "`:server' is incompatible with `:nowait'"))
      (or (listp (plist-get args :tls-parameters))
          (signal 'wrong-type-argument (list 'listp (plist-get args :tls-parameters))))
      (let* ((family (romacs--network-family args address))
             (service (unless address (plist-get args :service)))
             (host (unless address (romacs--network-host (plist-get args :host) family)))
             (port (unless (eq family 'local) (romacs--network-service service))))
        (when (and (eq family 'local) (not address))
          (when host
            (message ":family local ignores the :host property")
            (setq args (plist-put args :host nil) host nil))
          (or (stringp service) (signal 'wrong-type-argument (list 'stringp service)))
          (when (and (not server) (<= 108 (string-bytes service))) (error "Service name too long"))
          (setq address service))
        (when buffer (setq buffer (get-buffer-create buffer)))
        (let ((proc (romacs--proc-make name)) done)
          (unwind-protect
              (progn
                (romacs--configure-network-process proc args buffer sentinel filter)
                (romacs--set-stream-coding proc (romacs--proc-get proc 'childp) (process-buffer proc)
                                           name host service)
                (romacs--network-opened
                 proc args server nowait port
                 (romacs--proc-network proc server nowait host (or address port) family args))
                (setq done t))
            (unless done (romacs--proc-remove proc)))
          proc)))))

(defun format-network-address (address &optional omit-port)
  "Convert network ADDRESS from internal format to a string.
GNU process.c Fformat_network_address: a 4 or 5 element vector is an
IPv4 address, an 8 or 9 element one IPv6, each with a port unless
OMIT-PORT; a string (a local socket's path) is itself; a cons is its
family; nil for anything else, or for an element out of range."
  (cond ((null address) nil)
        ((stringp address) address)
        ((vectorp address)
         (let* ((size (length address))
                (spec (cond ((or (= size 4) (and (= size 5) omit-port)) (cons "%d.%d.%d.%d" 4))
                            ((= size 5) (cons "%d.%d.%d.%d:%d" 5))
                            ((or (= size 8) (and (= size 9) omit-port)) (cons "%x:%x:%x:%x:%x:%x:%x:%x" 8))
                            ((= size 9) (cons "[%x:%x:%x:%x:%x:%x:%x:%x]:%d" 9))))
                (args (and spec (append (substring address 0 (cdr spec)) nil)))
                (valid spec)
                (i 0))
           (dolist (item args)
             (unless (and (fixnump item) (<= 0 item 65535)
                          (or (> (cdr spec) 5) (>= i 4) (<= item 255)))
               (setq valid nil))
             (setq i (1+ i)))
           (and valid (apply #'format (car spec) args))))
        ((consp address) (format "<Family %d>" (car address)))))

;; server_accept_connection's coding systems: SERVER's, set up for PROC.
(defun romacs--inherit-server-coding (proc server buffer)
  "Give PROC, a connection SERVER accepted into BUFFER, SERVER's coding
systems and set them up (setup_process_coding_systems)."
  (romacs--proc-set proc 'decode (romacs--proc-get server 'decode))
  (romacs--proc-set proc 'encode (romacs--proc-get server 'encode))
  (romacs--proc-set proc 'inherit-coding
                    (and buffer (romacs--proc-get server 'inherit-coding)))
  (romacs--setup-process-coding-systems proc))

(defun romacs--client-contact (server host service remote local)
  "Copy SERVER's contact and substitute its client's addresses."
  (let ((contact (copy-sequence (romacs--proc-get server 'childp))))
    (setq contact (plist-put contact :server nil))
    (setq contact (plist-put contact :host host))
    (when service (setq contact (plist-put contact :service service)))
    (setq contact (plist-put contact :remote remote))
    (if local (plist-put contact :local local) contact)))

(defun romacs--open-server-client (server accepted)
  "Attach ACCEPTED to a process, then tell SERVER's log and the new sentinel."
  (let* ((connection (nth 0 accepted))
         (host (nth 1 accepted))
         (service (nth 2 accepted))
         (remote (nth 3 accepted))
         (local (nth 4 accepted))
         (suffix (nth 5 accepted))
         (filter (process-filter server))
         (buffer (when (memq filter '(internal-default-process-filter t))
                   (let ((base (if (process-buffer server)
                                   (buffer-name (process-buffer server))
                                 (process-name server))))
                     (and base (get-buffer-create (concat base suffix))))))
         (proc (romacs--proc-make (concat (process-name server) suffix))))
    ;; An accepted client takes its server's lock (process.c:5116).
    (set-process-thread proc (process-thread server))
    (romacs--proc-set proc 'childp (romacs--client-contact server host service remote local))
    (romacs--proc-set proc 'plist (copy-sequence (process-plist server)))
    (romacs--proc-set proc 'type 'network)
    (romacs--proc-set proc 'buffer buffer)
    (romacs--proc-set proc 'sentinel (process-sentinel server))
    (romacs--proc-set proc 'filter filter)
    (romacs--frame-as server (romacs--proc-attach proc connection))
    (romacs--proc-set proc 'status 'run)
    (romacs--inherit-server-coding proc server buffer)
    (let ((host-string (if (stringp host) host "-")))
      (when (romacs--proc-get server 'log)
        (funcall (romacs--proc-get server 'log) server proc (concat "accept from " host-string "\n")))
      (romacs--exec-sentinel proc (concat "open from " host-string "\n")))))

(defun romacs--server-accept-connection (server)
  "server_accept_connection: accept one client of SERVER."
  (let ((accepted (romacs--proc-accept server)))
    (cond
     ((null accepted) nil)
     ((eq (car accepted) 'error)
      (when (romacs--proc-get server 'log)
        (funcall (romacs--proc-get server 'log) server nil
                 (concat "accept failed with code" (number-to-string (cdr accepted)) "\n"))))
     (t (romacs--open-server-client server accepted)))))

;;; process-creation.el ends here
