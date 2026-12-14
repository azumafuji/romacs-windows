;;; romacs-agent-service-peer.el --- Agent connections, handshake and page tokens  -*- lexical-binding: t -*-
;; SPDX-License-Identifier: GPL-3.0-or-later
;; Maintainer: Thanos Apollo <public@thanosapollo.org>

;;; Commentary:
;; Start here for the handshake on a direct or relayed connection and for
;; the lifetime of a client's page tokens.

;;; Code:

(require 'cl-lib)
(require 'romacs-agent)
(require 'romacs-agent-rpc)

(defconst romacs-agent-service-version '(1 1)
  "The protocol version served: major, minor.")

(defconst romacs-agent-service--unit-budget (* 768 1024)
  "The bytes of units one reply holds at most (Framing).")

(defconst romacs-agent-service--token-life 60
  "Seconds a continuation token lives unused.")

(defconst romacs-agent-service--tokens-held 4
  "The continuation tokens one connection may hold.")

(defvar romacs-agent-service--peers nil "The connections, as `romacs-agent-rpc's.")
(defvar romacs-agent-service--generation nil "This service's generation: a UUID made at its start.")
(defvar romacs-agent-service-init-failure nil
  "What failed as this service's process loaded its user's init, as said,
or nil: told every client in hello's server info (`init_failure').")

(cl-defstruct (romacs-agent-service--peer (:constructor romacs-agent-service--peer-make) (:copier nil))
  "Connection state after the transport and hello exchanges.
TOKENS holds continuations as (TOKEN TIME . STATE).  OPEN maps session
ids to `romacs-agent-service--subscription' records."
  hello identity instance watching tokens (open (make-hash-table :test #'equal)))

(define-error 'romacs-agent-service-error "Agent protocol error")

(defun romacs-agent-service--fail (code kind message &optional data)
  (signal 'romacs-agent-service-error (list code kind message data)))

(defun romacs-agent-service--connect-peer (process identity)
  (let* ((peer (romacs-agent-service--peer-make :identity identity))
         (rpc (romacs-agent-rpc-make process peer)))
    (process-put process 'romacs-agent-rpc rpc)
    (push rpc romacs-agent-service--peers)))

(defun romacs-agent-service--accept (_listener process _message)
  (romacs-agent-service--connect-peer
   process (romacs-agent-rpc-object "via" "local" "login" (user-login-name))))

(defun romacs-agent-service--accept-relayed (_listener process _message)
  "Wait for a relay's first message, `agents/transport', to name the caller."
  (romacs-agent-service--connect-peer process nil))

(defun romacs-agent-service--transport (rpc message)
  "Bind RPC, a relay's connection, to the caller MESSAGE names: its first
message, `agents/transport', whose via is the tailnet's or ssh's.  Any
other first message closes it."
  (let* ((params (gethash "params" message))
         (via (and (hash-table-p params) (car (member (gethash "via" params) '("tailnet" "ssh"))))))
    (if (and (equal (gethash "method" message) "agents/transport") via
             (stringp (gethash "login" params)))
        (setf (romacs-agent-service--peer-identity (romacs-agent-rpc-data rpc))
              (romacs-agent-rpc-object "via" via "login" (gethash "login" params)
                                       "peer" (let ((peer (gethash "peer" params))) (if (stringp peer) peer :null))))
      (romacs-agent-rpc-close rpc))))

(defun romacs-agent-service--hello (rpc params)
  "`agents/hello': the version both speak, this service, the caller's identity."
  (let* ((version (gethash "version" params))
         (major (and (vectorp version) (> (length version) 1) (aref version 0)))
         (minor (and major (aref version 1))))
    (unless (and (equal (gethash "protocol" params) "romacs-agents") (integerp major) (integerp minor))
      (romacs-agent-service--fail -32602 "bad-params" "Say protocol romacs-agents and version [MAJOR, MINOR]"))
    (unless (= major (car romacs-agent-service-version))
      (romacs-agent-service--fail -32013 "unsupported" "Another major version"
                                  (romacs-agent-rpc-object "served" (vconcat romacs-agent-service-version))))
    (let ((peer (romacs-agent-rpc-data rpc)) (client (gethash "client" params)))
      (setf (romacs-agent-service--peer-hello peer) t
            (romacs-agent-service--peer-instance peer)
            (let ((instance (and (hash-table-p client) (gethash "instance" client)))) (and (stringp instance) instance)))
      (romacs-agent-rpc-object
       "version" (vector major (min minor (cadr romacs-agent-service-version)))
       "server" (romacs-agent-rpc-object "host" (system-name) "build" emacs-version
                                         "generation" romacs-agent-service--generation
                                         "init_failure" (or romacs-agent-service-init-failure :null))
       "identity" (romacs-agent-service--peer-identity peer)
       "capabilities" []))))

(defun romacs-agent-service--peer-key (peer)
  "Who PEER is, as its commands and drafts are kept: its login and its
client's instance."
  (let ((identity (romacs-agent-service--peer-identity peer)))
    (format "%s %s" (or (and (hash-table-p identity) (gethash "login" identity)) "")
            (or (romacs-agent-service--peer-instance peer) ""))))

(defun romacs-agent-service--actor (rpc)
  "RPC's caller as the actor answering (`romacs-agent-respond'): its user,
its login and its client's instance as it said them."
  (let* ((peer (romacs-agent-rpc-data rpc)) (identity (romacs-agent-service--peer-identity peer)))
    (list :kind 'user
          :login (let ((login (and (hash-table-p identity) (gethash "login" identity)))) (and (stringp login) login))
          :client (romacs-agent-service--peer-instance peer))))

;;; Paging

(defun romacs-agent-service--page-units (units budget &optional started)
  "Take whole JSON UNITS up to BUDGET bytes, in order.
Take at least one unless the page already STARTED with other units.
Return (VECTOR-TAKEN REST-OF-UNITS BYTES-LEFT)."
  (let (taken)
    (catch 'full
      (while units
        (let ((bytes (string-bytes (json-serialize (car units)))))
          (when (and (or started taken) (> bytes budget))
            (throw 'full nil))
          (cl-decf budget bytes)
          (push (pop units) taken))))
    (list (vconcat (nreverse taken)) units budget)))

(defun romacs-agent-service--expired-p (entry)
  (> (- (float-time) (cadr entry)) romacs-agent-service--token-life))

(defun romacs-agent-service--token (rpc state)
  "A continuation token of RPC's for STATE; its oldest token dies when it
holds too many."
  (let* ((peer (romacs-agent-rpc-data rpc))
         (token (substring (romacs-agent--uuid) 0 18))
         (tokens (cons (cons token (cons (float-time) state)) (romacs-agent-service--peer-tokens peer))))
    (setf (romacs-agent-service--peer-tokens peer) (seq-take tokens romacs-agent-service--tokens-held))
    token))

(provide 'romacs-agent-service-peer)
;;; romacs-agent-service-peer.el ends here
