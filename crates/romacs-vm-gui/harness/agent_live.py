#!/usr/bin/env python3
"""Agent sessions (lisp/romacs/agents/romacs-agent.el, romacs-agent-host, the
reconnecting romacs-mcp relay) in a private headless labwc, HOME, XDG and
TMPDIR, with fake_harness.py speaking Claude Code's stream-json in place of
`claude' (no model is called).

  limit_move  queued input and parent wakes across account usage limits.
              Use a short private XDG_RUNTIME_DIR for the agent sockets.
  providers  two instances of one harness: each harness gets its own
             CLAUDE_CONFIG_DIR (the default instance none); a resume after a
             restart uses the recorded one; a missing directory is refused.
  session    a session reads a buffer, edits it through romacs_buffer_edit,
             evaluates on the main VM, and its chat buffer shows each step;
             an approval the harness asks for is answered as the user says,
             with the tool's input written back unchanged; an interrupt ends
             a long turn; closing and showing the window keeps the session.
  survive    `romacs --stop' during a long turn, then a new server: the
             session is attached again, the turn completes in the journal
             and the chat, and the harness pid is the same; the harness's
             next call meets the new instance and retries once.
  renew      a session renewed by hand: its thread read in a worker VM, a
             new conversation's run (--session-id), its next message briefed;
             a resume whose launch fails ends the session failed, saying why.
  outcome    a call running when the server is killed is answered `outcome
             unknown' and romacs_call_outcome says `unknown', and it ran
             once; a call made while no server listens is `not executed'
             and has no effect.
  budget     `(while t)' under budgetMs 1000 is quit within 1.1 s, its
             answer saying the deadline fired (romacs#237), and the next
             command is not; C-g during a 10 s agent evaluation quits it at
             once.
  unit       with the user manager, a session's unit ends a grandchild the
             harness started when the session stops.
  host       the supervisor alone: a harness writing 4 MB and exiting
             while the attached server never reads; and a harness whose
             descendant holds its stdin unread, one server blocked writing
             to it and another stealing the attachment: each time the exit
             is journaled and the supervisor ends.
  deadline   with a 2 s reply timeout: a call still running past it is
             answered `outcome unknown' (romacs_call_outcome: done, it ran
             once); a call queued behind a busy editor is withdrawn,
             answered `not executed', and never runs.
  mcp_tour   every Romacs MCP tool called once through romacs_mcp_client, as
             an agent's client calls them: the server's instructions name
             the entry points, romacs_help lists the groups, observe gives a
             buffer summary by default and names conversations only when
             asked.
  instances  T3 Code's provider instances as a source (`t3' in the providers
             list): capabilities list them with their sources, a T3 account
             overlay is disabled with why, a T3 id starts its instance.
  rpc        a harness added by its driver alone (fakerpc.el, fake_rpc.py):
             a persistent JSON-RPC harness with startup steps (initialize,
             session/new or session/load), approvals, a server restart in
             the middle of its startup, a stop and resume, and its history
             listed, viewed and imported, one conversation id in two
             configuration directories two sessions.
  logging    a server keeps its own session record: errors with their
             functions, slow commands, its end.
  board_keys  the agent board by real keys: RET on a project opens its
             first row (a transcript, in the Settled section, where it has
             no thread), "more" shows
             every transcript, a thread gone since the board was drawn is
             said so and the board drawn again.
  chat_menu  the chat's actions menu by its key, its workers at work,
             across the UI review's themes.
  history_view  a harness transcript's read-only view, as a chat's
             transcript, across the UI review's themes.
  select     a new model or effort in a running session: live between
             turns, armed during one, restarted when refused, carried by
             Codex's next turn, across a server restart.
  start_picker  a session started by real keys through the palette of
             instances and models, with an effort; the first session's
             models kept once.
  environment  a harness sees none of the editor's own launch variables.
  gone_cwd   a delegated Claude or Codex task whose directory disappears
             while attached or after reaping answers two messages from an
             existing directory and is told where it runs once.
  unicode    non-ASCII (’, é, CJK, emoji, a combining mark, a raw byte)
             through prompts, replies, the journal, titles, tools, Codex
             and history.
  launcher   an editor started with no --server, restarted with its
             sessions detached: the next one serves the same agents'
             endpoint at once, sessions pinned to an ended editor's
             per-process path reach it by a link, stale ones go.
  composer   real keys typed into a chat's composer: before the first
             prompt, after a turn, DEL, after M-> and a recenter in a long
             wrapped transcript; no command signals.
  history    the harnesses' own transcripts (fixtures in private
             configuration directories) listed per project, opened
             read-only, resumed through the harness's own resume, and
             never written.
  probe      sessions (1, 10, 100): one event dispatched to one session;
             a session's call log (1, 100, 1000 calls): recording one and
             looking one up; a chat of 1, 100, 1000 tool calls: one result;
             withdrawing one call among 1, 16, 64 queued.

usage: agent_live.py --romacs BIN --output DIR [--workflow NAME]... [--tools DIR]
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import sqlite3
import struct
import signal
import subprocess
import sys
import time
import zlib

import parity_live
from romacs_mcp_client import RomacsMcp
import server_live
from server_live import Server, lisp


def patient(seconds):
    """SECONDS, stretched by how loaded the host is: a wait that holds at
    rest holds when the train runs the machine at several times its cores."""
    return seconds * load_factor()[1]


def load_factor():
    """(LOAD, FACTOR): the host's 1-minute load and what a wait is stretched by."""
    load = os.getloadavg()[0]
    return load, min(4.0, max(1.0, load / (os.cpu_count() or 1)))


def outlasted(what, took, seconds):
    """Say on stderr that a wait for WHAT took TOOK seconds, past its
    SECONDS at rest: a slowdown the stretch let pass is still seen."""
    load, factor = load_factor()
    print(f'agent_live: slow wait: {what} took {took:.1f}s, over its {seconds}s at rest '
          f'(load {load:.0f}, factor {factor:.2f})', file=sys.stderr, flush=True)


def until(predicate, seconds, what):
    """`server_live.until', its deadline `patient'; one that outlasts its
    deadline at rest is said (`outlasted')."""
    started = time.time()
    try:
        return server_live.until(predicate, patient(seconds), what)
    finally:
        if time.time() - started > seconds:
            outlasted(what, time.time() - started, seconds)

HARNESS = Path(__file__).resolve().parent / 'fake_harness.py'
TREE = Path(__file__).resolve().parents[3]
CODEX = Path(__file__).resolve().parent / 'fake_codex.py'
RPC = Path(__file__).resolve().parent / 'fake_rpc.py'
RPC_DRIVER = Path(__file__).resolve().parent / 'fakerpc.el'
# What every process a run starts inherits, its value the run's private
# tree: supervisors start detached (setsid) or as user units, out of the
# harness's process tree, so they are found by it.
MARK = 'AGENT_LIVE_RUN'


def marked_processes(prefix):
    """The processes whose MARK lies under PREFIX, a path."""
    found = []
    for proc in Path('/proc').glob('[0-9]*'):
        try:
            entries = (proc / 'environ').read_bytes().split(b'\0')
        except OSError:
            continue
        for entry in entries:
            if entry.startswith(MARK.encode() + b'='):
                value = entry[len(MARK) + 1:].decode(errors='replace')
                if value == prefix or value.startswith(prefix.rstrip('/') + '/'):
                    found.append(int(proc.name))
    return found


def end_marked(prefix, seconds=10):
    """End every process marked under PREFIX, those started meanwhile too;
    the pids it ended, all gone when it returns, else it raises."""
    ended, deadline = [], time.time() + seconds
    while (found := marked_processes(prefix)):
        if time.time() > deadline:
            raise RuntimeError(f'processes of {prefix} not ended: {found}')
        for pid in found:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        ended += [pid for pid in found if pid not in ended]
        time.sleep(0.05)
    return ended


def unit_ended(unit, seconds=10):
    """Wait until the user unit UNIT is no longer running, its ExecStopPost
    done; at once when no user manager answers (a server run detached)."""
    def state():
        done = subprocess.run(['systemctl', '--user', 'show', '-p', 'ActiveState', '--value', unit],
                              capture_output=True, text=True)
        return done.stdout.strip() if done.returncode == 0 else 'inactive'
    until(lambda: state() in ('inactive', 'failed'), seconds, f'{unit} ended')


class Agents(Server):
    def __init__(self, args, base, name, env_extra=None):
        super().__init__(args, base, name, env_extra)
        self.calls = self.root / 'harness-calls.jsonl'
        self.env['FAKE_HARNESS_LOG'] = str(self.calls)
        self.env[MARK] = str(self.root.resolve())
        self.work = self.root / 'work'
        # The default instance's directory, as a user who has run Claude Code has.
        (self.home / '.claude').mkdir()

    def up(self):
        self.client('-n')
        self.pid = int(self.eval('(emacs-pid)'))
        self.eval(f"(progn (require 'romacs-agent) (setq romacs-agent-claude-program {lisp(HARNESS)}) t)")

    def start(self, prompt, provider=None):
        named = f' nil {lisp_text(provider)}' if provider else ''
        sid = self.eval(f'(romacs-agent-id (romacs-agent-start {lisp(self.work)} {lisp_text(prompt)}{named}))')
        return sid.strip('"')

    def providers(self, entries):
        """Set `romacs-agent-providers' to ENTRIES: (name, directory) pairs,
        or (name, directory, program, arguments)."""
        def entry(e):
            if len(e) == 2:
                return f'(cons {lisp_text(e[0])} {lisp_text(str(e[1]))})'
            return (f'(list {lisp_text(e[0])} :config-dir {lisp_text(str(e[1]))} :program {lisp_text(str(e[2]))} '
                    f':arguments (list {" ".join(lisp_text(a) for a in e[3])}))')
        self.eval('(setq romacs-agent-providers (list ' + ' '.join(entry(e) for e in entries) + '))')

    def persist(self):
        """This tree's harness settings in the init file too, so a restarted
        Romacs (which runs the init again) has them."""
        home = self.home / '.config/codex-second'
        home.mkdir(parents=True, exist_ok=True)
        with open(self.home / '.config/romacs/init.el', 'a') as init:
            init.write(f"""
(setq romacs-agent-claude-program {lisp(HARNESS)}
      romacs-agent-providers (list (cons "claude" "~/.claude")
                                   (list "codex" :config-dir {lisp_text(str(home))} :program {lisp(CODEX)} :arguments nil)))
""")

    def codex_instance(self):
        """A Codex instance running fake_codex.py, with its own CODEX_HOME
        (not Codex's default ~/.codex, which leaves the variable unset)."""
        home = self.home / '.config/codex-second'
        home.mkdir(parents=True, exist_ok=True)
        self.providers([('claude', '~/.claude'), ('codex', home, CODEX, [])])
        return home

    def codex_runs(self):
        return [e for e in self.logged() if 'codex' in e]

    def tool_results(self):
        """The fake harness's tool calls: (tool, text, error) in order."""
        return [(e['tool'], e['text'], e['error']) for e in self.logged() if 'tool' in e and 'repeated' not in e]

    def config_dirs(self, sid):
        """CLAUDE_CONFIG_DIR of each harness started for SID, in order."""
        return [e.get('config_dir') for e in self.logged() if e.get('started') == sid]

    def s(self, sid):
        return f'(romacs-agent-get {lisp_text(sid)})'

    def send(self, sid, text):
        self.sent = len(self.logged())
        self.eval(f'(romacs-agent-send {self.s(sid)} {lisp_text(text)})')

    def called(self, tool, seconds=30):
        """The fake harness's last call of TOOL since the last send, once it
        is logged: a session may read idle before its call is (the message
        not taken yet), so idle alone never says the call was made."""
        mark = getattr(self, 'sent', 0)
        return until(lambda: next((e for e in reversed(self.logged()[mark:])
                                   if e.get('tool') == tool and 'repeated' not in e), None),
                     seconds, f'{tool} called')

    def state(self, sid):
        return self.eval(f'(romacs-agent-state {self.s(sid)})')

    def idle(self, sid, seconds=30):
        self.until(sid, lambda: self.state(sid) == 'idle', seconds, f'session {sid} idle')

    def until(self, sid, ready, seconds, what):
        """`until', and on its timeout what SID's session holds: what it
        waits on is then in the failure, not lost with the run."""
        try:
            until(ready, seconds, what)
        except RuntimeError as error:
            raise RuntimeError(f'{error}; {self.held(sid)}') from None

    def held(self, sid):
        """SID's state, queue, selection and driver, as the editor has them."""
        try:
            return self.eval(f'(let ((s {self.s(sid)})) (if (not s) "no session" (prin1-to-string (list '
                             ':state (romacs-agent-state s) :queue (romacs-agent-queue s) '
                             ':selection (romacs-agent-pending-selection s) :driver (romacs-agent-driver-state s) '
                             ':dispatch (romacs-agent-dispatch s) :caught-up (romacs-agent-caught-up s) '
                             ':startup (romacs-agent-startup-pending s) :interrupted (romacs-agent-interrupted s) '
                             ':input (romacs-agent-input-seq s) :completed (romacs-agent-completed-seq s) '
                             ':connected (process-live-p (romacs-agent-connection s))))))')[:3000]
        except Exception as error:  # A dead server says so, not hides the timeout.
            return f'(state unreadable: {error!r})'

    def journal(self, sid):
        """SID's records, as the editor reads them wherever they are kept:
        its journal, or the agents' database once they are moved there.
        Written to a file, not printed: a session's records outgrow what one
        eval may print."""
        out = self.root / 'journal.json'
        self.eval(f'(let ((session {self.s(sid)}) (records nil) (coding-system-for-write (quote utf-8))) '
                  '(when session (romacs-agent--read-journal session (lambda (record) (push record records)))) '
                  f'(with-temp-file {lisp(out)} '
                  '(insert (decode-coding-string (json-serialize (vconcat (nreverse records))) (quote utf-8)))) t)')
        try:
            return json.loads(out.read_text(encoding='utf-8'))
        finally:
            out.unlink()

    def results(self, sid):
        return [r['out'].get('result') for r in self.journal(sid)
                if isinstance(r.get('out'), dict) and r['out'].get('type') == 'result']

    def chat(self, sid):
        return parity_live.read_sexp(self.eval(
            f'(with-current-buffer (romacs-agent-show {self.s(sid)}) (buffer-substring-no-properties (point-min) (point-max)))'))

    def harness_pid(self, sid):
        host = json.loads((self.home / '.local/state/romacs/agents' / sid / 'host.json').read_text())
        return host['harness']

    def logged(self):
        """The fake harnesses' log, its whole lines: one a fake writes this
        moment has no newline yet, and is read next time."""
        if not self.calls.exists():
            return []
        return [json.loads(line) for line in self.calls.read_text().split('\n')[:-1] if line]

    def restart(self):
        """A new server: what a user's next `romacs' starts."""
        self.client('-n')
        self.pid = int(self.eval('(emacs-pid)'))
        self.eval(f"(progn (require 'romacs-agent) (setq romacs-agent-claude-program {lisp(HARNESS)}) "
                  "(romacs-agent-restore) t)")

    def close(self):
        # Every process this tree started carries MARK: the editor, its
        # sessions' supervisors (detached or user units), their harnesses
        # and MCP relays.  They end with it, whatever host.json still names
        # (a workflow may remove a session's directory).  A server run as a
        # user unit leaves one more once it is gone: the unit's ExecStopPost
        # (`romacs --server-exited'), which systemd starts after the editor
        # ends, so the tree is swept again once the unit has stopped.
        try:
            end_marked(str(self.root.resolve()))
            unit_ended(f'romacs-server-{self.name}')
            end_marked(str(self.root.resolve()))
        finally:
            super().close()


def lisp_text(text):
    return parity_live.lisp_string(text)


def session(args, base):
    a = Agents(args, base, 'ag')
    try:
        a.up()
        # Asked, not allowed: the default allows every tool call unasked.
        a.eval("(setq romacs-agent-approval-policy 'ask)")
        sid = a.start('say hello from the fake harness')
        a.idle(sid)
        a.eval('(with-current-buffer (get-buffer-create "notes") (erase-buffer) (insert "alpha beta\\n") t)')
        a.send(sid, 'call romacs_buffer_read {"instance": "?", "name": "notes", "start": 1, "maxChars": 100}')
        a.idle(sid)
        a.send(sid, 'call romacs_buffer_edit {"instance": "?", "name": "notes", '
                    '"edits": [{"start": 1, "end": 6, "text": "ALPHA"}]}')
        a.idle(sid)
        edited = a.eval('(with-current-buffer "notes" (buffer-string))')
        answered = len(a.results(sid))
        a.send(sid, 'call romacs_eval {"instance": "?", "code": "(+ 20 22)"}')
        a.idle(sid)
        # Its own turn's result, not the one before (idle may be that turn's).
        evaluated = until(lambda: (lambda r: len(r) > answered and r[-1])(a.results(sid)), 30, 'eval answered')
        a.send(sid, 'ask touch approved.txt')
        until(lambda: a.state(sid) == 'waiting-approval', 20, 'approval raised')
        a.eval(f'(let ((s {a.s(sid)})) (romacs-agent-respond s (car (hash-table-keys (romacs-agent-approvals s))) t nil (quote user)))')
        a.idle(sid)
        approval = next(e['answer'] for e in a.logged() if 'approval' in e)
        a.send(sid, 'slow 200')
        time.sleep(1)
        interrupted_at = time.time()
        a.eval(f'(romacs-agent-interrupt {a.s(sid)})')
        a.idle(sid)
        interrupt_s = time.time() - interrupted_at
        a.eval("(romacs--native-window 'hide)")
        a.client('-n')
        attached = a.eval(f'(and (process-live-p (romacs-agent-connection {a.s(sid)})) t)')
        chat = a.chat(sid)
        result = {'edited': edited, 'evaluated': evaluated, 'approval': approval, 'interrupt_s': round(interrupt_s, 2),
                  'attached_after_reshow': attached,
                  'chat_has': {**{k: k in chat for k in ('❯ say hello', 'hello from the fake harness',
                                                         '⚠ The agent wants to run Bash', 'touch approved.txt',
                                                         '✓ allowed by you',
                                                         # An eval's answer, on its row.
                                                         '⇒ 42')},
                               # A Romacs tool's row: its mark, then its name as words.
                               'indented buffer edit': bool(re.search(r'^  \S+ buffer edit', chat, re.M))}}
        result['ok'] = (edited == '"ALPHA beta\\n"' and evaluated == '42'
                        and approval.get('behavior') == 'allow'
                        and approval.get('updatedInput', {}).get('run_in_background') is False
                        and interrupt_s < 2 and attached == 't' and all(result['chat_has'].values()))
        return result
    finally:
        a.close()


def survive(args, base):
    a = Agents(args, base, 'sv')
    try:
        a.up()
        sid = a.start('say ready')
        a.idle(sid)
        a.send(sid, 'call romacs_eval {"instance": "?", "code": "(emacs-pid)"}')
        a.idle(sid)
        pid_before = a.harness_pid(sid)
        a.send(sid, 'slow 60')
        time.sleep(1)
        a.client('--stop=none')
        until(lambda: not Path(f'/proc/{a.pid}').exists(), 15, 'server gone')
        time.sleep(1)
        a.restart()
        until(lambda: 'slow done' in a.results(sid), 30, 'the turn completed')
        a.idle(sid)
        harness_alive = Path(f'/proc/{pid_before}').exists()
        answered = len(a.results(sid))
        a.send(sid, 'call romacs_eval {"instance": "?", "code": "(emacs-pid)"}')
        a.idle(sid)
        # Its own turn's result, not the one before (idle may be that turn's).
        new_pid = until(lambda: (lambda r: len(r) > answered and r[-1])(a.results(sid)), 30, 'eval answered')
        retries = [e for e in a.logged() if e.get('tool') == 'romacs_eval' and 'mismatch' in e.get('text', '')]
        chat = a.chat(sid)
        result = {'harness_pid_same': a.harness_pid(sid) == pid_before and harness_alive,
                  'eval_after_restart': new_pid, 'server_pid': a.pid, 'instance_retries': len(retries),
                  'chat_has_turn_end': 'line 60' in chat and 'slow done' not in chat or 'done' in chat}
        # The harness ended (stopped), then resumed on its conversation.
        a.eval(f'(romacs-agent-stop {a.s(sid)})')
        until(lambda: a.state(sid) in ('ended', 'detached'), 15, 'session ended')
        a.eval(f'(romacs-agent-resume {a.s(sid)})')
        until(lambda: a.eval(f'(and (process-live-p (romacs-agent-connection {a.s(sid)})) t)') == 't', 15, 'resumed')
        answered = len(a.results(sid))
        a.send(sid, 'say resumed')
        a.idle(sid)
        reply = until(lambda: (lambda r: len(r) > answered and r[-1])(a.results(sid)), 30, 'resumed answered')
        resumed = [e for e in a.logged() if 'started' in e][-1]
        result['resumed'] = '--resume' in resumed['argv'] and resumed['started'] == sid and reply == 'resumed'
        result['ok'] = result['harness_pid_same'] and new_pid == str(a.pid) and len(retries) <= 1 and result['resumed']
        return result
    finally:
        a.close()


def renew(args, base):
    """A session renewed by hand: its thread is read in a worker VM, its
    harness runs anew on a new conversation (--session-id, not --resume),
    and its next message carries the brief.  A resume whose launch fails
    ends the session failed, saying why, and a resume after runs it."""
    a = Agents(args, base, 'rn')
    try:
        a.up()
        sid = a.start('say ready')
        a.idle(sid)
        a.send(sid, 'say before')
        a.idle(sid)
        # Its only session: a renewed run is logged under its new conversation.
        runs = lambda: [e for e in a.logged() if 'started' in e]
        before = len(runs())
        # The editor's readers of a whole thread, and the worker VMs given
        # that read, while the brief is made (a resume's catch-up reads on
        # only from the last record seen).
        a.eval("(progn (defvar rn-reads 0) (defvar rn-workers 0) "
               "(dolist (f '(romacs-agent-events)) "
               "(advice-add f :before (lambda (&rest _) (setq rn-reads (1+ rn-reads))) '((name . rn)))) "
               "(advice-add 'isolate-spawn :before (lambda (f &rest _) (when (eq f 'romacs-agent-renew--thread) "
               "(setq rn-workers (1+ rn-workers)))) '((name . rn))) t)")
        isolates = int(a.eval('(length (isolate-list))'))
        a.eval(f'(progn (setq romacs-agent-renew-summary (quote selection)) (defvar rn-outcome nil) '
               f'(romacs-agent-renew {a.s(sid)} "harness" (lambda (r) (setq rn-outcome r))) t)')
        until(lambda: a.eval('(car rn-outcome)') in (':done', ':error'), 60, 'renewed')
        outcome = a.eval('(prin1-to-string rn-outcome)')
        main_reads, workers = int(a.eval('rn-reads')), int(a.eval('rn-workers'))
        # Its worker of its own let go once it answered: no more live
        # workers than before the renewal.
        until(lambda: int(a.eval('(length (isolate-list))')) <= isolates, 15, 'the renewal worker let go')
        a.eval("(progn (dolist (f '(romacs-agent-events isolate-spawn)) "
               "(advice-remove f 'rn)) t)")
        a.until(sid, lambda: len(runs()) > before, 60, 'a run after the renewal')
        native = a.eval(f'(romacs-agent--native-id {a.s(sid)})').strip('"')
        argv = runs()[-1]['argv']
        a.idle(sid, 60)
        a.send(sid, 'say after')
        a.idle(sid, 60)
        # The record of the message the brief went with, once written to
        # the store (the writer's, a moment after).
        briefed = lambda: [r for r in a.journal(sid) if isinstance(r.get('in'), dict) and r['in'].get('romacsBrief')]
        try:
            until(lambda: briefed(), 15, 'the briefed message recorded')
        except RuntimeError:
            pass
        briefed = briefed()
        result = {'outcome': outcome, 'native': native, 'new_conversation': native != sid,
                  'session_id': argv[argv.index('--session-id') + 1] if '--session-id' in argv else None,
                  'resumed_old': '--resume' in argv, 'briefed': len(briefed), 'main_reads': main_reads, 'workers': workers}
        # Its worker failing (its manifest gone): the renewal fails, said
        # so, and lets the session go, at once.
        manifest = a.home / '.local/state/romacs/agents' / sid / 'manifest.json'
        manifest.rename(manifest.with_suffix('.aside'))
        # Asked once it is free again (its last turn's end settles first).
        until(lambda: a.eval(f'(condition-case nil (progn (setq rn-outcome nil) (romacs-agent-renew {a.s(sid)} "harness" '
                             '(lambda (r) (setq rn-outcome r))) t) (user-error nil))') == 't', 30, 'renewal asked again')
        try:
            until(lambda: a.eval('(car rn-outcome)') in (':done', ':error'), 30, 'a failed renewal answered')
        finally:
            manifest.with_suffix('.aside').rename(manifest)
        result['worker_failed'] = a.eval('(car rn-outcome)')
        result['let_go'] = a.eval(f'(romacs-agent--held-p {a.s(sid)})')
        # A resume whose launch fails ends failed, saying why; the next runs.
        a.eval(f'(romacs-agent-stop {a.s(sid)})')
        until(lambda: a.state(sid) in ('ended', 'detached'), 15, 'session ended')
        a.eval("(advice-add 'romacs-agent--argv :override (lambda (&rest _) (error \"forced failure\")) "
               "'((name . rn-forced)))")
        failed = a.eval(f'(condition-case err (progn (romacs-agent-resume {a.s(sid)}) nil) (error (error-message-string err)))')
        result['failed_state'] = a.state(sid)
        result['failed_said'] = a.eval(f'(romacs-agent-reply {a.s(sid)})')
        a.eval("(advice-remove 'romacs-agent--argv 'rn-forced)")
        runs_failed = len(runs())
        a.eval(f'(romacs-agent-resume {a.s(sid)})')
        a.until(sid, lambda: len(runs()) > runs_failed, 60, 'a run after the failed resume')
        a.idle(sid, 60)
        result['raised'] = failed
        logged = a.eval('(progn (romacs-usage-log-flush) romacs-usage-log-file)')
        usage = Path(parity_live.read_sexp(logged)) if logged not in ('nil', '') else None
        result['usage_logged'] = bool(usage and usage.exists() and 'agent-unstarted' in usage.read_text())
        result['ok'] = (':done' in outcome and main_reads == 0 and workers == 1 and result['new_conversation'] and result['session_id'] == native
                        and not result['resumed_old'] and result['briefed'] == 1
                        and 'forced failure' in (failed or '') and result['failed_state'] == 'unstarted'
                        and 'forced failure' in result['failed_said'] and result['usage_logged']
                        and result['worker_failed'] == ':error' and result['let_go'] == 'nil')
        return result
    finally:
        a.close()


def providers(args, base):
    """Two instances of one harness, as T3 Code runs "Claude" and a second
    account: each harness gets its instance's CLAUDE_CONFIG_DIR, the default
    instance none (the editor's own value is not passed on); a session
    resumed after a restart runs in the directory it recorded, though the
    instance now names another; a missing directory is refused clearly."""
    a = Agents(args, base, 'pv', {'CLAUDE_CONFIG_DIR': '/inherited/claude'})
    try:
        a.up()
        second, moved = a.home / '.config/claude/second', a.home / '.config/claude/moved'
        second.mkdir(parents=True)
        moved.mkdir(parents=True)
        a.providers([('claude', '~/.claude'), ('claude2', second)])
        first = a.start('say one')
        other = a.start('say two', 'claude2')
        a.idle(first)
        a.idle(other)
        started = {'default': a.config_dirs(first), 'claude2': a.config_dirs(other)}
        # The board names each session's harness, its account on hover.
        hovers = parity_live.read_sexp(a.eval('(progn (require (quote romacs-agent-board)) (with-temp-buffer (romacs-agent-board-mode) '
                                              '(romacs-list-draw (romacs-agent-board-rows (romacs-agent-summary nil) '
                                              'nil (romacs-agent-board--view)) 120) '
                                              '(let ((pos (point-min)) (found nil)) '
                                              '(while (setq pos (next-single-property-change pos (quote help-echo))) '
                                              '(let ((h (get-text-property pos (quote help-echo)))) '
                                              '(when (and (stringp h) (string-prefix-p "account " h)) (push (substring h 8) found)))) '
                                              'found)))'))
        shown = sorted(set(hovers or []))
        a.eval(f'(romacs-agent-stop {a.s(other)})')
        until(lambda: a.state(other) in ('ended', 'detached'), 15, 'session ended')
        a.client('--stop=none')
        until(lambda: not Path(f'/proc/{a.pid}').exists(), 15, 'server gone')
        a.restart()
        a.providers([('claude', '~/.claude'), ('claude2', moved)])
        a.eval(f'(romacs-agent-resume {a.s(other)})')
        until(lambda: a.eval(f'(and (process-live-p (romacs-agent-connection {a.s(other)})) t)') == 't', 15, 'resumed')
        a.send(other, 'say resumed')
        a.idle(other)
        resumed = [e for e in a.logged() if e.get('started') == other][-1]
        a.providers([('claude', '~/.claude'), ('claude3', a.home / 'missing')])
        refused = a.eval(f'(let ((n (hash-table-count romacs-agent--sessions))) (condition-case err '
                         f'(romacs-agent-start {lisp(a.work)} nil nil "claude3") '
                         f'(user-error (list (cadr err) (= n (hash-table-count romacs-agent--sessions))))))')
        # The default directory, named and missing, is refused too.
        (a.home / '.claude').rmdir()
        default_missing = a.eval(f'(condition-case err (romacs-agent-start {lisp(a.work)} nil nil "claude") '
                                 '(user-error (cadr err)))')
        result = {'started': started, 'dashboard': shown, 'resumed_config_dir': resumed.get('config_dir'),
                  'resumed_with': '--resume' in resumed['argv'], 'missing': refused, 'default_missing': default_missing}
        result['ok'] = (started == {'default': [None], 'claude2': [str(second)]}
                        and sorted(shown) == ['claude', 'claude2']
                        and resumed.get('config_dir') == str(second) and result['resumed_with']
                        and 'does not exist' in refused and str(a.home / 'missing') in refused and refused.endswith(' t)')
                        and f'{a.home}/.claude does not exist' in default_missing)
        return result
    finally:
        a.close()


def outcome(args, base):
    a = Agents(args, base, 'oc')
    try:
        a.up()
        sid = a.start('say ready')
        a.idle(sid)
        effects = a.root / 'effects.txt'
        a.send(sid, 'call romacs_eval {"instance": "?", "code": '
                    + json.dumps(f'(progn (append-to-file "ran\\n" nil {lisp(effects)}) (sleep-for 4) 1)')
                    + ', "budgetMs": 0}')
        until(lambda: effects.exists(), 20, 'the call ran')
        os.kill(a.pid, signal.SIGKILL)
        until(lambda: not Path(f'/proc/{a.pid}').exists(), 10, 'server killed')
        a.restart()
        until(lambda: any('outcome_of' in e for e in a.logged()), 30, 'outcome asked')
        asked = next(e for e in a.logged() if 'outcome_of' in e)['outcome']
        a.idle(sid)
        ran_once = effects.read_text().count('ran') == 1
        # A call made while no server listens.
        late = a.root / 'late.txt'
        a.send(sid, 'later 3 call romacs_eval {"instance": "?", "code": '
                    + json.dumps(f'(append-to-file "late\\n" nil {lisp(late)})') + '}')
        time.sleep(.5)
        a.client('--stop=none')
        until(lambda: not Path(f'/proc/{a.pid}').exists(), 15, 'server gone')
        # The relay holds a call while no Romacs listens (HOLD, 30 s,
        # crates/romacs-mcp/src/reconnect.rs), then answers it not executed.
        until(lambda: sum(1 for e in a.logged() if e.get('tool') == 'romacs_eval' and 'not executed' in e.get('text', '')) >= 1,
              45, 'not executed while down')
        not_executed = not late.exists()
        a.restart()
        result = {'outcome_after_kill': asked, 'ran_once': ran_once, 'not_executed_had_no_effect': not_executed}
        result['ok'] = '"unknown"' in asked and ran_once and not_executed
        return result
    finally:
        a.close()


def budget(args, base):
    a = Agents(args, base, 'bd')
    try:
        a.up()
        sid = a.start('say ready')
        a.idle(sid)
        a.send(sid, 'call romacs_eval {"instance": "?", "code": "(while t)", "budgetMs": 1000}')
        a.idle(sid, 20)
        spent = a.called('romacs_eval')
        log = (a.home / '.local/state/romacs/agents' / sid / 'calls.jsonl').read_text().splitlines()
        records = [json.loads(line) for line in log]
        server_ms = max((r.get('ms', 0) for r in records if r.get('tool') == 'romacs_eval'), default=None)
        # A call that ends before its 300 ms budget; the budget then passes
        # while the next command, a second long, runs: it must not be quit.
        a.send(sid, 'call romacs_eval {"instance": "?", "code": "1", "budgetMs": 300}')
        a.idle(sid)
        after = a.eval('(let ((end (+ (float-time) 1)) (n 0)) (while (< (float-time) end) (setq n (1+ n))) (if (> n 0) 2000000 0))')
        a.keyboard_ready()
        time.sleep(1.5)  # the readiness probe's C-g presses, all taken
        mark = a.root / 'running.txt'
        busy = f'(progn (write-region "x" nil {lisp(mark)}) (let ((end (+ (float-time) 10))) (while (< (float-time) end))) 1)'
        a.send(sid, 'call romacs_eval {"instance": "?", "code": ' + json.dumps(busy) + ', "budgetMs": 0}')
        until(lambda: mark.exists(), 20, 'agent eval running')
        time.sleep(.3)
        pressed = time.time()
        a.keys('-M', 'ctrl', '-k', 'g', '-m', 'ctrl')
        until(lambda: any(e.get('tool') == 'romacs_eval' and e['t'] > pressed for e in a.logged()), 15, 'eval quit')
        quit = next(e for e in reversed(a.logged()) if e.get('tool') == 'romacs_eval')
        quit['seconds'] = quit['t'] - pressed
        result = {'budget_seconds': round(spent['seconds'], 3), 'budget_server_ms': server_ms, 'budget_text': spent['text'][:80], 'next_command': after,
                  'cg_seconds': round(quit['seconds'], 3), 'cg_text': quit['text'][:80]}
        result['ok'] = (server_ms is not None and server_ms < 1100 and spent['text'].startswith('Deadline:') and after == '2000000'
                        and quit['seconds'] < .5 and 'Quit' in quit['text'])
        return result
    finally:
        a.close()


def sockets(args, base):
    """romacs#262: once the sessions it ran have ended, whether the editor
    ended them (`romacs-agent-stop') or their directories went (a test's
    tree removed with its harnesses waiting), no supervisor of this tree is
    left and the editor has closed every socket it had on them.  Told by
    those sockets themselves, found while the sessions run, not by a
    count: the editor opens sockets of its own meanwhile."""
    a = Agents(args, base, 'sk')
    agents = a.home / '.local/state/romacs/agents'
    ss = shutil.which('ss') or '/usr/sbin/ss'

    def editor_sockets():
        """The inodes of the editor's sockets, from its fd table: an editor
        gone fails, not an empty table."""
        try:
            fds = list(Path(f'/proc/{a.pid}/fd').iterdir())
        except FileNotFoundError:
            raise RuntimeError('the editor exited') from None
        found = set()
        for fd in fds:
            try:
                link = os.readlink(fd)
            except OSError:
                continue
            if link.startswith('socket:['):
                found.add(link[8:-1])
        return found

    def hosts():
        found = []
        for proc in Path('/proc').iterdir():
            try:
                argv = (proc / 'cmdline').read_bytes().split(b'\0')
            except OSError:
                continue
            if argv and argv[0].endswith(b'romacs-agent-host') and str(agents).encode() in b' '.join(argv):
                found.append(int(proc.name))
        return found

    def exited(pid):
        """Whether PID's process is gone or a zombie: its fds closed either way."""
        try:
            stat = Path(f'/proc/{pid}/stat').read_bytes()
        except FileNotFoundError:
            return True
        return stat[stat.rindex(b')') + 2:][:1] in (b'Z', b'X')

    def on_supervisors(pids):
        """The editor's sockets connected to the supervisors PIDS: the peers
        of the sockets they hold connected, by `ss'.  Read as bytes and
        only their own lines, from the end (the peer's inode is the last
        field before `users:'): no other socket's address is parsed."""
        out = subprocess.run([ss, '-xapH'], capture_output=True, check=True).stdout
        marks = [f'pid={pid},'.encode() for pid in pids]
        peers = set()
        for line in out.splitlines():
            # The owners are the last ` users:' (a path may hold the text too).
            head, _, owners = line.rpartition(b' users:')
            if any(mark in owners for mark in marks):
                fields = head.split()
                if len(fields) > 1 and fields[1] == b'ESTAB' and fields[-1].isdigit():
                    peers.add(fields[-1].decode())
        return peers & editor_sockets()

    def run(n, end):
        """N sessions run to idle, then ended by END: how many sockets the
        editor had on their supervisors, once every supervisor has exited
        and the editor has closed them all."""
        ids = [a.start(f'say {i}') for i in range(n)]
        for sid in ids:
            a.idle(sid)
        pids = hosts()
        held = on_supervisors(pids)
        if len(held) < n:
            raise RuntimeError(f'{n} sessions but the editor has {len(held)} sockets on their supervisors {pids}')
        end(ids)
        until(lambda: all(exited(pid) for pid in pids) and not hosts(), 30, 'every supervisor ended')
        left = held
        def closed():
            nonlocal left
            left = held & editor_sockets()
            return not left
        try:
            until(closed, 30, 'the editor closed its sockets on them')
        except RuntimeError as err:
            raise RuntimeError(f'{err}: it keeps {len(left)} of the {len(held)} it had, inodes {sorted(left)}') from None
        return len(held)

    try:
        a.up()
        a.work.mkdir(parents=True, exist_ok=True)
        stopped = run(3, lambda ids: [a.eval(f'(romacs-agent-stop {a.s(sid)})') for sid in ids])
        removed = run(3, lambda ids: [shutil.rmtree(agents / sid) for sid in ids])
        alive = bool(editor_sockets())
        return {'held_stopped': stopped, 'held_removed': removed, 'hosts_left': len(hosts()), 'editor_alive': alive,
                'ok': alive and not hosts()}
    finally:
        a.close()


def host(args, base):
    """The supervisor alone: a harness that writes 4 MB and exits 3, an
    attached server that never reads. The exit is journaled and the
    supervisor ends: a stalled reader is detached, not waited on."""
    import socket as sockets
    binary = Path(args.romacs).with_name('romacs-agent-host')
    root = Path(os.environ.get('XDG_RUNTIME_DIR', '/tmp')) / f'anh{os.getpid()}'
    root.mkdir(mode=0o700)
    sock, journal_dir = root / 'host.sock', base / 'host-session'
    # Started here, not by an editor: marked as this run's all the same.
    marked = {**os.environ, MARK: str((base / 'host').resolve())}
    process = subprocess.Popen([str(binary), '--dir', str(journal_dir), '--socket', str(sock), '--',
                                'sh', '-c', 'sleep 0.5; yes line | head -c 4000000; exit 3'],
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=marked)
    try:
        until(lambda: sock.exists(), 10, 'supervisor listening')
        reader = sockets.socket(sockets.AF_UNIX, sockets.SOCK_STREAM)
        reader.connect(str(sock))
        reader.sendall(b'{"attach":{"from":1}}\n')
        started = time.time()
        process.wait(patient(30))
        seconds = time.time() - started
        last = json.loads((journal_dir / 'journal.jsonl').read_text().splitlines()[-1])
        reader.close()
        if seconds > 20:
            outlasted('the flood', seconds, 20)
        flood = {'seconds': round(seconds, 2), 'exit_record': last.get('exit'), 'factor': round(load_factor()[1], 2),
                 'ok': last.get('exit') == 3 and seconds < patient(20)}
        # A harness whose descendant holds its stdin unread: server A blocks
        # writing to it; server B steals the attachment and writes, waiting
        # behind A; only then does the harness exit. Its exit must still be
        # journaled and the supervisor end.
        import threading
        second, go = base / 'host-stuck', base / 'host-go'
        process = subprocess.Popen([str(binary), '--dir', str(second), '--socket', str(sock), '--',
                                    'sh', '-c', f'(sleep 30 <&0 >/dev/null &); while [ ! -e {go} ]; do sleep 0.05; done; exit 4'],
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=marked)
        until(lambda: sock.exists(), 10, 'second supervisor listening')

        def quietly(work):
            # A connection the supervisor's end closes is no failure here.
            def run():
                try:
                    work()
                except OSError:
                    pass
            threading.Thread(target=run, daemon=True).start()

        def reading():
            # A server that reads what it is sent (it is not a stalled one).
            connection = sockets.socket(sockets.AF_UNIX, sockets.SOCK_STREAM)
            connection.connect(str(sock))
            quietly(lambda: [None for _ in iter(lambda: connection.recv(65536), b'')])
            return connection
        first = reading()
        first.sendall(b'{"attach":{"from":1}}\n')
        line = json.dumps({'write': 'x' * 65536}).encode() + b'\n'
        quietly(lambda: [first.sendall(line) for _ in range(8)])
        time.sleep(1)  # A's writes fill the harness's stdin and block there
        thief = reading()
        thief.sendall(b'{"attach":{"from":1,"steal":true}}\n' + json.dumps({'write': 'after'}).encode() + b'\n')
        time.sleep(1)  # B's write waits behind A's
        go.touch()
        started = time.time()
        try:
            process.wait(15)
        except subprocess.TimeoutExpired:
            pass
        stuck_seconds = time.time() - started
        last = json.loads((second / 'journal.jsonl').read_text().splitlines()[-1])
        first.close()
        thief.close()
        stuck = {'seconds': round(stuck_seconds, 2), 'exit_record': last.get('exit'), 'supervisor_ended': process.poll() is not None,
                 'ok': last.get('exit') == 4 and process.poll() is not None and stuck_seconds < 10}
        return {'flood': flood, 'stuck_stdin': stuck, 'ok': flood['ok'] and stuck['ok']}
    finally:
        if process.poll() is None:
            process.kill()
        # And the stuck harness's descendant, left holding its stdin.
        end_marked(marked[MARK])
        for leftover in (sock,):
            if leftover.exists():
                leftover.unlink()
        root.rmdir()


def deadline(args, base):
    a = Agents(args, base, 'dl')
    try:
        a.up()
        a.eval('(setq romacs-agent-reply-timeout 2)')
        sid = a.start('say ready')
        a.idle(sid)
        # A turn is over once its end is recorded: idle right after a send
        # may be the turn before's, the message not taken yet.
        done = lambda: a.eval(f'(romacs-agent-done-seq {a.s(sid)})')

        def answered(before, what):
            until(lambda: done() != before, 40, f'{what} answered')
            a.idle(sid, 40)

        ran = a.root / 'ran.txt'
        before = done()
        a.send(sid, 'call romacs_eval {"instance": "?", "code": '
                    + json.dumps(f'(progn (append-to-file "ran\\n" nil {lisp(ran)}) (sleep-for 5) 1)') + ', "budgetMs": 0}')
        answered(before, 'the running call')
        running = next(e for e in reversed(a.logged()) if e.get('tool') == 'romacs_eval')
        asked = next((e['outcome'] for e in reversed(a.logged()) if 'outcome_of' in e), '')
        queued = a.root / 'queued.txt'
        # The harness calls a second after it is asked, while the editor is
        # busy with a client's 6 s evaluation: the call waits in the queue.
        before = done()
        a.send(sid, 'later 1 call romacs_eval {"instance": "?", "code": '
                    + json.dumps(f'(append-to-file "q\\n" nil {lisp(queued)})') + '}')
        busy = subprocess.Popen([a.args.romacs, '--server', a.name, '-e', '(progn (sleep-for 6) t)'], env=a.env,
                                cwd=a.work, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        busy.wait(30)
        answered(before, 'the queued call')
        withdrawn = [e for e in a.logged() if e.get('tool') == 'romacs_eval' and 'withdrawn' in e.get('text', '')]
        result = {'running_text': running['text'][:120], 'running_seconds': round(running['seconds'], 2),
                  'outcome': asked[:120], 'ran_once': ran.read_text().count('ran') == 1,
                  'withdrawn': len(withdrawn), 'queued_ran': queued.exists()}
        result['ok'] = ('outcome unknown' in running['text'] and running['seconds'] < 4 and '"done"' in asked
                        and result['ran_once'] and withdrawn and not queued.exists())
        return result
    finally:
        a.close()


PROBE = '''(let ((times nil))
  ;; One event dispatched to one session among n.
  (dolist (n '(1 10 100))
    (clrhash romacs-agent--sessions)
    (dotimes (i n)
      (let ((s (romacs-agent--make :id (format "%08d-probe" i) :harness 'claude :title "p")))
        (puthash (romacs-agent-id s) s romacs-agent--sessions)))
    (let* ((s (romacs-agent-get "00000000-probe"))
           (line (json-parse-string "{\\"seq\\": 1, \\"out\\": {\\"type\\": \\"result\\", \\"total_cost_usd\\": 0}}"
                                    :object-type 'hash-table :null-object :null :false-object :false))
           (start (float-time)))
      (dotimes (k 100) (puthash "seq" (+ 2 k) line) (romacs-agent--record s line))
      (push (list 'sessions n 'dispatch-us (/ (* 1e6 (- (float-time) start)) 100)) times)))
  (clrhash romacs-agent--sessions)
  ;; A session's call log at n calls: recording one (appended to disk) and
  ;; looking one up.
  (dolist (n '(1 100 1000))
    (let ((sid (format "probe-calls-%d" n)))
      (make-directory (romacs-agent-tools--dir sid) t)
      (remhash sid romacs-agent-tools--calls)
      (dotimes (i n) (romacs-agent-tools--note sid (format "r:%d" i) (romacs-mcp--object "state" "done")))
      (let ((start (float-time)))
        (dotimes (k 100) (romacs-agent-tools--note sid (format "r:x%d" k) (romacs-mcp--object "state" "done")))
        (push (list 'calls n 'note-us (/ (* 1e6 (- (float-time) start)) 100)) times))
      (let ((start (float-time)))
        (dotimes (_ 1000) (gethash "r:x99" (romacs-agent-tools--table sid)))
        (push (list 'calls n 'lookup-us (/ (* 1e6 (- (float-time) start)) 1000)) times))))
  ;; A relay withdrawing one call among n queued (romacs-mcp--withdraw).
  (dolist (n '(1 16 64))
    (let ((romacs-mcp--queue nil) (romacs-mcp--queued (make-hash-table :test #'equal)))
      (dotimes (i n)
        (let ((request (list :peer 'probe-peer :message (romacs-mcp--object "id" i) :cancelled nil)))
          (setq romacs-mcp--queue (nconc romacs-mcp--queue (list request)))
          (puthash (cons 'probe-peer i) request romacs-mcp--queued)))
      (cl-letf (((symbol-function 'romacs-mcp--send) #'ignore))
        (let ((start (float-time)))
          (romacs-mcp--withdraw 'probe-peer "probe" (1- n))
          (push (list 'withdraw n 'us (* 1e6 (- (float-time) start))) times)))))
  ;; A chat with n tool calls: the last one's result rendered.
  (dolist (n '(1 100 1000))
    (let* ((s (romacs-agent--make :id (format "probe-chat-%d" n) :harness 'claude :title (format "probe %d" n)
                                  :dir temporary-file-directory)))
      (romacs-agent-show s)
      (dotimes (i n)
        (romacs-agent-log--on-event s (list :type 'tool :state 'started :id (format "t%d" i) :name "Bash" :seq (1+ i) :last t)))
      (let ((start (float-time)))
        (romacs-agent-log--on-event s (list :type 'tool :state 'completed :id "t0" :output "ok" :seq (+ 2 n) :last t))
        (push (list 'chat n 'complete-us (* 1e6 (- (float-time) start))) times))
      (kill-buffer (romacs-agent-log-chat s))))
  (prin1-to-string (nreverse times)))'''


def probe(args, base):
    a = Agents(args, base, 'pb')
    try:
        a.up()
        rows = parity_live.read_sexp(parity_live.read_sexp(a.eval(PROBE)))
        table = [{'what': str(w), 'n': n, 'op': str(op), 'us': round(us, 1)} for w, n, op, us in rows]
        get = lambda what, n, op: next(r['us'] for r in table if (r['what'], r['n'], r['op']) == (what, n, op))
        flat = get('sessions', 100, 'dispatch-us') < 5 * get('sessions', 1, 'dispatch-us') + 50 \
            and get('calls', 1000, 'note-us') < 5 * get('calls', 1, 'note-us') + 50 \
            and get('calls', 1000, 'lookup-us') < 5 * get('calls', 1, 'lookup-us') + 5 \
            and get('chat', 1000, 'complete-us') < 5 * get('chat', 1, 'complete-us') + 200 \
            and get('withdraw', 64, 'us') < 5 * get('withdraw', 1, 'us') + 50
        return {'table': table, 'ok': flat}
    finally:
        a.close()


def user_manager_reachable(runtime):
    """Let `systemd-run --user' reach the user manager from RUNTIME, a
    private runtime directory a check gives the harness: it looks for the
    manager's socket there (systemd/private, then bus).  Only those two are
    linked to the real ones; the rest of RUNTIME stays private."""
    real = Path(f'/run/user/{os.getuid()}')
    for name in ('systemd', 'bus'):
        link = Path(runtime) / name
        if Path(runtime) != real and (real / name).exists() and not os.path.lexists(link):
            link.symlink_to(real / name)


def unit(args, base):
    bus = os.environ.get('DBUS_SESSION_BUS_ADDRESS')
    if not bus:
        return {'ok': None, 'skipped': 'no user bus'}
    a = Agents(args, base, f'au{os.getpid()}', {'DBUS_SESSION_BUS_ADDRESS': bus, 'ROMACS_SERVER_SLICE': 'romacs-build.slice'})
    a.env['WAYLAND_DISPLAY'] = str(a.runtime / a.env['WAYLAND_DISPLAY'])
    a.env['XDG_RUNTIME_DIR'] = os.environ.get('XDG_RUNTIME_DIR', f'/run/user/{os.getuid()}')
    user_manager_reachable(a.env['XDG_RUNTIME_DIR'])
    a.unit = f'romacs-server-{a.name}'
    try:
        a.up()
        # Under a second instance: the unit's harness gets its directory.
        second = a.home / '.config/claude/second'
        second.mkdir(parents=True)
        a.providers([('claude', '~/.claude'), ('claude2', second)])
        sid = a.start('say ready', 'claude2')
        a.idle(sid)
        unit_name = a.eval(f'(romacs-agent-unit {a.s(sid)})').strip('"')
        trace = a.root / 'grandchild.txt'
        a.send(sid, f'spawn {trace}')
        a.idle(sid)
        grandchild = next(e['grandchild'] for e in a.logged() if 'grandchild' in e)
        a.eval(f'(romacs-agent-stop {a.s(sid)})')
        until(lambda: not Path(f'/proc/{grandchild}').exists(), 15, 'grandchild ended with the unit')
        size = trace.stat().st_size
        time.sleep(1)
        result = {'unit': unit_name, 'grandchild_gone': not Path(f'/proc/{grandchild}').exists(),
                  'stopped_writing': trace.stat().st_size == size, 'config_dirs': a.config_dirs(sid)}
        result['ok'] = (unit_name.startswith('romacs-agent-') and result['grandchild_gone'] and result['stopped_writing']
                        and result['config_dirs'] == [str(second)])
        a.client('--stop=none')
        return result
    finally:
        subprocess.run(['systemctl', '--user', 'stop', a.unit], capture_output=True)
        a.close()

# Every Romacs MCP tool, once, with a check of its result: (tool, arguments,
# check).  `tools' (fake harness) and `real' (Claude Code) both run it; a
# tool the endpoint offers that is missing here fails the tour.
# Tools the tour leaves to their own workflows: a restart ends the tour's
# server (`restart'); gnosis's tools need its fixture database (`gnosis');
# romacs_attach journals into a live chat (romacs-agent-attach-tests.el,
# `mcp_tour'); romacs_dev_check checks a Romacs source tree
# (romacs-mcp-dev-tests.el, `mcp_tour').
ELSEWHERE = ['romacs_restart_request', 'romacs_restart', 'romacs_attach', 'romacs_dev_check']


def tour_pdf():
    """A PDF of one page that says `A kidney page'."""
    content = b'BT /F1 24 Tf 72 700 Td (A kidney page) Tj ET'
    objects = [b'<< /Type /Catalog /Pages 2 0 R >>', b'<< /Type /Pages /Kids [3 0 R] /Count 1 >>',
               b'<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R'
               b' /Resources << /Font << /F1 5 0 R >> >> >>',
               b'<< /Length %d >>\nstream\n%s\nendstream' % (len(content), content),
               b'<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>']
    out, offsets = b'%PDF-1.4\n', []
    for number, body in enumerate(objects, 1):
        offsets.append(len(out))
        out += b'%d 0 obj\n%s\nendobj\n' % (number, body)
    table = b''.join(b'%010d 00000 n \n' % offset for offset in offsets)
    return out + (b'xref\n0 %d\n0000000000 65535 f \n%strailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n'
                  % (len(objects) + 1, table, len(objects) + 1, len(out)))


# The page browser_open answers with, which the browser steps after it act on.
OPENED_PAGE = '<the page browser_open returned>'


def browser_ready():
    """Whether the browser tools can run here: the system's CEF, which the
    browser helper Romacs ships loads, where `romacs-browser-cef-path' looks
    by default.  Without it they are left out."""
    return any(Path(d, 'libcef.so').exists() for d in ('/usr/lib/cef', '/usr/lib64/cef', '/usr/local/lib/cef'))


def tour_web(work):
    """Two local pages that link each other: the first file:// URL."""
    (work / 'tour-two.html').write_text('<!doctype html><title>Tour two</title><p>the second page</p>'
                                        '<a href="tour.html">back home</a>')
    (work / 'tour.html').write_text('<!doctype html><title>Tour</title><p>a toured page</p>'
                                    '<a href="tour-two.html">to two</a>')
    return (work / 'tour.html').resolve().as_uri()


def browser_tour(work):
    """The browser tools' steps: open a local page, read it, follow its link
    (the answer waits for the page the click loads), come back, show it,
    look at it, script it, and close it."""
    url = tour_web(work)
    return [
        ('browser_open', {'url': url}, lambda t: '"title":"Tour"' in t and '"page"' in t),
        ('browser_pages', {}, lambda t: 'tour.html' in t),
        ('browser_snapshot', {'page': OPENED_PAGE}, lambda t: 'a toured page' in t and '"elements":"0 link ' in t),
        ('browser_act', {'page': OPENED_PAGE, 'ref': 0, 'action': 'click'}, lambda t: '"title":"Tour two"' in t),
        ('browser_navigate', {'page': OPENED_PAGE, 'go': 'back'}, lambda t: '"title":"Tour"' in t),
        ('browser_show', {'page': OPENED_PAGE}, lambda t: 'tour.html' in t),
        ('browser_screenshot', {'page': OPENED_PAGE}, lambda t: '"path"' in t and '.png' in t),
        ('browser_eval', {'page': OPENED_PAGE, 'expression': 'document.title'}, lambda t: '"value":"Tour"' in t),
        ('browser_cdp', {'page': OPENED_PAGE, 'method': 'Runtime.evaluate',
                         'params': {'expression': '6*7', 'returnByValue': True}}, lambda t: '42' in t),
        ('browser_close', {'page': OPENED_PAGE}, lambda t: '"closed":true' in t),
    ] if browser_ready() else []


def tour(work, delegate_target):
    page = str(work / 'tour.txt')
    (work / 'tour.pdf').write_bytes(tour_pdf())
    return browser_tour(work) + [
        ('romacs_identity', {}, lambda t: '"instance"' in t),
        ('romacs_eval', {'code': '(+ 1 2)'}, lambda t: t.strip() == '3'),
        ('romacs_help', {}, lambda t: t.startswith('core:') and 'romacs_delegate_task' in t),
        ('romacs_buffer_list', {'offset': 0, 'limit': 32}, lambda t: '"notes"' in t),
        ('romacs_buffer_read', {'name': 'notes', 'start': 1, 'maxChars': 100}, lambda t: 'alpha beta' in t),
        ('romacs_buffer_edit', {'name': 'notes', 'edits': [{'start': 1, 'end': 6, 'text': 'ALPHA'}]}, lambda t: '"tick"' in t),
        ('romacs_visit', {'path': page}, lambda t: '"tour.txt"' in t),
        ('romacs_file_write', {'path': page, 'text': 'written by the tour\n', 'save': True}, lambda t: '"saved":true' in t),
        ('document_open', {'file': str(work / 'tour.pdf'), 'page': 1, 'mark': 'kidney'}, lambda t: '"marked":1' in t),
        ('document_view', {}, lambda t: '"tour.pdf"' in t or 'tour.pdf' in t),
        ('document_read', {'file': str(work / 'tour.pdf'), 'pages': '1'}, lambda t: 'kidney' in t),
        ('document_page_image', {'file': str(work / 'tour.pdf'), 'page': 1, 'rect': [0, 50, 400, 150], 'words': True},
         lambda t: '"path"' in t and '"area"' in t and 'kidney' in t),
        ('document_search', {'file': str(work / 'tour.pdf'), 'text': 'kidney'}, lambda t: '"snippet"' in t),
        ('document_outline', {'file': str(work / 'tour.pdf')}, lambda t: '"headings"' in t),
        ('document_note', {'file': str(work / 'tour.pdf'), 'page': 1, 'quote': 'kidney', 'note': 'toured'}, lambda t: '"found":true' in t),
        ('document_notes', {'file': str(work / 'tour.pdf')}, lambda t: 'toured' in t),
        ('document_mark', {'file': str(work / 'tour.pdf')}, lambda t: '"page"' in t),
        ('romacs_observe', {'maxRows': 5}, lambda t: len(t) > 2),
        ('romacs_context', {}, lambda t: '"context"' in t and '"domains"' in t),
        ('romacs_send_keys', {'keys': 'C-f'}, lambda t: True),
        ('romacs_wait_idle', {'timeout': 5}, lambda t: True),
        ('romacs_call_outcome', {'id': 1}, lambda t: '"outcome"' in t),
        ('romacs_restart_status', {}, lambda t: '"state"' in t),
        ('romacs_orchestrator_capabilities', {}, lambda t: '"codex"' in t and '"providers"' in t),
        ('romacs_limits', {}, lambda t: '"harnesses"' in t),
        ('romacs_dev_guide', {'query': 'car'}, lambda t: 'car' in t),
        # This session's errors and slow commands, grouped: an answer even with no usage log.
        ('romacs_usage_query', {}, lambda t: '"errors"' in t and '"slow"' in t and '"noise"' in t),
        # A plan of loading one Lisp file: what it would do, nothing loaded.
        ('romacs_live_update', {'files': [str(work / 'tour-live.el')], 'plan': True},
         lambda t: '"plan":true' in t and 'tour-live.el' in t),
        # This tree's runner on a library with no suites: it runs, and says so.
        ('romacs_live_test', {'worktree': str(TREE), 'modules': ['romacs-live-tour-none']},
         lambda t: 'No suite ran for romacs-live-tour-none' in t and '"passed":false' in t),
        ('romacs_option_search', {'query': 'kill-ring'}, lambda t: 'kill-ring-max' in t),
        ('romacs_option_describe', {'name': 'kill-ring-max'}, lambda t: 'kill-ring-max' in t),
        ('romacs_option_set', {'name': 'kill-ring-max', 'value': '61'}, lambda t: '61' in t),
        # Saved in the live image, never in a file.
        ('romacs_option_save', {'name': 'kill-ring-max', 'value': '62'},
         lambda t: '62' in t and '"persists":"image"' in t),
        ('romacs_delegate_task', {'task': delegate_target['task'], 'role': 'review', 'mode': 'wait',
                                  'target': delegate_target['target'], 'clientRequestId': 'tour-review'},
         lambda t: '"completed"' in t and 'APPROVE' in t),
        ('romacs_task_status', {'taskId': '<the taskId romacs_delegate_task returned>'}, lambda t: '"completed"' in t),
        ('romacs_task_read', {'taskId': '<the same taskId>', 'view': 'activity'}, lambda t: '"items"' in t),
        ('romacs_task_list', {}, lambda t: '"tasks"' in t),
        ('romacs_task_watch', {'taskId': '<the same taskId>', 'file': 'tour.txt', 'stop': True}, lambda t: '"watching":[]' in t),
        ('romacs_task_switch', {'taskId': '<the same taskId>', 'effort': 'low'}, lambda t: '"taskId"' in t),
        ('romacs_task_send', {'taskId': '<the same taskId>', 'message': 'say again'}, lambda t: '"taskId"' in t),
        ('romacs_task_renew', {'taskId': '<the same taskId>', 'why': 'the tour'}, lambda t: '"taskId"' in t),
        # Its own task already: adopting it again sets its wake rule.
        ('romacs_task_adopt', {'taskId': '<the same taskId>', 'wake': 'end'},
         lambda t: '"previousParent"' in t and '"wake":"end"' in t),
        ('romacs_orchestration_issues', {'hours': 1}, issues_summary),
        # Refused, and says why: the tour's task asked nothing.
        ('romacs_task_answer', {'taskId': '<the same taskId>', 'requestId': 'r-none'},
         lambda t: 'No such approval request' in t),
        ('romacs_task_cancel', {'taskId': '<the same taskId>'}, lambda t: '"cancelled"' in t),
        # Refused, and says why: the tour's session received no message.
        ('romacs_task_reply', {'messageId': 'm-none', 'text': 'hello'},
         lambda t: 'No message m-none' in t and 'no received message ids' in t),
    ]


# Tour steps whose call is refused, its refusal checked.
REFUSED_IN_TOUR = {'romacs_task_reply', 'romacs_task_answer'}


def issues_summary(text):
    """Whether TEXT is romacs_orchestration_issues's summary: how many, by
    kind, and where they are logged."""
    try:
        summary = json.loads(text)
    except ValueError:
        return False
    return (isinstance(summary, dict) and isinstance(summary.get('total'), int)
            and isinstance(summary.get('kinds'), list) and isinstance(summary.get('log'), str))


DIFF = """--- a/greet.py
+++ b/greet.py
@@ -1,2 +1,2 @@
 def greet(name):
-    return 'hello ' + name
+    return f'hello {name}'
"""

REVIEW = ('Review only; do not edit or run anything. Is this diff correct and behaviour-preserving? '
          'Reply with VERDICT: APPROVE or VERDICT: CHANGES and one line why.\n' + DIFF)


def offered(a):
    """The tools the session's endpoint offers, through the harness MCP client."""
    with RomacsMcp.for_server(a, agent_tools=True) as mcp:
        return mcp.tools()


TOUR_LIVE = ';;; tour-live.el --- a live update tour file  -*- lexical-binding: t -*-\n(defun tour-live-f () 1)\n'


def tour_setup(a):
    a.eval('(with-current-buffer (get-buffer-create "notes") (erase-buffer) (insert "alpha beta\\n") t)')
    (a.work / 'tour.txt').write_text('before\n')
    (a.work / 'tour-live.el').write_text(TOUR_LIVE)


def tools(args, base):
    """The fake harness calls every Romacs MCP tool once and each result
    is checked; delegation runs a fake Codex child."""
    a = Agents(args, base, 'tl')
    try:
        a.up()
        a.codex_instance()
        tour_setup(a)
        sid = a.start('say ready')
        a.idle(sid)
        steps = tour(a.work, {'task': 'review this', 'target': {'provider': 'codex'}})
        task_id = page_id = None
        results = []
        for tool, arguments, _ in steps:
            if 'taskId' in arguments:
                arguments = {**arguments, 'taskId': task_id}
            if arguments.get('page') == OPENED_PAGE:
                arguments = {**arguments, 'page': page_id}
            # No instance: it is optional, and the tour shows each tool works without one.
            a.send(sid, f'call {tool} ' + json.dumps(arguments))
            a.idle(sid, 60)
            # Each step's own call, once logged: the next goes after it.
            call = a.called(tool, 60)
            results.append((call['tool'], call['text'], call['error']))
            if tool == 'romacs_delegate_task':
                task_id = json.loads(call['text'])['taskId']
            if tool == 'browser_open' and not call['error']:
                page_id = json.loads(call['text'])['page']
        checked = {tool: (name == tool and bool(error) == (tool in REFUSED_IN_TOUR) and check(text))
                   for (tool, _, check), (name, text, error) in zip(steps, results)}
        missing = sorted(set(offered(a)) - set(checked) - set(ELSEWHERE) - {t for t in offered(a) if t.startswith('gnosis_')}
                         - ({t for t in offered(a) if t.startswith('browser_')} if not browser_ready() else set()))
        result = {'checked': checked, 'not_in_tour': missing,
                  'notes': a.eval('(with-current-buffer "notes" (buffer-string))'),
                  'file': (a.work / 'tour.txt').read_text(),
                  'failed': {t: x[:200] for (t, _, _), (_, x, e) in zip(steps, results) if not checked.get(t)}}
        result['ok'] = all(checked.values()) and not missing and result['file'] == 'written by the tour\n'
        return result
    finally:
        a.close()


def reap(args, base):
    """A finished delegated task keeps no processes: reaped after its idle
    time, it reads idle and completed (on the board too, not ended); a
    task_send, and what a watch tells it, run its harness again on its own
    conversation.  The user's own session, which no session delegated, is
    never reaped."""
    a = Agents(args, base, 'rp')
    try:
        a.up()
        a.eval('(setq romacs-agent-reap-after 1)')
        parent = a.start('say ready')
        a.idle(parent)
        a.send(parent, 'call romacs_delegate_task ' + json.dumps({'task': 'say first', 'mode': 'wait', 'clientRequestId': 'r1'}))
        # The answer that started it: a call refused while the editor was
        # not yet reachable is retried by the harness.
        answer = until(lambda: next((e['text'] for e in a.logged()
                                     if e.get('tool') == 'romacs_delegate_task' and not e.get('error')), None),
                       60, 'task delegated')
        a.idle(parent, 60)
        child = json.loads(answer)['taskId']

        def runs():
            return [e for e in a.logged() if e.get('started') and e.get('started') == child]

        def asleep():
            return a.eval(f'(and (romacs-agent-reaped-p {a.s(child)}) (eq (romacs-agent-state {a.s(child)}) (quote idle)))') == 't'

        def harness_gone(run):
            return not Path(f'/proc/{run["pid"]}').exists()

        def looks():
            return {'state': a.state(child),
                    'status': a.eval(f'(romacs-agent-tools--status (romacs-agent-summary {lisp_text(child)}))').strip('"'),
                    'board': a.eval(f'(romacs-agent-ui--state-key {a.s(child)})')}

        until(asleep, 30, 'task reaped')
        first = runs()[-1]
        until(lambda: harness_gone(first), 15, 'reaped harness ended')
        reaped = looks()
        # A message from its parent: its conversation goes on.
        a.send(parent, 'call romacs_task_send ' + json.dumps({'taskId': child, 'message': 'say second'}))
        until(lambda: len(runs()) >= 2, 30, 'resumed by task_send')
        second = runs()[-1]
        a.idle(child, 60)
        until(asleep, 30, 'reaped again')
        until(lambda: harness_gone(second), 15, 'second harness ended')
        # What a watch tells it (romacs-agent-tools--tell) resumes it the same way.
        a.eval(f'(romacs-agent-tools--tell {a.s(child)} "say third")')
        until(lambda: len(runs()) >= 3, 30, 'resumed by a tell')
        third = runs()[-1]
        a.idle(child, 60)
        replies = a.results(child) if a.journal(child) else None
        # Each resumed harness took its message: the task_send's (wrapped as
        # one from another session) and the tell's.
        inputs = [json.dumps(r['in']) for r in a.journal(child) if 'in' in r]
        received = [any(word in i for i in inputs) for word in ('say second', 'say third')]
        parent_alive = a.eval(f'(and (process-live-p (romacs-agent-connection {a.s(parent)})) (not (romacs-agent-stopped {a.s(parent)})))') == 't'
        resumed = [r['argv'][r['argv'].index('--resume') + 1] if '--resume' in r['argv'] else None for r in (second, third)]
        result = {'reaped': reaped, 'first_argv_session': first['argv'][first['argv'].index('--session-id') + 1]
                  if '--session-id' in first['argv'] else None,
                  'resumed_on': resumed, 'parent_alive': parent_alive, 'received': received, 'replies': replies}
        result['ok'] = (reaped == {'state': 'idle', 'status': 'completed', 'board': 'idle'}
                        and resumed == [child, child] and first.get('started') == child and parent_alive
                        and received == [True, True] and replies is not None and len(replies) == 3 and replies[2] == 'third')
        return result
    finally:
        a.close()


def delegate(args, base):
    """Delegation at T3 Code's parity, a fake Claude parent and fake Codex
    children: wait (with CODEX_HOME, model and effort passed), async with a
    wake carrying the result, the same clientRequestId finding its task, a
    follow-up continuing the child's thread, cancel, and a wake missed while
    the server was down delivered by the next one."""
    a = Agents(args, base, 'dg')
    try:
        a.up()
        home = a.codex_instance()
        parent = a.start('say ready')
        a.idle(parent)

        def delegate_call(arguments):
            a.send(parent, 'call romacs_delegate_task ' + json.dumps(arguments))
            a.idle(parent, 60)
            return json.loads(a.called('romacs_delegate_task')['text'])

        waited = delegate_call({'task': 'say reviewed', 'mode': 'wait', 'role': 'review', 'clientRequestId': 'w1',
                                'target': {'provider': 'codex', 'model': 'm-test', 'options': {'reasoningEffort': 'low'}}})
        run = a.codex_runs()[-1]
        again = delegate_call({'task': 'say other', 'mode': 'wait', 'clientRequestId': 'w1', 'target': {'provider': 'codex'}})
        asynced = delegate_call({'task': 'slow 1', 'target': {'provider': 'codex'}, 'clientRequestId': 'a1'})
        until(lambda: any(asynced['taskId'] in e.get('wake', '') for e in a.logged()), 30, 'parent woken')
        wake = next(e['wake'] for e in a.logged() if asynced['taskId'] in e.get('wake', ''))
        a.idle(parent)
        a.eval(f'(romacs-agent-send {a.s(waited["taskId"])} "say second turn")')
        until(lambda: sum(1 for e in a.codex_runs() if e['codex'] == run['codex']) >= 2, 30, 'follow-up turn')
        follow = [e for e in a.codex_runs() if e['codex'] == run['codex']][-1]
        a.idle(waited['taskId'])
        cancelled = delegate_call({'task': 'slow 30', 'target': {'provider': 'codex'}, 'clientRequestId': 'c1'})
        until(lambda: any(e['prompt'] == 'slow 30' for e in a.codex_runs()), 20, 'slow child running')
        slow_pid = next(e['pid'] for e in a.codex_runs() if e['prompt'] == 'slow 30')
        a.send(parent, 'call romacs_task_cancel ' + json.dumps({'taskId': cancelled['taskId']}))
        a.idle(parent)
        cancel = json.loads(a.called('romacs_task_cancel')['text'])
        until(lambda: not Path(f'/proc/{slow_pid}').exists(), 15, 'cancelled child ended')
        # An interrupt ends the turn: it failed, the session is idle, and the
        # next message continues its thread.
        stopped = delegate_call({'task': 'slow 30', 'target': {'provider': 'codex'}, 'clientRequestId': 'i1'})
        until(lambda: sum(1 for e in a.codex_runs() if e['prompt'] == 'slow 30') >= 2, 20, 'second slow child running')
        until(lambda: a.eval(f'(plist-get (romacs-agent-driver-state {a.s(stopped["taskId"])}) :turn)') != 'nil', 20, 'turn known')
        a.eval(f'(romacs-agent-interrupt {a.s(stopped["taskId"])})')
        until(lambda: a.state(stopped['taskId']) == 'idle', 15, 'interrupted child idle')
        interrupted = a.eval(f'(romacs-agent-tools--status (romacs-agent-summary {lisp_text(stopped["taskId"])}))')
        a.eval(f'(romacs-agent-send {a.s(stopped["taskId"])} "say after interrupt")')
        until(lambda: any(e['prompt'] == 'say after interrupt' for e in a.codex_runs()), 20, 'turn after interrupt')
        a.idle(stopped['taskId'])
        # A wait that ends first (timeoutMs) leaves the child's end to wake the parent.
        expired = delegate_call({'task': 'slow 2', 'mode': 'wait', 'timeoutMs': 500, 'target': {'provider': 'codex'},
                                 'clientRequestId': 't1'})
        until(lambda: any(expired['taskId'] in e.get('wake', '') for e in a.logged()), 30, 'expired wait woken')
        # A child that ends while no server runs: the next server wakes its parent.
        missed = delegate_call({'task': 'slow 3', 'target': {'provider': 'codex'}, 'clientRequestId': 'm1'})
        a.client('--stop=none')
        until(lambda: not Path(f'/proc/{a.pid}').exists(), 15, 'server gone')
        until(lambda: any(e['prompt'] == 'slow 3' for e in a.codex_runs()), 20, 'missed child ran')
        time.sleep(4)
        a.restart()
        until(lambda: any(missed['taskId'] in e.get('wake', '') for e in a.logged()), 30, 'missed wake delivered')
        time.sleep(1)
        cancelled_after = a.eval(f'(romacs-agent-tools--status (romacs-agent-summary {lisp_text(cancelled["taskId"])}))')
        wakes = [e['wake'] for e in a.logged() if 'wake' in e]
        result = {'waited': {k: waited.get(k) for k in ('status', 'result', 'provider', 'model', 'role')},
                  'codex_home': run['codex_home'], 'argv': run['argv'],
                  'same_request_same_task': again['taskId'] == waited['taskId'],
                  'async_status': asynced['status'], 'wake': wake[:200],
                  'follow_up': follow['prompt'] == 'say second turn', 'turn_options': [run['model'], run['effort']],
                  'cancel': cancel.get('status'), 'cancelled_after_restart': cancelled_after,
                  'interrupted': interrupted, 'expired_wait': expired.get('waitTimedOut'), 'wakes': len(wakes),
                  'cancelled_woke': any(cancelled['taskId'] in w for w in wakes)}
        result['ok'] = (waited['status'] == 'completed' and waited['result'] == 'reviewed'
                        and run['codex_home'] == str(home) and run['model'] == 'm-test' and run['effort'] == 'low'
                        and result['same_request_same_task'] and asynced['status'] == 'running'
                        and '[completed, 9 chars]' in wake and 'slow done' in wake and result['follow_up']
                        and cancel.get('status') == 'cancelled' and not result['cancelled_woke']
                        and cancelled_after == '"cancelled"' and interrupted == '"failed"' and expired.get('waitTimedOut')
                        # A wake per child turn end no wait answered, each with its own result: the
                        # async child, the waited child's follow-up, the expired wait, the missed one
                        # (a replay repeats none), and the interrupted child's failed run and next turn.
                        and woken_ids(wakes, [asynced, waited, expired, missed], stopped))
        return result
    finally:
        a.close()


LIMIT_PROMPTS = (
    ('say watched-entry-7f3a', '97e0122c59812c7464d8f84d9369f27b859cb5c519b0e496e6cb9630bbc0b784'),
    ('say queued-behind-2c91', 'd7e69ade00ce7de678c1a3445eb04cb9eb1717a65f10adade2998ff6217f2d80'),
)
LIMIT_CASES = ('automatic', 'restart-before-move', 'restart-after-selection', 'manual-switch',
               'same-account-reset', 'codex-spent', 'codex-refuse', 'restart-after-copy',
               'restart-without-room', 'restart-during-selection', 'two-moves',
               'move-parent-send', 'move-parent-cancel')
LIMIT_PARENT_SEND = 'say parent-during-move'
LIMIT_WAKE = re.compile(r'^Delegated task (\S+) \([^\n]*\) \[(failed|completed), \d+ chars(?:, re ([^\]]+))?\]:',
                        re.M)


def limit_accounts(a, case):
    codex = case.startswith('codex-')
    source, target = ('codex', 'codex2') if codex else ('claude', 'claude2')
    names = ('claude', 'claude2', 'codex', 'codex2') if codex else ('claude', 'claude2')
    if case == 'two-moves':
        names += ('claude3',)
        target = 'claude3'
    accounts = {name: a.home / f'.config/{name}' for name in names}
    for home in accounts.values():
        home.mkdir()
    if case == 'two-moves':
        (accounts['claude2'] / 'spent').touch()
    entries = [
        f'(list "{name}" :config-dir {lisp(home)} :program {lisp(CODEX if name.startswith("codex") else HARNESS)})'
        for name, home in accounts.items()
    ]
    pool = """'((claude "claude"))""" if case == 'same-account-reset' else 'nil'
    settings = (f'(setq romacs-agent-providers (list {" ".join(entries)}) '
                f'romacs-agent-pools {pool} romacs-agent-switch-delay 2 romacs-agent-resume-margin 0)')
    with (a.home / '.config/romacs/init.el').open('a') as init:
        init.write(f'\n{settings}\n')
    a.eval(settings)
    return source, accounts[source], accounts[source if case == 'same-account-reset' else target]


def limit_call(a, parent, tool, **arguments):
    a.send(parent, f'call {tool} ' + json.dumps(arguments))
    reply = a.called(tool)
    if reply['error']:
        raise RuntimeError(f'{tool}: {reply["text"]}')
    a.idle(parent)
    return json.loads(reply['text'])


def limit_setup(a, source, parent_provider):
    parent = a.start('say ready', parent_provider)
    a.idle(parent)
    child = limit_call(a, parent, 'romacs_delegate_task', task='say child ready',
                       target={'provider': source})['taskId']
    native = parity_live.read_sexp(a.eval(f'(romacs-agent-harness-session {a.s(child)})'))
    until(lambda: any(child in e.get('wake', '') for e in a.logged()), 25, 'initial child wake')
    a.idle(parent)
    return parent, child, native


def limit_crash_at(a, child, case, hit):
    """Kill only the private editor at the selected move boundary."""
    if case in ('restart-before-move', 'restart-without-room'):
        check = "(and (eq (plist-get event :type) 'done) (plist-get event :limit))"
        install = "(add-hook 'romacs-agent-event-functions HANDLER t)"
    elif case == 'restart-after-selection':
        check = '(equal (plist-get (plist-get event :to) :provider) "claude2")'
        install = "(advice-add 'romacs-agent--apply-selection-event :before HANDLER)"
    elif case == 'restart-after-copy':
        check = '(equal event "claude2")'
        install = "(advice-add 'romacs-agent--move-conversation :after HANDLER)"
    elif case == 'restart-during-selection':
        check = ("(let ((switch (romacs-agent-pending-selection session))) "
                 "(and (eq (plist-get switch :state) 'restarting) (equal (plist-get switch :provider) \"claude2\")))")
        install = "(advice-add 'romacs-agent--stop-then :before HANDLER)"
    else:
        return
    handler = (f'(lambda (session event) (when (and (equal (romacs-agent-id session) {lisp_text(child)}) {check}) '
               f'(write-region "" nil {lisp(hit)} nil (quote silent)) (signal-process (emacs-pid) 9)))')
    a.eval(install.replace('HANDLER', handler))


def journal_input(record):
    entry = record.get('in') or {}
    if entry.get('type') == 'user':
        content = entry['message']['content']
        return content if isinstance(content, str) else ''.join(p.get('text', '') for p in content)
    if entry.get('method') == 'turn/start':
        return ''.join(p.get('text', '') for p in entry['params']['input'] if p.get('type') == 'text')
    return ''


def limit_done(record):
    out = record.get('out') or {}
    error = out.get('params', {}).get('turn', {}).get('error') or {}
    return out.get('api_error') == 'usage_limit_reached' or error.get('codexErrorInfo') == 'usageLimitExceeded'


def limit_boundary(record, case):
    note = record.get('note') or {}
    if case == 'same-account-reset':
        return note.get('type') == 'resume' and note.get('state') == 'fired' and note.get('on') == 'claude'
    return (note.get('type') == 'selection'
            and ((note.get('from') or {}).get('provider'), (note.get('to') or {}).get('provider')) in
            (('claude', 'claude2'), ('codex', 'codex2'), ('claude2', 'claude3')))


def limit_snapshot(a, child, native, mark):
    records = a.journal(child)
    events = a.logged()[mark:]
    return records, [e for e in events if e.get('session') == native], [
        {'t': e['t'], 'text': e['received']} for e in events
        if e.get('received', '').startswith('Delegated task ') and child in e['received']]


def limit_has_input(text, prompt):
    return text == prompt or f'\n{prompt}\n</romacs-message>' in text


def limit_intervals(records, case):
    """The first limit/selection, or both pairs for the two-hop move."""
    starts = [i for i, r in enumerate(records) if limit_done(r)]
    ends = [i for i, r in enumerate(records) if limit_boundary(r, case)]
    count = 2 if case == 'two-moves' else 1
    starts = (starts + [None] * count)[:count]
    ends = (ends + [None] * count)[:count]
    return list(zip(starts, ends))


def limit_ordered(records, intervals, case):
    if any(start is None or end is None for start, end in intervals):
        return None
    if case == 'two-moves':
        (first_done, first_move), (last_done, last_move) = intervals
        moves = [r['note'] for r in records if limit_boundary(r, case)]
        path = [(note['from']['provider'], note['to']['provider']) for note in moves]
        return (first_done < first_move < last_done < last_move
                and path == [('claude', 'claude2'), ('claude2', 'claude3')])
    start, end = intervals[0]
    return start < end


def limit_assertions(records, events, wakes, case, target, message, wait):
    intervals = limit_intervals(records, case)
    done, boundary = intervals[-1]
    prompts = {
        p: {'received': [e['config_dir'] for e in events if e.get('received') == p],
            'seen': [e['config_dir'] for e in events if e.get('seen') == p]}
        for p, _ in LIMIT_PROMPTS
    }
    early = [journal_input(r) for start, end in intervals if start is not None
             for r in records[start + 1:end] if journal_input(r) in prompts]
    ordered = limit_ordered(records, intervals, case)
    waits = [e['received'] for e in events if limit_has_input(e.get('received', ''), wait)]
    wait_seen = [e['config_dir'] for e in events if limit_has_input(e.get('seen', ''), wait)]
    reset = case == 'same-account-reset'
    expected_seen = [str(target.parent / 'claude2'), str(target)] if case == 'two-moves' else [str(target)]
    copied = case == 'codex-spent' or wait_seen == expected_seen
    continuations = [i for i, r in enumerate(records) if (r.get('in') or {}).get('romacsOwn') == 'limit-continue']
    headers = [(w['t'], *m.groups()[1:]) for w in wakes for m in LIMIT_WAKE.finditer(w['text'])]
    boundary_time = records[boundary]['t'] if boundary is not None else float('inf')
    answers = [t for t, state, reply in headers if state == 'completed' and reply == message]
    # A reset wait can accept notes at the limit. The first input after
    # the reset itself must be the continuation.
    after = [next((i for i in range(end + 1, len(records)) if journal_input(records[i])), None)
             for _, end in intervals if end is not None]
    return {
        'A1': (len(waits) == 1 and copied and all(p['received'] == p['seen'] == [str(target)] for p in prompts.values())),
        'A2': None if reset else (False if early else ordered),
        'A3': None if reset else (len(answers) == 1 and answers[0] >= boundary_time
                                  and all(state != 'failed' for _, state, _ in headers)),
        'A4': (len(continuations) == len(intervals) and after == continuations
               and (case != 'manual-switch' or any(i > continuations[0] and 'say manual-next' in journal_input(r)
                                                   for i, r in enumerate(records)))),
        'limit_done': done, 'boundary': boundary, 'early': early, 'accepted_wait': len(waits), 'wait_seen': wait_seen,
        'prompts': prompts, 'wakes': wakes, 'continuations': continuations, 'intervals': intervals,
    }


def limit_refusal(a, parent, child, native, mark, marker, wait):
    marker.touch()
    message = limit_call(a, parent, 'romacs_task_send', taskId=child, message=wait)['messageId']
    until(lambda: any(child in e.get('wake', '') for e in a.logged()[mark:]), 20, 'refusal wakes the parent')
    a.idle(child)
    a.idle(parent)
    # Give any wrongly armed move the same timer window as a real limit.
    a.eval("(run-at-time (1+ romacs-agent-switch-delay) nil "
           "(lambda () (setq limit-move-refusal-observed t)))")
    until(lambda: a.eval("(bound-and-true-p limit-move-refusal-observed)") == 't', 12, 'refusal move window elapsed')
    records, events, wakes = limit_snapshot(a, child, native, mark)
    (a.root / 'child-journal.json').write_text(json.dumps(records, indent=2))
    delivery = [r['in'] for r in records if limit_has_input(journal_input(r), wait)]
    refused = [e['attempted'] for e in events if 'attempted' in e]
    named = any(match.groups() == (child, 'failed', message)
                for wake in wakes for match in LIMIT_WAKE.finditer(wake['text']))
    refusal = (len(delivery) == 1 and any(out.get('id') == delivery[0]['id'] and out.get('error')
                                        for r in records if (out := r.get('out'))))
    no_resend = (refusal and len(refused) == 1 and limit_has_input(refused[0], wait)
                 and not any('received' in e for e in events)
                 and not any(limit_done(r) or limit_boundary(r, 'codex-refuse') for r in records))
    return {'ok': named and no_resend, 'A1': no_resend, 'A2': None, 'A3': named, 'A4': None,
            'message': message, 'attempts': len(refused), 'wakes': wakes}


def limit_restart(a, forget_room=False):
    until(lambda: not Path(f'/proc/{a.pid}').exists(), 15, 'private editor exited')
    rooms = list(a.home.rglob('room.eld')) if forget_room else []
    if forget_room and not rooms:
        raise RuntimeError('no room.eld removed at the restart boundary')
    for room in rooms:
        room.unlink()
    a.restart()
    return len(rooms)


def limit_restart_at(a, case, hit):
    if not case.startswith('restart-'):
        return 0
    try:
        until(hit.exists, 8, case)
    except RuntimeError:
        return 0
    return limit_restart(a, forget_room=case == 'restart-without-room')


def limit_hold_handover(a, child, release):
    """Pause the timer callback at entry until the parent has acted."""
    a.eval(f"""
(advice-add 'romacs-agent-tools--hand-over :around
 (lambda (run session seq)
   (if (and (equal (romacs-agent-id session) {lisp_text(child)})
            (not (file-exists-p {lisp(release)})))
       (run-at-time 0.05 nil #'romacs-agent-tools--hand-over session seq)
     (funcall run session seq))))
""")


def limit_parent_action(a, case, parent, child, release):
    until(lambda: a.eval(f'(plist-get (romacs-agent-limited {a.s(child)}) :moving)').isdigit(),
          15, 'limit gate armed before parent action')
    if case == 'move-parent-send':
        reply = limit_call(a, parent, 'romacs_task_send', taskId=child, mode='queue', message=LIMIT_PARENT_SEND)
        queued = a.eval(f'(cl-some (lambda (item) (equal (romacs-agent-item-text item) {lisp_text(LIMIT_PARENT_SEND)})) '
                        f'(romacs-agent-queue {a.s(child)}))') == 't'
        action = {'messageId': reply['messageId'], 'queued': queued}
    else:
        reply = limit_call(a, parent, 'romacs_task_cancel', taskId=child)
        action = {'status': reply['status']}
    release.touch()
    return action


def limit_parent_sent(records, events, wakes, result, action, target):
    inputs = [i for i, r in enumerate(records) if limit_has_input(journal_input(r), LIMIT_PARENT_SEND)]
    sent = [e['config_dir'] for e in events if limit_has_input(e.get('received', ''), LIMIT_PARENT_SEND)]
    answered = [reply for w in wakes for _, state, reply in LIMIT_WAKE.findall(w['text'])
                if state == 'completed' and reply == action['messageId']]
    if len(inputs) != 1 or len(result['continuations']) != 1:
        return False
    continuation = result['continuations'][0]
    prior_turn_ended = any((out := r.get('out')) and out.get('type') == 'result' and not out.get('is_error')
                           for r in records[continuation + 1:inputs[0]])
    return action['queued'] and sent == [str(target)] and len(answered) == 1 and prior_turn_ended


def limit_cancelled(a, child, native, mark, action):
    until(lambda: a.state(child) == 'ended', 15, 'cancelled harness ended')
    a.eval("(run-at-time (1+ romacs-agent-switch-delay) nil (lambda () (setq limit-cancel-observed t)))")
    until(lambda: a.eval("(bound-and-true-p limit-cancel-observed)") == 't', 12, 'cancelled move window elapsed')
    records, events, wakes = limit_snapshot(a, child, native, mark)
    (a.root / 'child-journal.json').write_text(json.dumps(records, indent=2))
    prompts = dict(LIMIT_PROMPTS)
    delivered = [e['received'] for e in events if e.get('received') in prompts]
    written = [journal_input(r) for r in records if journal_input(r) in prompts]
    no_move = not any(limit_boundary(r, 'move-parent-cancel') for r in records)
    no_continuation = not any((r.get('in') or {}).get('romacsOwn') == 'limit-continue' for r in records)
    cancelled = (action['status'] == 'cancelled' and no_move and no_continuation
                 and not written and not delivered and not wakes)
    return {'ok': cancelled, 'A1': None, 'A2': not written, 'A3': not wakes, 'A4': None,
            'parent_cancel': cancelled, 'cancel_status': action['status'], 'delivered': delivered, 'wakes': wakes,
            'written': written}


def limit_wait_parent_reply(a, parent, action):
    header = f', re {action["messageId"]}]'
    try:
        until(lambda: any(e.get('session') == parent and header in e.get('received', '') for e in a.logged()),
              10, 'parent send answered')
    except RuntimeError:
        pass


def limit_drive(a, case, parent, child, native, account, wait_file):
    wait = f'wait {wait_file}'
    message = limit_call(a, parent, 'romacs_task_send', taskId=child, message=wait)['messageId']
    until(lambda: any(e.get('session') == native and wait in e.get('received', '') for e in a.logged()),
          20, 'child accepted parent wait')
    spent = account / 'spent'
    spent.write_text(str(int(time.time()) + 12) if case == 'same-account-reset' else '')
    prompts = ' '.join(f'(romacs-agent-send-later {a.s(child)} {lisp_text(p)})' for p, _ in LIMIT_PROMPTS)
    a.eval(f'(progn {prompts} t)')
    wait_file.touch()
    if case == 'manual-switch':
        until(lambda: any(map(limit_done, a.journal(child))), 15, 'manual switch after limit')
        limit_call(a, parent, 'romacs_task_switch', taskId=child, provider='claude2', next='say manual-next')
    return message


def limit_wait(a, child, native, mark, case):
    """A missing move is evidence in its own right. Keep the observed records."""
    def finished():
        records, events, wakes = limit_snapshot(a, child, native, mark)
        expected = 2 if case == 'two-moves' else 1
        return (sum(limit_boundary(r, case) for r in records) >= expected
                and all(any(e.get('received') == p for e in events) for p, _ in LIMIT_PROMPTS)
                and any('completed,' in w['text'] for w in wakes)
                and a.state(child) == 'idle')
    try:
        until(finished, 18 if case == 'same-account-reset' else 10, 'move, queue and parent wake')
        return True
    except RuntimeError as error:
        if not str(error).startswith('timed out'):
            raise
        return False


def limit_case(a, case):
    a.up()
    source, account, target = limit_accounts(a, case)
    parent, child, native = limit_setup(a, source, 'claude3' if case == 'two-moves' else 'claude2')
    mark = len(a.logged())
    wait_file, hit = a.root / 'release', a.root / 'restart-boundary'
    if case == 'codex-refuse':
        return limit_refusal(a, parent, child, native, mark, account / 'refuse', f'wait {wait_file}')
    limit_crash_at(a, child, case, hit)
    release = a.root / 'release-handover'
    if case.startswith('move-parent-'):
        limit_hold_handover(a, child, release)
    message = limit_drive(a, case, parent, child, native, account, wait_file)
    action = limit_parent_action(a, case, parent, child, release) if case.startswith('move-parent-') else None
    if case == 'move-parent-cancel':
        return limit_cancelled(a, child, native, mark, action)
    rooms = limit_restart_at(a, case, hit)
    completed = limit_wait(a, child, native, mark, case)
    restarted = False
    if case == 'automatic' and completed:
        a.client('--stop=none')
        limit_restart(a)
        until(lambda: a.eval(f'(romacs-agent-caught-up {a.s(child)})') == 't', 20, 'moved child caught up after restart')
        limit_wait(a, child, native, mark, case)
        restarted = True
    if case == 'move-parent-send':
        # A completed wake for the original limit can arrive before the new reply.
        limit_wait_parent_reply(a, parent, action)
    records, events, wakes = limit_snapshot(a, child, native, mark)
    (a.root / 'child-journal.json').write_text(json.dumps(records, indent=2))
    result = limit_assertions(records, events, wakes, case, target, message, f'wait {wait_file}')
    result.update(message=message, completed=completed, restarted_after_move=restarted, crash_hit=hit.exists())
    if case == 'restart-without-room':
        result['room_files_removed'] = rooms
    if case == 'move-parent-send':
        result['parent_send'] = limit_parent_sent(records, events, wakes, result, action, target)
        result['parent_send_action'] = action
    if case == 'manual-switch':
        result['manual'] = (result['boundary'] is not None
                            and not any((r.get('note') or {}).get('why') == 'usage limit' for r in records))
    checks = ('A1', 'A4') if case == 'same-account-reset' else ('A1', 'A2', 'A3', 'A4')
    result['ok'] = (completed and all(result[key] is True for key in checks)
                    and (not case.startswith('restart-') or hit.exists())
                    and result.get('parent_send', True)
                    and result.get('manual', True)
                    and (case != 'automatic' or restarted))
    return result


def limit_move(args, base):
    """Input accepted at a usage limit, queued input, and the delegated reply."""
    for prompt, digest in LIMIT_PROMPTS:
        if hashlib.sha256(prompt.encode()).hexdigest() != digest:
            raise ValueError(f'limit_move prompt pin changed: {prompt!r}')
    cases = {}
    for case in args.limit_case or LIMIT_CASES:
        case_root = base / case
        case_root.mkdir()
        try:
            # Its conversations kept by the fake harness, as a move copies them.
            a = Agents(args, case_root, 'lm', {'FAKE_HARNESS_TRANSCRIPT': '1'})
            try:
                cases[case] = limit_case(a, case)
            finally:
                a.close()
        except Exception as error:  # Keep running the other independent cases.
            cases[case] = {'ok': False, 'error': repr(error)}
        print(f'limit_move/{case}', json.dumps(cases[case]), flush=True)
    return {'ok': all(r['ok'] for r in cases.values()), 'cases': cases}


def one_answer(args, base):
    """One channel per answer: a parent's message to a task whose reply
    wakes it (wake end) ends saying the turn's reply answers it, offers no
    romacs_task_reply, and its answer wakes the parent once; to a task
    whose reply wakes no one (wake none) it offers romacs_task_reply, and
    its turn wakes no one."""
    a = Agents(args, base, 'oa')
    try:
        a.up()
        a.codex_instance()
        parent = a.start('say ready')
        a.idle(parent)

        def call(tool, arguments):
            a.send(parent, f'call {tool} ' + json.dumps(arguments))
            a.idle(parent, 60)
            return json.loads(a.called(tool)['text'])

        def told(task):
            return [w for w in (e['wake'] for e in a.logged() if 'wake' in e)
                    for _ in range(w.count(f'Delegated task {task} '))]

        ending = call('romacs_delegate_task', {'task': 'say first', 'target': {'provider': 'codex'}, 'clientRequestId': 'oa-end'})
        until(lambda: told(ending['taskId']), 30, 'first end woke the parent')
        a.idle(parent)
        quiet = call('romacs_delegate_task', {'task': 'say first', 'target': {'provider': 'codex'}, 'wake': 'none',
                                              'clientRequestId': 'oa-none'})
        a.idle(quiet['taskId'])
        runs = len(a.codex_runs())
        call('romacs_task_send', {'taskId': ending['taskId'], 'message': 'which approach?'})
        until(lambda: len(told(ending['taskId'])) >= 2, 30, 'answer woke the parent')
        end_line = [e['last'] for e in a.codex_runs()[runs:] if e['prompt'].startswith('<romacs-message')][-1]
        a.idle(parent)
        runs = len(a.codex_runs())
        call('romacs_task_send', {'taskId': quiet['taskId'], 'message': 'which approach?'})
        until(lambda: any(e['prompt'].startswith('<romacs-message') for e in a.codex_runs()[runs:]), 30, 'none task read it')
        a.idle(quiet['taskId'])
        none_line = [e['last'] for e in a.codex_runs()[runs:] if e['prompt'].startswith('<romacs-message')][-1]
        time.sleep(2)
        result = {'end_line': end_line, 'none_line': none_line,
                  'end_wakes': len(told(ending['taskId'])), 'none_wakes': len(told(quiet['taskId']))}
        result['ok'] = (end_line == "Your turn's reply answers this message from your parent."
                        and none_line.startswith('Reply to this message with romacs_task_reply(messageId="m-')
                        and result['end_wakes'] == 2 and result['none_wakes'] == 0)
        return result
    finally:
        a.close()


def gone_cwd_call(a, parent, tool, arguments):
    a.idle(parent)
    a.send(parent, f'call {tool} ' + json.dumps(arguments))
    return a.called(tool, 60)


def gone_cwd_followup(a, parent, child, reply, journal_mark):
    mark = len(a.logged())
    call = gone_cwd_call(a, parent, 'romacs_task_send', {'taskId': child, 'message': f'say {reply}'})
    evidence = {'send': call['text'], 'accepted': False}
    if call['error']:
        return evidence
    ack = json.loads(call['text'])
    message_id = ack.get('messageId')
    evidence['accepted'] = ack.get('taskId') == child and bool(message_id)
    if not evidence['accepted']:
        return evidence
    envelope = f'<romacs-message id="{message_id}" '
    try:
        turn = until(lambda: next((e for e in a.logged()[mark:] if envelope in e.get('input', '')), None),
                     30, f'{child} received {reply}')
        evidence.update(pid=turn['pid'], cwd=turn['cwd'], existing_cwd=Path(turn['cwd']).is_dir())
        if 'claude' in turn:
            evidence['conversation'] = turn['claude']
        a.until(child, lambda: a.eval(f'(romacs-agent-reply {a.s(child)})') == lisp_text(reply),
                30, f'{child} answered {reply}')
        a.idle(child)
        records = a.journal(child)[journal_mark:]
        if not any(message['id'] == message_id for record in records
                   for message in (record.get('in') or {}).get('romacsMessages', [])):
            raise RuntimeError(f'{child} did not journal delivery of {message_id}')
        evidence['reply'] = reply
        notes = [json.dumps(r['note'], ensure_ascii=False) for r in records if 'note' in r]
        evidence['inputs_and_notes'] = [e['input'] for e in a.logged()[mark:]
                                        if e.get('pid') == turn['pid'] and 'input' in e] + notes
    except RuntimeError as error:
        evidence['turn_error'] = str(error)
    return evidence


def cwd_notices(followup, cwd):
    """New harness inputs or journal notes naming the actual directory."""
    path = re.compile(r'(?<![\w./~-])' + re.escape(cwd.rstrip('/') or '/') + r'/?(?![\w/~-]|\.[\w./~-])')
    return [text for text in followup.get('inputs_and_notes', []) if path.search(text)]


def gone_cwd_start(a, parent, provider, cwd):
    """Delegate and prove the first turn ran in the directory we will remove."""
    mark = len(a.logged())
    delegated = gone_cwd_call(a, parent, 'romacs_delegate_task',
                              {'task': 'say before removal', 'cwd': str(cwd), 'mode': 'wait',
                               'target': {'provider': provider}})
    if delegated['error']:
        raise RuntimeError(delegated['text'])
    task = json.loads(delegated['text'])
    if task.get('status') != 'completed' or (task.get('result') or '').partition('\n')[0] != 'before removal':
        raise RuntimeError(f'initial turn did not complete: {task}')
    child = task['taskId']
    prompt = next(text for r in a.journal(child)
                  if (text := journal_input(r)).partition('\n')[0] == 'say before removal')
    first = next(e for e in a.logged()[mark:] if e.get('input') == prompt)
    if first['cwd'] != str(cwd.resolve()):
        raise RuntimeError(f'task started in {first["cwd"]}, expected {cwd}')
    return child, first


def gone_cwd_case(a, provider, reaped, result):
    a.up()
    a.codex_instance()
    a.eval(f'(setq romacs-agent-reap-after {"1" if reaped else "nil"})')
    parent = a.start('say ready')
    cwd = a.root / 'task-cwd'
    cwd.mkdir()
    child, first = gone_cwd_start(a, parent, provider, cwd)

    def wait_reaped(pid):
        a.until(child, lambda: not Path(f'/proc/{pid}').exists()
                and a.eval(f'(and (romacs-agent-reaped-p {a.s(child)}) '
                           f'(not (process-live-p (romacs-agent-connection {a.s(child)}))))') == 't',
                30, 'idle task reaped and harness gone')

    a.idle(child)
    pid = first['pid']
    if reaped:
        wait_reaped(pid)
    elif (os.readlink(f'/proc/{pid}/cwd') != first['cwd']
          or a.eval(f'(process-live-p (romacs-agent-connection {a.s(child)}))') == 'nil'):
        raise RuntimeError('idle task is not attached in its original directory')
    mark = len(a.journal(child))
    cwd.rmdir()
    result.update(task=child, initial_pid=pid, removed=str(cwd))
    first_send = gone_cwd_followup(a, parent, child, 'after removal one', mark)
    result['first_send'] = first_send
    result['G1'] = first_send['accepted']
    if result['G1']:
        result['G2'] = bool(first_send.get('reply') and first_send.get('existing_cwd'))
        if first_send.get('existing_cwd'):
            result['G3'] = bool(cwd_notices(first_send, first_send['cwd']))
    if provider == 'claude':
        old, new = first.get('claude'), first_send.get('conversation')
        result.update(initial_conversation=old, G5=bool(old and new and old != new))
    mark = len(a.journal(child))
    if reaped and first_send.get('reply'):
        wait_reaped(first_send['pid'])
    second = gone_cwd_followup(a, parent, child, 'after removal two', mark)
    result['second_send'] = second
    result['G4'] = bool(second['accepted'] and second.get('reply') and second.get('existing_cwd')
                        and not cwd.exists()
                        and not cwd_notices(second, second['cwd'])
                        and not cwd_notices(second, first_send.get('cwd', second['cwd'])))


def gone_cwd(args, base):
    """Both persistent harness drivers, with and without an idle reap."""
    variants = {}
    for provider in ('claude', 'codex'):
        for lifecycle in ('reaped', 'attached'):
            name = f'{provider}-{lifecycle}'
            assertions = ('G1', 'G2', 'G3', 'G4') + (('G5',) if provider == 'claude' else ())
            result = dict.fromkeys(assertions)
            variants[name] = result
            a = Agents(args, base, name)
            try:
                gone_cwd_case(a, provider, lifecycle == 'reaped', result)
            except (RuntimeError, OSError, ValueError, StopIteration) as error:
                result['error'] = repr(error)
            finally:
                a.close()
            issues = a.home / '.local/state/romacs/agents/issues.jsonl'
            result['issues'] = [json.loads(line) for line in issues.read_text().splitlines()] if issues.exists() else []
            result['ok'] = all(result[key] is True for key in assertions)
    return {'ok': all(r['ok'] for r in variants.values()), 'variants': variants}


WOKEN = re.compile(r'Delegated task (\S+) \(.*?\) \[(\w+), (\d+) chars\]:\n(.*?)'
                   r'(?=\n\nDelegated task |\n\nReply to this result|\Z)', re.S)


def woken_ids(wakes, once, interrupted):
    """Each task's end the WAKES told, one entry each (ends that came
    together share a wake): those of ONCE once each, and the INTERRUPTED
    child's failed run and next turn."""
    told = [m.groups() for w in wakes for m in WOKEN.finditer(w)]
    ids = [t[0] for t in told]
    mine = [(status, int(size), text) for task, status, size, text in told if task == interrupted['taskId']]
    return (all(ids.count(task['taskId']) == 1 for task in once) and len(ids) == len(once) + 2
            and all(int(size) == len(text) for _, _, size, text in told)
            and [m[0] for m in mine] == ['failed', 'completed'] and mine[1][2] == 'after interrupt')


def build_dir(a, commit):
    """A build directory for this binary: romacs-vm-gui and its runtime, and
    a build.json naming COMMIT, as an install makes."""
    d = a.root / f'build-{commit[:8]}'
    d.mkdir()
    binary = Path(a.args.romacs).resolve()
    runtime = Path(os.environ.get('ROMACS_RUNTIME_ROOT') or Path(__file__).resolve().parents[3])
    (d / 'romacs-vm-gui').symlink_to(binary)
    for name in ('romacs-mcp', 'romacs-agent-host'):
        (d / name).symlink_to(binary.with_name(name))
    for root in ('lisp', 'etc'):
        (d / root).symlink_to(runtime / root)
    (d / 'build.json').write_text(json.dumps({'commit': commit}))
    return d


def restart_rollback(args, base):
    """`romacs_restart' into a build that cannot start: its supervisor finds
    it never serves, starts this build again with the session, and the
    requester is told it rolled back and why, once."""
    a = Agents(args, base, 'rb')
    a.persist()
    try:
        a.up()
        target = a.root / 'build-broken'
        for sub in ('etc', 'lisp'):
            (target / sub).mkdir(parents=True)
        exe = target / 'romacs-vm-gui'
        exe.write_text('#!/bin/sh\necho "this build cannot start" >&2\nexit 1\n')
        exe.chmod(0o755)
        a.eval('(with-current-buffer (get-buffer-create "notes") (erase-buffer) (insert "carried across\\n") t)')
        requester = a.start('say ready')
        a.idle(requester)
        old_pid = a.pid
        a.send(requester, 'call romacs_restart ' + json.dumps({'target': str(target), 'delay': 1}))
        until(lambda: any(e.get('tool') == 'romacs_restart' for e in a.logged()), 30, 'requested')
        until(lambda: any(e.get('wake', '').startswith('Romacs restart ') for e in a.logged()), 300, 'requester told')
        told = [e['wake'] for e in a.logged() if e.get('wake', '').startswith('Romacs restart')]
        a.pid = int(a.eval('(emacs-pid)'))
        carried = a.eval('(and (get-buffer "notes") (with-current-buffer "notes" (buffer-string)))')
        records = sorted((a.home / '.local/state/romacs/restarts').glob('*[0-9].json'))
        record = json.loads(records[-1].read_text()) if records else {}
        result = {'old_pid': old_pid, 'new_pid': a.pid, 'told': told, 'carried': carried,
                  'verdict': record.get('verdict'), 'failed': record.get('failed'),
                  'phases': [ph['phase'] for ph in record.get('phases', [])]}
        result['ok'] = (a.pid != old_pid and len(told) == 1 and ' rolled back to ' in told[0]
                        and record.get('verdict') == 'rolled-back' and (record.get('failed') or '').startswith('start:')
                        and carried == '"carried across\\n"')
        return result
    finally:
        a.close()


def restart_hang(args, base):
    """`romacs_restart' into a build whose session never serves (its init
    loops for ever): past the start deadline its supervisor ends the hung
    server, found by its command line, starts this build again with the
    session, and the requester is told why, once."""
    a = Agents(args, base, 'rh')
    a.persist()
    with open(a.home / '.config/romacs/init.el', 'a') as init:
        init.write('(when (string-match-p "build-hang0000" (or (getenv "ROMACS_RUNTIME_ROOT") "")) (while t (sleep-for 0.2)))\n')
    try:
        a.up()
        target = build_dir(a, 'hang0000')
        a.eval("(setq romacs-restart-deadlines '(:exit 30 :start 25 :ready 60))")
        a.eval('(with-current-buffer (get-buffer-create "notes") (erase-buffer) (insert "carried across\\n") t)')
        requester = a.start('say ready')
        a.idle(requester)
        old_pid = a.pid
        a.send(requester, 'call romacs_restart ' + json.dumps({'target': str(target), 'delay': 1}))
        until(lambda: any(e.get('tool') == 'romacs_restart' for e in a.logged()), 30, 'requested')
        until(lambda: any(e.get('wake', '').startswith('Romacs restart ') for e in a.logged()), 300, 'requester told')
        told = [e['wake'] for e in a.logged() if e.get('wake', '').startswith('Romacs restart')]
        a.pid = int(a.eval('(emacs-pid)'))
        carried = a.eval('(and (get-buffer "notes") (with-current-buffer "notes" (buffer-string)))')
        # A server of this tree's still running besides the one that serves: the hung target.
        def ours(pid):
            try:
                return str(a.root) in Path(f'/proc/{pid}/environ').read_bytes().decode(errors='replace')
            except OSError:
                return False
        hung = [line for line in subprocess.run(['pgrep', '-af', '--', '--serve rh'], capture_output=True, text=True).stdout.splitlines()
                if line.split()[1].endswith('romacs-vm-gui') and int(line.split()[0]) != a.pid and ours(line.split()[0])]
        records = sorted((a.home / '.local/state/romacs/restarts').glob('*[0-9].json'))
        record = json.loads(records[-1].read_text()) if records else {}
        result = {'old_pid': old_pid, 'new_pid': a.pid, 'told': told, 'carried': carried, 'hung_left': hung,
                  'verdict': record.get('verdict'), 'failed': record.get('failed'),
                  'phases': [ph['phase'] for ph in record.get('phases', [])]}
        result['ok'] = (a.pid != old_pid and len(told) == 1 and ' rolled back to ' in told[0] and not hung
                        and record.get('verdict') == 'rolled-back' and carried == '"carried across\\n"')
        return result
    finally:
        a.close()


def restart_unit(args, base):
    """`restart' with the user manager: the server is the unit
    romacs-server-S, and its successor comes from a helper unit once that
    unit has ended."""
    bus = os.environ.get('DBUS_SESSION_BUS_ADDRESS')
    if not bus:
        return {'ok': None, 'skipped': 'no user bus'}
    return restart(args, base, bus)


def restart_race(args, base):
    """`restart' with a launcher racing the successor: a client that starts
    the server when none listens keeps asking during the restart; whichever
    server comes up restores the session, and the requester is told."""
    return restart(args, base, race=True)


def restart(args, base, bus=None, race=False):
    """An agent asks for a restart into a build: it runs once the agent's turn
    ends; the server comes back as the same server (no user manager here:
    the detached path) with the session's buffers; the requesting Claude
    session and an idle Codex session are told "Romacs restarted into
    <commit>" (the Codex one by a new turn)."""
    name = f'ru{os.getpid()}' if bus else 'rs'
    a = Agents(args, base, name, bus and {'DBUS_SESSION_BUS_ADDRESS': bus, 'ROMACS_SERVER_SLICE': 'romacs-build.slice'})
    if bus:
        a.env['WAYLAND_DISPLAY'] = str(a.runtime / a.env['WAYLAND_DISPLAY'])
        a.env['XDG_RUNTIME_DIR'] = os.environ.get('XDG_RUNTIME_DIR', f'/run/user/{os.getuid()}')
        user_manager_reachable(a.env['XDG_RUNTIME_DIR'])
        a.unit = f'romacs-server-{name}'
    a.persist()
    try:
        a.up()
        in_unit = a.eval('(and (getenv "INVOCATION_ID") t)')
        a.codex_instance()
        target = build_dir(a, 'abcdef0123456789')
        a.eval('(with-current-buffer (get-buffer-create "notes") (erase-buffer) (insert "carried across\\n") t)')
        requester = a.start('say ready')
        a.idle(requester)
        idle_codex = a.start('say codex ready', 'codex')
        a.idle(idle_codex)
        old_pid, harness = a.pid, a.harness_pid(requester)
        # The Codex session is told too, as if it had asked.
        (a.home / '.local/state/romacs/agents' / idle_codex / 'restart-wake').write_text('')
        a.send(requester, 'call romacs_restart_request ' + json.dumps({'target': str(target), 'delay': 1}))
        asked = None
        until(lambda: any(e.get('tool') == 'romacs_restart_request' for e in a.logged()), 30, 'requested')
        asked = next(e for e in a.logged() if e.get('tool') == 'romacs_restart_request')

        def new_pid():
            # Never starting a server (unless racing): the successor must be the one to.
            seconds, out = a.client(*(() if race else ('--no-start',)), '-e', '(emacs-pid)', check=False)
            return int(out) if out.isdigit() else None
        # Asked rarely: a call in flight is in the restart's way.
        time.sleep(1)
        pending = a.eval('(prin1-to-string (list (romacs-agent-state (romacs-agent-get %s)) warm-restart-last-result))'
                         % lisp_text(requester))
        for _ in range(45 if not race else 300):
            time.sleep(2 if not race else 0.3)
            if (p := new_pid()) and p != old_pid:
                break
        else:
            raise RuntimeError(f'not restarted: {pending}')
        a.pid = new_pid()
        # The requester is told the supervisor's verdict, once.
        until(lambda: any(e.get('wake', '').startswith('Romacs restart ') for e in a.logged()), 120, 'requester told')
        told = next(e['wake'] for e in a.logged() if e.get('wake', '').startswith('Romacs restart '))
        verdicts = [e['wake'] for e in a.logged() if e.get('wake', '').startswith('Romacs restart')]
        records = sorted((a.home / '.local/state/romacs/restarts').glob('*[0-9].json'))
        record = json.loads(records[-1].read_text()) if records else {}
        until(lambda: any(e.get('prompt', '').startswith('Romacs restarted') for e in a.codex_runs()), 30, 'codex told')
        codex_told = next(e['prompt'] for e in a.codex_runs() if e.get('prompt', '').startswith('Romacs restarted'))
        carried = a.eval('(and (get-buffer "notes") (with-current-buffer "notes" (buffer-string)))')
        runtime = a.eval('(getenv "ROMACS_RUNTIME_ROOT")')
        served = a.eval('romacs-server-name')
        wake_files = [p for p in (a.home / '.local/state/romacs/agents').glob('*/restart-wake')]
        result = {'in_unit': in_unit, 'unit_after': bus and subprocess.run(
                      ['systemctl', '--user', 'is-active', a.unit], capture_output=True, text=True).stdout.strip(),
                  'asked': asked['text'][:200], 'old_pid': old_pid, 'new_pid': a.pid, 'harness_same': a.harness_pid(requester) == harness,
                  'told': told, 'codex_told': codex_told, 'carried': carried, 'runtime': runtime, 'served': served,
                  'wake_files_left': len(wake_files)}
        # Racing, the launcher's server (this build) may win: it restores the
        # session in its own build, and says which.
        into = 'Romacs restarted into ' if race else 'Romacs restarted into abcdef01'
        result.update(verdict=record.get('verdict'), told_count=len(verdicts),
                      phases=[ph['phase'] for ph in record.get('phases', [])])
        result['ok'] = ('"scheduled"' in asked['text'] and a.pid != old_pid and result['harness_same']
                        and ' verified: ' in told and len(verdicts) == 1 and record.get('verdict') == 'verified'
                        and codex_told.startswith(into)
                        and carried == '"carried across\\n"' and (race or str(target) in runtime) and served == f'"{name}"'
                        and not wake_files and (in_unit == 't') == bool(bus) and (not bus or result['unit_after'] == 'active'))
        return result
    finally:
        if bus:
            subprocess.run(['systemctl', '--user', 'stop', a.unit], capture_output=True)
        a.close()


GNOSIS_FIXTURE = r"""(progn
  (require 'gnosis)
  (setq gnosis-dir (file-name-as-directory %s) gnosis-testing t gnosis-vc-auto-push nil)
  (make-directory gnosis-dir t)
  (setq gnosis-db (gnosis-sqlite-open (expand-file-name "gnosis.db" gnosis-dir)))
  (gnosis-db-init)
  (load %s nil t)
  (prin1-to-string (list (gnosis-test--add-basic-thema "Capital of France?" "Paris")
                         (gnosis-test--add-basic-thema "Capital of Greece?" "Athens")
                         (gnosis-test--add-basic-thema "Capital of Italy?" "Rome"))))"""


def gnosis(args, base):
    """Gnosis's agent layer through romacs-agent, on a fixture database in the
    private tree: the API's tools through the harness MCP client (paging by
    cursor token, preview and apply with reordered keys, practice reserved and
    cancelled with no grade written); the evaluation adapter through a fake
    Claude and a fake Codex session (pass resolved, malformed rejected), the
    tutor adapter through a fake Claude."""
    a = Agents(args, base, 'gn')
    try:
        a.up()
        a.codex_instance()
        a.eval('(setq romacs-agent-default-provider "claude")')
        helpers = Path(__file__).resolve().parents[3] / 'test/packages/gnosis/gnosis-test-helpers.el'
        ids = parity_live.read_sexp(parity_live.read_sexp(a.eval(GNOSIS_FIXTURE % (lisp(a.home / 'gnosis'), lisp(helpers)))))
        with RomacsMcp.for_server(a, agent_tools=True) as mcp:
            offered = [t for t in mcp.tools() if t.startswith('gnosis_')]
            registered = sorted(t for t in parity_live.read_sexp(a.eval("(mapcar #'car romacs-mcp-tools)"))
                                if t.startswith('gnosis_'))
            page1 = mcp.call('gnosis_content', action='search', limit=2)
            page2 = mcp.call('gnosis_content', action='search', limit=2, cursor=page1['next'])
            records = mcp.call('gnosis_content', action='fetch', ids=[str(i) for i in ids])
            first = records['items'][0]
            # Keys in another order than fetch gave them.
            change = {'add-tags': ['agent'], 'revision': first['revision'], 'id': first['id']}
            plan = mcp.call('gnosis_content', action='preview', owner=records['owner'], changes=[change])
            applied = mcp.call('gnosis_content', action='apply', **{'plan-token': plan['plan-token']})
            practice = mcp.call('gnosis_study', action='start_practice',
                                **{'thema-ids': ids[:2], 'limit': 2,
                                   'policy': {'consecutive': False, 'successes-required': 1}})
            status = mcp.call('gnosis_study', action='status', **{'session-id': practice['session-id']})
            # Native answering has the batch now: the API refuses to change it.
            _, refusal, refused = mcp.tool('gnosis_study', {'action': 'cancel', 'session-id': practice['session-id']})
            sessions = mcp.call('gnosis_study', action='sessions', limit=5)
        # Nothing graded: no review event, no practice encounter.
        reviews = a.eval('(+ (caar (sqlite-select gnosis-db "SELECT count(*) FROM review_events")) '
                         '(caar (sqlite-select gnosis-db "SELECT count(*) FROM practice_encounters")))')
        # Asked as a command would: the answer arrives later, from the session.
        ask_form = r"""(progn (defvar gnosis-live--answer nil) (setq gnosis-live--answer nil)
  (funcall %s (list :question "Capital of France?" :reference-answer "Paris" :rubric "Names Paris" :response %s)
           (lambda (r) (setq gnosis-live--answer (list 'resolved r))) (lambda (e) (setq gnosis-live--answer (list 'rejected e))))
  t)"""

        def ask(function, response):
            a.eval(ask_form % (function, response))
            until(lambda: a.eval('gnosis-live--answer') != 'nil', 40, 'evaluation answered')
            return parity_live.read_sexp(a.eval('(prin1-to-string gnosis-live--answer)'))
        a.eval("(progn (require 'gnosis-agent-romacs) t)")
        claude = ask("#'gnosis-agent-eval-romacs", '"Paris"')
        malformed = ask("#'gnosis-agent-eval-romacs", '"MALFORMED"')
        a.eval('(setq gnosis-agent-romacs-provider "codex" gnosis-agent-romacs-model "m-luna")')
        codex = ask("#'gnosis-agent-eval-romacs", '"Paris"')
        codex_run = [e for e in a.codex_runs() if e.get('prompt', '').startswith('Evaluate')][-1]
        a.eval('(setq gnosis-agent-romacs-provider nil gnosis-agent-romacs-model nil)')
        a.eval(r"""(progn (setq gnosis-live--answer nil)
  (gnosis-agent-review-romacs (list :api-version 1 :phase "evaluate" :question (list :id "q1" :question "Capital?"
                                     :reference-answer "Paris" :rubric "Paris" :hints [] :parathema nil :tags [] :source "atlas")
                                    :response "Paris")
                              (lambda (r) (setq gnosis-live--answer (list 'resolved r)))
                              (lambda (e) (setq gnosis-live--answer (list 'rejected e))))
  t)""")
        until(lambda: a.eval('gnosis-live--answer') != 'nil', 40, 'tutor answered')
        tutor = parity_live.read_sexp(a.eval('(prin1-to-string gnosis-live--answer)'))
        asks = parity_live.read_sexp(a.eval(
            "(prin1-to-string (mapcar (lambda (s) (symbol-name (romacs-agent-state s))) "
            "(seq-filter (lambda (s) (equal (plist-get (romacs-agent-options s) :role) \"ask\")) (romacs-agent-sessions))))"))
        result = {'offered': len(offered), 'paged': [len(page1['items']), len(page2['items']), page2['complete']],
                  'applied_tags': applied['items'][0].get('tags'), 'practice': practice.get('status'),
                  'status': status.get('status'), 'cancel_refused': [refused, refusal[:120]], 'sessions': len(sessions['items']),
                  'review_rows': reviews, 'claude': claude, 'malformed': malformed, 'codex': codex,
                  'codex_turn_model': codex_run['model'] == 'm-luna', 'tutor': tutor, 'ask_states': asks}
        result['ok'] = (sorted(offered) == registered and result['paged'] == [2, 1, True] and 'agent' in (result['applied_tags'] or [])
                        and practice.get('status') in ('pending', 'running') and refused and 'native review' in refusal
                        and reviews == '0' and 'resolved' in claude and 'pass' in claude
                        and 'rejected' in malformed and 'no grade recorded' in malformed
                        and 'resolved' in codex and result['codex_turn_model'] and 'resolved' in tutor
                        and all(state in ('ended', 'idle', 'detached') for state in parity_live.read_sexp(asks)))
        return result
    finally:
        a.close()


def launcher(args, base):
    """Editors started as the launcher starts them (no `--server'),
    restarted with their sessions detached.  A session's relay names its
    own route, a link the process attached to it leads to itself: the next
    editor, restoring at startup with no command, attaches and leads each
    route to itself, so a harness's next romacs_eval reaches it.  Two
    editors attached to different sessions each get their own sessions'
    calls; an attach the supervisor refuses changes no route.  A session an
    earlier build started (its relay naming that editor's session-PID path)
    is led the same way.  Stale endpoints of ended processes are removed;
    nothing live or not ours is touched."""
    import socket as sockets
    a = Agents(args, base, 'ln')
    editors = []
    try:
        runtime = a.runtime / 'romacs'
        relay = Path(args.romacs).with_name('romacs-mcp')
        later = '"later 20 call romacs_eval {\\"instance\\": \\"?\\", \\"code\\": \\"(emacs-pid)\\"}"'
        own = lambda editor: runtime / f'agents/editor/{editor.pid}.sock'

        def start():
            log = (a.root / f'editor-{len(editors)}.log').open('w')
            # As the launcher starts it: GNU's Lisp loaded, no server.
            editor = subprocess.Popen([args.romacs, '--loadup'], env=a.env, cwd=a.root / 'work', stdout=log, stderr=log,
                                      stdin=subprocess.DEVNULL)
            editors.append(editor)
            a.pid = editor.pid
            return editor

        def ask(socket, code):
            with RomacsMcp.connect(socket, relay, a.env) as client:
                return client.call('romacs_eval', code=code)

        def stop(editor):
            editor.terminate()
            editor.wait(30)

        def pids(sid):
            return {e.get('pid') for e in a.logged() if e.get('started') == sid}

        def reached(sid, editor, after=0):
            return any(e.get('tool') == 'romacs_eval' and e['text'].strip() == str(editor.pid)
                       and e.get('pid') in pids(sid) and e['t'] > after for e in a.logged())

        def route(sid):
            path = json.loads((a.home / '.local/state/romacs/agents' / sid / 'mcp.json').read_text())
            return Path(path['mcpServers']['romacs']['args'][1])

        def started(socket):
            sid = str(ask(socket, f'(romacs-agent-id (romacs-agent-start {lisp(a.work)} "say ready"))')).strip('"')
            until(lambda: ask(socket, f'(romacs-agent-state (romacs-agent-get {lisp_text(sid)}))') == 'idle', 30, f'{sid} idle')
            return sid

        a.work.mkdir(parents=True, exist_ok=True)
        # Editor 0 is as editors were: its endpoint on its own pid's path,
        # which its sessions' relays name.
        (a.home / '.config/romacs/init.el').write_text(
            (a.home / '.config/romacs/init.el').read_text() + f"""
(setq romacs-agent-claude-program {lisp(HARNESS)})
(when (file-exists-p {lisp(a.root / 'old-endpoint')})
  (run-at-time 0.5 nil
               (lambda ()
                 (require 'romacs-agent)
                 (let ((socket (format "%sromacs/session-%d/server.sock" (file-name-as-directory (getenv "XDG_RUNTIME_DIR")) (emacs-pid))))
                   (make-directory (file-name-directory socket) t)
                   (set-file-modes (file-name-directory socket) #o700)
                   (romacs-mcp-start socket)
                   (defun romacs-agent--route (_) socket)))))
""")
        (a.root / 'old-endpoint').write_text('')
        old = start()
        old_socket = runtime / f'session-{old.pid}/server.sock'
        until(lambda: old_socket.is_socket(), 60, 'the old per-process endpoint')
        pinned = started(old_socket)
        (a.root / 'old-endpoint').unlink()
        # Earlier builds' directories: one of an editor long gone, its socket
        # stale (removed); a live listener under a dead number (a server so
        # named) and a link to a directory elsewhere (both untouched).
        def plant(name, listen=False):
            directory = runtime / name
            directory.mkdir(mode=0o700)
            node = sockets.socket(sockets.AF_UNIX)
            node.bind(str(directory / 'server.sock'))
            if listen:
                node.listen()
                return node
            node.close()
        plant('session-999999')
        listener = plant('session-999998', listen=True)
        elsewhere = a.root / 'elsewhere'
        elsewhere.mkdir()
        (elsewhere / 'server.sock').write_text('not a socket')
        (runtime / 'session-999997').symlink_to(elsewhere)
        ask(old_socket, f'(romacs-agent-send (romacs-agent-get {lisp_text(pinned)}) {later})')
        stop(old)
        # Editor 1: started with no command; it attaches the pinned session
        # and leads that session's old path to itself.
        one = start()
        until(lambda: reached(pinned, one), 60, 'the pinned session reached editor 1')
        linked = os.readlink(old_socket) if old_socket.is_symlink() else None
        fresh = started(own(one))
        fresh_route = route(fresh)
        for sid in (pinned, fresh):
            ask(own(one), f'(romacs-agent-send (romacs-agent-get {lisp_text(sid)}) {later})')
        stop(one)
        two = start()
        until(lambda: reached(pinned, two) and reached(fresh, two), 60, 'both sessions reached editor 2')
        # Editor 3 starts while editor 2 is attached: the supervisors refuse
        # it and no route moves.  Editor 3 then takes the fresh session over
        # (an attach that steals it: a connection editor 2 merely lost, its
        # relay's next hello attaches it there again): only that session's
        # calls reach editor 3, the pinned one's editor 2.
        three = start()
        until(lambda: own(three).is_socket(), 60, "editor 3's endpoint")
        # Longer than any supervisor takes to refuse (an earlier one, with no
        # acknowledgement, is taken as kept only after 3 s connected).
        time.sleep(4)
        kept = (os.readlink(fresh_route), os.readlink(old_socket))
        ask(own(three), f'(progn (romacs-agent--attach (romacs-agent-get {lisp_text(fresh)}) 10 t) t)')
        until(lambda: os.readlink(fresh_route) == str(own(three)), 15, "the fresh route led to editor 3")
        mark = time.time()
        ask(own(three), f'(romacs-agent-send (romacs-agent-get {lisp_text(fresh)}) {later})')
        ask(own(two), f'(romacs-agent-send (romacs-agent-get {lisp_text(pinned)}) {later})')
        until(lambda: reached(fresh, three, mark) and reached(pinned, two, mark), 60, 'each session reached its own editor')
        # A supervisor that refuses late (another server's long replay held
        # it): an attach it never keeps moves no route, even with the
        # endpoint replaced (a promotion) while the refusal is pending.
        import threading
        late_id = '22222222-3333-4444-8555-666666666666'
        late_dir = a.home / '.local/state/romacs/agents' / late_id
        late_dir.mkdir(mode=0o700)
        # Where Romacs looks for its supervisor: named by the session id alone.
        late_socket = runtime / 'agents' / f'{late_id[:8]}-{hashlib.sha256(late_id.encode()).hexdigest()[:8]}' / 'host.sock'
        late_socket.parent.mkdir(mode=0o700, parents=True)
        late = sockets.socket(sockets.AF_UNIX)
        late.bind(str(late_socket))
        late.listen()

        def refuse_late():
            peer, _ = late.accept()
            peer.recv(4096)
            time.sleep(6)
            # As a supervisor does, its refusal goes to an editor that may
            # have hung up meanwhile (its endpoint replaced): no error.
            try:
                peer.sendall(b'{"refused": "attached", "pid": 1}\n')
            except (BrokenPipeError, ConnectionResetError):
                pass
            peer.close()
        threading.Thread(target=refuse_late, daemon=True).start()
        (late_dir / 'manifest.json').write_text(json.dumps(
            {'id': late_id, 'harness': 'claude', 'provider': 'claude', 'configDir': None, 'cwd': str(a.work),
             'title': 'late', 'hostSocket': str(late_socket), 'argv': [], 'options': {}}))
        late_route = runtime / f'agents/route/{late_id}.sock'
        late_started = time.time()
        ask(own(three), f'(progn (romacs-agent--load {lisp(late_dir)}) t)')
        # Editor 3 becomes a named server: its endpoint is replaced, and the
        # session attached to it leads to the new one.
        try:
            # Answered by nothing: the call's own endpoint is the one replaced.
            ask(own(three), '(progn (run-at-time 0 nil (lambda () (romacs-server-start "promoted"))) t)')
        except Exception:  # noqa: BLE001
            pass
        promoted = runtime / 'promoted/server.sock'
        until(lambda: os.readlink(fresh_route) == str(promoted), 15, 'the fresh route led to the promoted server')
        mark = time.time()
        ask(promoted, f'(romacs-agent-send (romacs-agent-get {lisp_text(fresh)}) {later})')
        until(lambda: reached(fresh, three, mark), 60, 'the fresh session reached the promoted server')
        time.sleep(max(0, late_started + 7 - time.time()))
        late_moved = os.path.lexists(late_route)
        late.close()
        # Both gone, a named server starts: it attaches both, leads both routes.
        for sid, socket in ((fresh, promoted), (pinned, own(two))):
            ask(socket, f'(romacs-agent-send (romacs-agent-get {lisp_text(sid)}) {later})')
        stop(two)
        stop(three)
        mark = time.time()
        a.up()
        until(lambda: reached(fresh, a, mark - 25) and reached(pinned, a, mark - 25), 60, 'both sessions reached the server')
        listener.close()
        left = sorted(p.name for p in runtime.glob('session-*'))
        editor_dir = sorted(p.name for p in (runtime / 'agents/editor').iterdir())
        result = {'editors': [e.pid for e in editors], 'fresh_route': str(fresh_route), 'old_link': linked,
                  'kept_on_refusal': kept, 'late_refusal_moved_route': late_moved,
                  'session_dirs_left': left, 'editor_dir_at_end': editor_dir,
                  'evals': [e['text'] for e in a.logged() if e.get('tool') == 'romacs_eval']}
        result['ok'] = (fresh_route.parent == runtime / 'agents/route' and linked == str(own(one))
                        and kept == (str(own(two)), str(own(two))) and not late_moved
                        and left == sorted([f'session-{old.pid}', 'session-999997', 'session-999998'])
                        and (elsewhere / 'server.sock').read_text() == 'not a socket'
                        and editor_dir == [])
        return result
    finally:
        for editor in editors:
            if editor.poll() is None:
                editor.kill()
        a.close()


UNICODE = 'it’s café 中文 😀 é ok'


def unicode(args, base):
    """Non-ASCII through every boundary of a session: the prompt (’, é,
    CJK, emoji, a combining mark) to the harness and its reply, the
    journal, the chat and its title, the manifest after a restart, a tool's
    input and output, a buffer read with a raw byte in it (its byte written
    out, the rest intact, not the whole result refused), a Codex turn, and a
    harness transcript imported from history."""
    a = Agents(args, base, 'uc')
    try:
        a.up()
        a.work.mkdir(parents=True, exist_ok=True)
        sid = a.start(f'say {UNICODE}')
        a.idle(sid)
        chat = a.chat(sid)
        journal = a.journal(sid)
        sent = next((r['in'] for r in journal if isinstance(r.get('in'), dict) and r['in'].get('type') == 'user'), {})
        sent_text = (sent.get('message') or {}).get('content')
        results = a.results(sid)
        title = a.eval(f'(romacs-agent-title {a.s(sid)})')
        buffer_name = a.eval(f'(buffer-name (romacs-agent-log-chat {a.s(sid)}))')
        # A tool's input and output.
        a.send(sid, 'call romacs_eval ' + json.dumps({'instance': '?', 'code': f'(concat "{UNICODE}")'}))
        a.idle(sid)
        evaluated = a.called('romacs_eval')
        # A raw byte in a buffer a tool reads.
        a.eval('(with-current-buffer (get-buffer-create "raw") (erase-buffer) '
               f'(insert "a" (unibyte-string 255) "b {UNICODE}") t)')
        a.send(sid, 'call romacs_buffer_read ' + json.dumps({'instance': '?', 'name': 'raw', 'start': 1, 'maxChars': 100}))
        a.idle(sid)
        read = a.called('romacs_buffer_read')
        chat_after = a.chat(sid)
        # A session in a non-ASCII directory, the editor's locale Latin-1:
        # the harness starts there all the same.
        odd = a.work / 'caf\u00e9-w\u00f6rk'
        odd.mkdir()
        other = a.eval(f'(let ((locale-coding-system (quote latin-1)) (default-process-coding-system (quote (latin-1 . latin-1)))) '
                       f'(romacs-agent-id (romacs-agent-start {lisp_text(str(odd))} "say ok")))').strip('"')
        a.idle(other)
        started_in = next((e.get('cwd') for e in a.logged() if e.get('started') == other), None)
        # A Codex turn.
        a.codex_instance()
        codex = a.start(f'say {UNICODE}', 'codex')
        a.idle(codex)
        codex_reply = a.eval(f'(romacs-agent-reply {a.s(codex)})')
        # The manifest's title after a restart.
        a.client('--stop=none')
        until(lambda: not Path(f'/proc/{a.pid}').exists(), 15, 'server gone')
        a.restart()
        title_again = a.eval(f'(romacs-agent-title {a.s(sid)})')
        # A transcript in the harness's history with non-ASCII.
        claude_dir = a.home / '.config/claude/acct'
        cid = '33333333-4444-4555-8666-777777777777'
        project = claude_dir / 'projects' / str(a.work).replace('/', '-')
        project.mkdir(parents=True)
        (project / f'{cid}.jsonl').write_text(json.dumps(
            {'type': 'user', 'isSidechain': False, 'cwd': str(a.work), 'timestamp': '2026-11-04T10:00:00Z',
             'message': {'role': 'user', 'content': UNICODE}}, ensure_ascii=False, separators=(',', ':')) + '\n',
            encoding='utf-8')
        a.providers([('claude', claude_dir)])
        # Listed once its scan has found it: the scan runs off the editor.
        listed_now = lambda: parity_live.read_sexp(a.eval('(progn (require (quote romacs-agent-history)) (romacs-agent-history-list) '
                                                          '(mapcar (lambda (i) (plist-get i :title)) (romacs-agent-history-items)))')) or []
        try:
            listed = until(lambda: (lambda titles: titles if any(UNICODE in t for t in titles) else None)(listed_now()),
                           30, 'the transcript listed')
        except RuntimeError:
            listed = listed_now()
        view = parity_live.read_sexp(a.eval(f'(with-current-buffer (save-window-excursion (romacs-agent-history-open '
                                            f'(seq-find (lambda (i) (equal (plist-get i :id) {lisp_text(cid)})) (romacs-agent-history-items)))) '
                                            '(buffer-substring-no-properties (point-min) (point-max)))'))
        result = {'chat': chat[:300], 'sent': sent_text, 'results': results, 'title': title, 'buffer': buffer_name,
                  'evaluated': evaluated, 'read': read, 'codex_reply': codex_reply, 'title_again': title_again,
                  'listed': listed, 'view': (view or '')[:200], 'started_in': started_in}
        result['ok'] = (f'❯ say {UNICODE}' in chat and UNICODE in chat.split(f'❯ say {UNICODE}', 1)[1]
                        and sent_text == f'say {UNICODE}' and results and results[0] == UNICODE
                        and UNICODE in title and UNICODE in buffer_name
                        and UNICODE in evaluated['text'] and not evaluated['error']
                        and json.loads(read['text'])['text'] == 'a\ufffdb ' + UNICODE and not read['error']
                        and started_in == str(odd)
                        and UNICODE in chat_after.split('romacs_eval', 1)[1]
                        and UNICODE in codex_reply and UNICODE in title_again
                        and any(UNICODE in t for t in listed) and f'❯ {UNICODE}' in (view or ''))
        return result
    finally:
        a.close()


def environment(args, base):
    """A harness gets the editor's environment but for what no harness
    inherits: the editor's own launch variables (its build, its usage log,
    its font), an orchestrator's (T3 Code's), and every harness's own (a
    parent Claude Code's or Codex's session, their configuration
    variables).  Only the session's own configuration variable is set,
    for its instance.  So under both launches: a user unit (which also
    unsets them from the user manager's environment) and the detached
    fallback (systemd-run failing)."""
    a = Agents(args, base, 'ev')
    try:
        a.up()
        launch = {'ROMACS_RUNTIME_ROOT': '/installed/build', 'ROMACS_LISP_DIR': '/installed/build/lisp',
                  'ROMACS_USAGE_LOG': '/sessions/ended/usage.jsonl', 'ROMACS_GUI_FONT': 'Iosevka',
                  'ROMACS_GUI_FONT_SIZE': '15', 'AGENT_TEST_KEPT': 'kept'}
        parent = {'CLAUDECODE': '1', 'CLAUDE_CODE_SESSION_ID': 'parent', 'CLAUDE_CONFIG_DIR': '/parent/claude',
                  'CLAUDE_CODE_ENTRYPOINT': 'sdk-ts', 'T3CODE_THREAD_ID': 'thread-1', 'T3CODE_CLI_PATH': '/t3',
                  'CODEX_HOME': '/parent/codex', 'CODEX_THREAD_ID': 'parent-thread', 'CODEX_CI': '1'}
        dropped = [k for k in {**launch, **parent} if k != 'AGENT_TEST_KEPT']
        a.eval('(progn ' + ' '.join(f'(setenv {lisp_text(k)} {lisp_text(v)})' for k, v in {**launch, **parent}.items()) + ' t)')
        codex_home = a.codex_instance()
        a.work.mkdir(parents=True, exist_ok=True)

        def children(tag):
            """A Claude session (its default directory: no variable) and a
            Codex one (its own home), their logged environments."""
            sid = a.start(f'say ready {tag}')
            a.idle(sid)
            tid = a.start(f'say ready {tag}', 'codex')
            until(lambda: any(e.get('prompt') == f'say ready {tag}' for e in a.codex_runs()), 30, f'codex {tag} ran')
            claude = next(e.get('env', {}) for e in a.logged() if e.get('started') == sid)
            codex = next(e.get('env', {}) for e in a.codex_runs() if e.get('prompt') == f'say ready {tag}')
            return sid, tid, claude, codex

        sid, tid, claude, codex = children('unit')
        # A command the agent's own evaluation starts in the editor.
        a.send(sid, 'call romacs_eval ' + json.dumps(
            {'instance': '?', 'code': '(shell-command-to-string "env | grep -E \'^(ROMACS_|CLAUDE|CODEX_|T3CODE_|AGENT_TEST_)\' | sort")'}))
        a.idle(sid)
        from_eval = a.called('romacs_eval')['text']
        # The unit unsets them even from the user manager's environment.
        unit = a.eval(f'(romacs-agent-unit {a.s(sid)})').strip('"')
        unset = subprocess.run(['systemctl', '--user', 'show', '-p', 'UnsetEnvironment', unit],
                               capture_output=True, text=True).stdout.strip() if unit != 'nil' else 'no unit'
        # The detached fallback: a systemd-run that fails.
        stub = a.root / 'no-systemd'
        stub.mkdir()
        (stub / 'systemd-run').write_text('#!/bin/sh\nexit 1\n')
        (stub / 'systemd-run').chmod(0o755)
        a.eval(f'(progn (setq exec-path (cons {lisp(stub)} exec-path)) t)')
        sid2, tid2, claude2, codex2 = children('detached')
        detached = [a.eval(f'(romacs-agent-unit {a.s(s)})') for s in (sid2,)]

        def clean(env, own=None):
            return (not any(k in env for k in dropped if k != own)
                    and env.get('AGENT_TEST_KEPT') == 'kept')
        result = {'claude_env': claude, 'codex_env': codex, 'claude_detached': claude2, 'codex_detached': codex2,
                  'eval_env': from_eval, 'unit_unset': unset, 'detached_units': detached}
        result['ok'] = (clean(claude) and clean(claude2)
                        and clean(codex, 'CODEX_HOME') and codex.get('CODEX_HOME') == str(codex_home)
                        and clean(codex2, 'CODEX_HOME') and codex2.get('CODEX_HOME') == str(codex_home)
                        and not any(k in from_eval for k in dropped) and 'AGENT_TEST_KEPT' in from_eval
                        and (unset == 'no unit' or all(k in unset for k in dropped))
                        and detached == ['nil'])
        return result
    finally:
        a.close()


def mcp_tour(args, base):
    """Every tool the endpoint offers, called once through the MCP client a
    harness uses (romacs_mcp_client, the romacs-mcp relay), each answering
    with a result or a tool error, never a protocol error or silence; the
    server's initialize instructions name romacs_identity, romacs_observe,
    romacs_eval and romacs_help; observe's buffers are counts by kind, and
    names (a private chat's only with private) when asked.  Gnosis's tools,
    with no session or database here, answer their refusals."""
    a = Agents(args, base, 'to')
    try:
        a.up()
        a.work.mkdir(parents=True, exist_ok=True)
        with RomacsMcp.for_server(a, agent_tools=True) as mcp:
            instructions = mcp.server.get('instructions', '')
            names = mcp.tools()
            mcp.call('romacs_eval', code='(progn (with-current-buffer (get-buffer-create "*tour*") (erase-buffer) (insert "abc")) '
                                         '(get-buffer-create "*-jabber-chat-friend@example.org*") t)')
            tick = json.loads(mcp.tool('romacs_buffer_read', {'instance': mcp.identity(), 'name': '*tour*', 'start': 1,
                                                              'maxChars': 10})[1]).get('tick')
            note = a.work / 'note.txt'
            note.write_text('one\n')
            (a.work / 'tour-live.el').write_text(TOUR_LIVE)
            book = a.work / 'tour.pdf'
            book.write_bytes(tour_pdf())
            plan = {
                'romacs_identity': {}, 'romacs_help': {}, 'romacs_observe': {}, 'romacs_context': {},
                'romacs_eval': {'code': '(+ 1 2)'},
                'romacs_buffer_list': {'offset': 0, 'limit': 8}, 'romacs_buffer_read': {'name': '*tour*', 'start': 1, 'maxChars': 10},
                'romacs_buffer_edit': {'name': '*tour*', 'expectedTick': tick, 'edits': [{'start': 1, 'end': 2, 'text': 'X'}]},
                'romacs_visit': {'path': str(note)},
                **{name: {'file': str(book), **arguments} for name, arguments in {
                    'document_open': {'page': 1}, 'document_read': {}, 'document_page_image': {}, 'document_outline': {},
                    'document_search': {'text': 'kidney'}, 'document_note': {'note': 'toured'}, 'document_notes': {},
                    'document_mark': {}}.items()},
                'document_view': {},
                'romacs_file_write': {'path': str(note), 'text': 'two\n', 'save': True},
                'romacs_send_keys': {'keys': 'C-a'}, 'romacs_wait_idle': {'timeout': 5},
                'romacs_call_outcome': {'id': 'no-such-call'},
                'romacs_restart_status': {},
                'romacs_option_search': {'query': 'kill-ring'},
                'romacs_option_describe': {'name': 'kill-ring-max'},
                'romacs_option_set': {'name': 'kill-ring-max', 'value': '61'},
                'romacs_option_save': {'name': 'kill-ring-max', 'value': '62'},
                'romacs_orchestrator_capabilities': {},
                'romacs_delegate_task': {'task': 'say toured', 'cwd': str(a.work)},
                'romacs_task_list': {},
                'romacs_live_update': {'files': [str(a.work / 'tour-live.el')], 'plan': True},
                'romacs_live_test': {'worktree': str(TREE), 'modules': ['romacs-live-tour-none']},
                'romacs_usage_query': {},
            }
            answered, errors, protocol, silent = {}, {}, {}, []

            def given(name):
                """PLAN's arguments for NAME, else schema-valid ones: each
                required field a value of its type."""
                schema = mcp.schemas().get(name, {})
                arguments = dict(plan.get(name, {}))
                for field in schema.get('required', []):
                    if field not in arguments:
                        kind = schema.get('properties', {}).get(field, {}).get('type')
                        arguments[field] = {'string': 'tour', 'integer': 1, 'number': 1, 'boolean': False,
                                            'array': [], 'object': {}}.get(kind, 'tour')
                if 'instance' in schema.get('properties', {}):
                    arguments['instance'] = mcp.identity()
                return arguments

            def call(name, arguments):
                """Its answer: a result, a tool error, a protocol error or none."""
                _, reply = mcp.request('tools/call', {'name': name, 'arguments': arguments}, 60)
                if 'error' in reply:
                    (protocol.__setitem__(name, reply['error']) if 'code' in reply['error'] else silent.append(name))
                    return None
                text = ''.join(c.get('text', '') for c in reply['result'].get('content', []))
                answered[name] = text
                if reply['result'].get('isError'):
                    errors[name] = text[:200]
                return text

            on_task = ('romacs_task_status', 'romacs_task_read', 'romacs_task_send', 'romacs_task_switch', 'romacs_task_cancel')
            # A restart would end the tour's server: the `restart' workflows call it.
            elsewhere = ('romacs_restart',)
            web = tuple(n for n in names if n.startswith('browser_'))
            for name in [n for n in names if n not in on_task + web + ('romacs_restart_request',) + elsewhere]:
                call(name, given(name))
            # The browser's on a page browser_open made, which each acts on; without CEF, none.
            if browser_ready():
                page = None
                for name, arguments, _ in browser_tour(a.work):
                    if name in names:
                        text = call(name, {'instance': mcp.identity(),
                                           **{k: (page if v == OPENED_PAGE else v) for k, v in arguments.items()}})
                        if name == 'browser_open' and text and name not in errors:
                            page = json.loads(text).get('page')
            else:
                elsewhere += web
            task = (json.loads(answered['romacs_delegate_task']).get('taskId')
                    if 'romacs_delegate_task' in answered and 'romacs_delegate_task' not in errors else None)
            # The task this caller delegated: its status, a message to it, its end.
            for name in on_task:
                if name in names:
                    call(name, {'instance': mcp.identity(), 'taskId': task or 'none',
                                **({'message': 'say again'} if name == 'romacs_task_send' else {})})
            observed = mcp.call('romacs_observe')
            listed = mcp.call('romacs_observe', buffers=True)
            private = mcp.call('romacs_observe', buffers=True, private=True)
            helped = answered.get('romacs_help', '')
            # Last: it restarts the editor once this caller's turn ends.
            if 'romacs_restart_request' in names:
                call('romacs_restart_request', {'instance': mcp.identity(), 'delay': 3600})
        friend = '*-jabber-chat-friend@example.org*'
        result = {'tools': names, 'errors': errors, 'protocol_errors': protocol, 'no_reply': silent,
                  'instructions': instructions, 'help': helped[:600],
                  'buffers_default': observed.get('buffers'), 'buffers_listed': listed.get('buffers'),
                  'project': observed.get('buffer', {}).get('project'), 'last_user_error': observed.get('lastUserError'),
                  'unanswered': [n for n in names if n not in answered and n not in protocol and n not in silent
                                 and n not in elsewhere]}
        result['ok'] = (not result['unanswered'] and not protocol and not silent and len(names) >= 16
                        and all(n in instructions for n in ('romacs_identity', 'romacs_observe', 'romacs_eval', 'romacs_help'))
                        and helped.startswith('core:') and 'agents:' in helped
                        and isinstance(observed.get('buffers'), dict) and 'byKind' in observed['buffers']
                        and friend not in json.dumps(observed['buffers'])
                        and '*tour*' in listed['buffers'] and friend not in listed['buffers']
                        and friend in private['buffers']
                        # Gnosis's refuse without a session or database (none here); romacs_task_watch
                        # without a running unit or a calling task; romacs_dev_check where no Romacs
                        # tree is (the tour's project); romacs_attach, romacs_task_reply,
                        # romacs_task_renew and romacs_task_answer from a caller that is no agent
                        # session (the tour's client), and romacs_task_adopt for it.
                        and all(n.startswith('gnosis_') or n in ('romacs_call_outcome', 'romacs_restart_request',
                                                                  'romacs_task_watch', 'romacs_dev_check',
                                                                  'romacs_attach', 'romacs_task_reply',
                                                                  'romacs_task_renew', 'romacs_task_answer',
                                                                  'romacs_task_adopt')
                                for n in errors)
                        and task is not None)
        return result
    finally:
        a.close()


def instances(args, base):
    """T3 Code's instances through the `t3' entry, as an init recommends:
`(t3 ("claude" . "~/.claude") ("claude2" . DIR) ("codex" . "~/.codex"))'.
    A fixture of T3's settings (its two defaults implicit, a second Claude
    Code account as T3 stores it, a Codex account overlay) gives claude,
    codex and claude2 from T3 (the Lisp fallbacks unused), the overlay
    disabled with why; the harness's own capabilities call lists them; a
    session started by the T3 id runs that instance's directory."""
    a = Agents(args, base, 'in')
    try:
        second = a.home / '.config/claude/second'
        second.mkdir(parents=True)
        (a.home / '.codex').mkdir()
        t3 = a.home / '.t3/userdata/settings.json'
        t3.parent.mkdir(parents=True)
        t3.write_text(json.dumps({'providerInstances': {
            'claudeAgent_claude2': {'driver': 'claudeAgent', 'displayName': 'Claude2', 'enabled': True,
                                    'config': {'homePath': '~/.config/claude/second'}},
            'codex_personal': {'driver': 'codex', 'displayName': 'Codex Personal',
                               'config': {'shadowHomePath': '~/.codex-t3/personal'}}}}))
        a.up()
        a.eval('(setq romacs-agent-providers (quote (t3 ("claude" . "~/.claude") ("claude2" . "~/.config/claude/other") '
               '("codex" . "~/.codex"))))')
        sid = a.start('say ready')
        a.idle(sid)
        a.send(sid, 'call romacs_orchestrator_capabilities ' + json.dumps({'instance': '?'}))
        a.idle(sid)
        capabilities = json.loads(a.called('romacs_orchestrator_capabilities')['text'])
        providers = {p['providerInstanceId']: p for p in capabilities.get('providers', [])}
        # A T3 id starts its instance.
        aliased = a.eval('(romacs-agent-provider (romacs-agent-start default-directory "say hi" nil "claudeAgent_claude2"))').strip('"')
        until(lambda: any(e.get('config_dir') == str(second) for e in a.logged()), 20, 'claude2 started')
        result = {'providers': {k: {f: v.get(f) for f in ('source', 'enabled', 't3InstanceId', 'configDir')}
                                for k, v in providers.items()},
                  'constraints': capabilities.get('constraints'), 'default': capabilities.get('default'), 'aliased': aliased}
        result['ok'] = (list(providers) == ['claude', 'codex', 'claude2', 'codex-personal']
                        and all(providers[n]['source'] == 't3' and providers[n]['enabled'] for n in ('claude', 'codex', 'claude2'))
                        and providers['claude2']['configDir'] == str(second)
                        and providers['claude2']['t3InstanceId'] == 'claudeAgent_claude2'
                        and providers['codex-personal']['enabled'] is False
                        and any('T3 auth overlay' in c['reason'] and c['id'] == 'codex_personal'
                                for c in capabilities.get('constraints', []))
                        and capabilities.get('default') == 'claude' and aliased == 'claude2')
        return result
    finally:
        a.close()


def rpc(args, base):
    """A harness Romacs learns of by its driver and nothing else: fakerpc
    (harness/fakerpc.el, defined by this test) runs fake_rpc.py, which takes
    no prompt before `initialize' then `session/new' (or `session/load'),
    each step after the last one's answer.  Two turns and an approval; a
    server restart while its `initialize' is unanswered: no step sent again,
    a message sent meanwhile held until it is ready; unsolicited lines before
    a step's echo: still one copy; a stop and resume: `initialize' and
    `session/load' again, request ids still rising; its transcripts listed,
    viewed and imported, the same conversation id in two configuration
    directories two sessions."""
    a = Agents(args, base, 'rp')
    try:
        homes = [a.home / '.fakerpc-a', a.home / '.fakerpc-b']
        # Compact, as harnesses write their transcripts.
        line = lambda o: json.dumps(o, separators=(',', ':')) + '\n'
        for home, title in zip(homes, ('fixture in a', 'fixture in b')):
            (home / 'sessions').mkdir(parents=True)
            (home / 'sessions' / 'rpc-same.jsonl').write_text(
                line({'type': 'prompt', 'text': f'say {title}', 'cwd': str(a.work)}) + line({'type': 'reply', 'text': title}))
        (homes[0] / 'sessions' / 'rpc-fixture.jsonl').write_text(
            line({'type': 'prompt', 'text': 'say from the fixture', 'cwd': str(a.work)})
            + line({'type': 'reply', 'text': 'from the fixture'}))
        a.work.mkdir(parents=True, exist_ok=True)
        # The driver, from this test alone, in the init too: a restarted
        # server restores its sessions knowing it.
        setup = (f"(progn (load {lisp(RPC_DRIVER)}) (setq fakerpc-program (list \"python3\" {lisp(RPC)})) "
                 f"(setq romacs-agent-providers (list (cons \"fakerpc\" {lisp(homes[0])}) "
                 f"(list \"fakerpc2\" :harness 'fakerpc :config-dir {lisp(homes[1])})) "
                 # Asked, not allowed: the default allows every tool call unasked.
                 "romacs-agent-approval-policy 'ask) t)")
        (a.home / '.config/romacs').mkdir(parents=True, exist_ok=True)
        with open(a.home / '.config/romacs/init.el', 'a') as init:
            init.write(f"\n(setq romacs-agent-claude-program {lisp(HARNESS)})\n(with-eval-after-load 'romacs-agent {setup})\n")
        a.up()
        a.eval(setup)
        rpcs = lambda: [e for e in a.logged() if 'rpc' in e or 'rpc_started' in e]
        done = lambda sid: int(a.eval(f'(romacs-agent-done-seq {a.s(sid)})'))

        def turn(sid, text, expect):
            before = done(sid)
            a.send(sid, text)
            until(lambda: done(sid) > before, 30, f'{text} answered')
            until(lambda: expect in a.chat(sid), 10, f'{expect} shown')

        # Two turns and an approval.
        sid = a.start('say one', 'fakerpc')
        until(lambda: done(sid) > 0, 30, 'first turn')
        a.send(sid, 'ask ls -la')
        until(lambda: a.state(sid) == 'waiting-approval', 30, 'approval asked')
        a.eval(f'(romacs-agent-respond {a.s(sid)} (car (hash-table-keys (romacs-agent-approvals {a.s(sid)}))) t)')
        until(lambda: 'permission allow' in a.chat(sid), 30, 'approval answered')
        a.idle(sid)
        turn(sid, 'say two', 'two')
        native = a.eval(f'(romacs-agent-harness-session {a.s(sid)})').strip('"')
        run1 = [e for e in rpcs() if e.get('rpc') in ('initialize', 'session/new', 'session/load', 'session/prompt')]
        # Stopped and resumed: its startup again, going on with its session.
        a.eval(f'(romacs-agent-stop {a.s(sid)})')
        until(lambda: a.state(sid) in ('ended', 'detached'), 15, 'stopped')
        a.eval(f'(romacs-agent-resume {a.s(sid)})')
        turn(sid, 'say three', 'three')
        run2 = [e for e in rpcs() if e.get('rpc') in ('initialize', 'session/new', 'session/load', 'session/prompt')][len(run1):]
        manifest = json.loads((a.home / '.local/state/romacs/agents' / sid / 'manifest.json').read_text())

        # romacs#287: a message queued behind a turn (one waiting for an
        # approval) outlives a server restart, and goes after that turn.
        a.send(sid, 'ask pwd')
        until(lambda: a.state(sid) == 'waiting-approval', 30, 'kept: approval asked')
        a.eval(f'(romacs-agent-send-later {a.s(sid)} "say kept")')
        a.client('--stop=none')
        until(lambda: not Path(f'/proc/{a.pid}').exists(), 15, 'kept: server gone')
        a.restart()
        # Loaded by the restore, not by asking for it.
        until(lambda: a.eval(f'(and (romacs-agent-loaded {lisp_text(sid)}) t)') == 't', 15, 'kept: restored')
        until(lambda: a.state(sid) == 'waiting-approval', 30, 'kept: approval still asked')
        kept_queue = a.eval(f'(mapcar (quote car) (romacs-agent-queue {a.s(sid)}))')
        a.eval(f'(romacs-agent-respond {a.s(sid)} (car (hash-table-keys (romacs-agent-approvals {a.s(sid)}))) t)')
        # Its reply, a line of its own (its prompt reads "say kept").
        until(lambda: 'kept' in [l.strip() for l in a.chat(sid).split('permission allow', 1)[-1].splitlines()],
              30, 'kept: answered after the restart')
        a.idle(sid)

        # Its chat drawn again (the journal replayed into a copy): nothing
        # is written to the harness.
        written = len(rpcs())
        a.eval(f'(progn (kill-buffer (romacs-agent-log-chat {a.s(sid)})) (romacs-agent-show {a.s(sid)}) t)')
        time.sleep(1)
        redraw_writes = [e.get('rpc') for e in rpcs()[written:]]

        # Stopped, resumed, and the server restarted while that run's
        # `initialize' is unanswered: the last run's startup is not taken
        # for this one's; a message sent meanwhile waits for its readiness.
        a.eval(f'(romacs-agent-stop {a.s(sid)})')
        until(lambda: a.state(sid) in ('ended', 'detached'), 15, 'stopped again')
        held_gate = a.root / 'init-held'
        a.eval(f'(progn (setenv "FAKERPC_SLOW_INIT" {lisp(held_gate)}) t)')
        seen_pids = {e.get('pid') for e in rpcs()}
        a.eval(f'(romacs-agent-resume {a.s(sid)})')
        until(lambda: any(e.get('rpc') == 'initialize' and e.get('pid') not in seen_pids for e in rpcs()), 15, 'initialize read')
        a.client('--stop=none')
        until(lambda: not Path(f'/proc/{a.pid}').exists(), 15, 'server gone')
        a.restart()
        until(lambda: a.eval(f'(and {a.s(sid)} t)') == 't', 15, 'restored')
        # Counted before the message is sent: the fake answers within a
        # millisecond of its gate, before a count read after.
        before = done(sid)
        held_state = a.eval(f'(progn (romacs-agent-send {a.s(sid)} "say held") '
                            f'(list (romacs-agent-queue-length {a.s(sid)}) (romacs-agent--ready-p {a.s(sid)})))')
        held_gate.touch()
        a.until(sid, lambda: done(sid) > before, 30, 'held message answered')
        slow_pid = next(e['pid'] for e in rpcs() if e.get('rpc') == 'initialize' and e['pid'] not in seen_pids)
        slow_run = [(e.get('rpc'), e.get('session')) for e in rpcs() if e.get('pid') == slow_pid and 'rpc' in e]
        a.eval('(progn (setenv "FAKERPC_SLOW_INIT" nil) t)')

        # A new session's server restart in the middle of its startup.
        fresh_gate = a.root / 'init-fresh'
        a.eval(f'(progn (setenv "FAKERPC_SLOW_INIT" {lisp(fresh_gate)}) t)')
        seen_pids = {e.get('pid') for e in rpcs()}
        fresh = a.start('', 'fakerpc')
        until(lambda: any(e.get('rpc') == 'initialize' and e.get('pid') not in seen_pids for e in rpcs()), 15, 'fresh initialize read')
        a.client('--stop=none')
        until(lambda: not Path(f'/proc/{a.pid}').exists(), 15, 'server gone again')
        a.restart()
        until(lambda: a.eval(f'(and {a.s(fresh)} t)') == 't', 15, 'fresh restored')
        a.send(fresh, 'say fresh')
        fresh_gate.touch()
        until(lambda: done(fresh) > 0, 30, 'fresh answered')
        fresh_pid = next(e['pid'] for e in rpcs() if e.get('rpc') == 'initialize' and e['pid'] not in seen_pids)
        fresh_run = [e.get('rpc') for e in rpcs() if e.get('pid') == fresh_pid and 'rpc' in e]
        a.eval('(progn (setenv "FAKERPC_SLOW_INIT" nil) t)')

        # Its history: listed, viewed, imported; one id in two homes.
        items = parity_live.read_sexp(a.eval(
            "(progn (require (quote romacs-agent-history)) (romacs-agent-history-list) (mapcar (lambda (i) (mapconcat (function identity) (list (plist-get i :id) (plist-get i :provider) "
            "(plist-get i :title)) \"|\")) (seq-filter (lambda (i) (eq (plist-get i :harness) 'fakerpc)) (romacs-agent-history-items))))")) or []
        items = [i.split('|') for i in items]
        item = lambda ident, provider: (f"(seq-find (lambda (i) (and (equal (plist-get i :id) {lisp_text(ident)}) "
                                         f"(equal (plist-get i :provider) {lisp_text(provider)}))) (romacs-agent-history-items))")
        view = parity_live.read_sexp(a.eval(
            f'(with-current-buffer (save-window-excursion (romacs-agent-history-open {item("rpc-fixture", "fakerpc")})) '
            '(list buffer-read-only (buffer-substring-no-properties (point-min) (point-max))))'))
        imported = [a.eval(f'(romacs-agent-id (romacs-agent-import (quote fakerpc) "rpc-same" '
                           f'(plist-get {item("rpc-same", p)} :path) {lisp(a.work)} "same" {lisp_text(p)} {lisp(h)}))').strip('"')
                    for p, h in (('fakerpc', homes[0]), ('fakerpc2', homes[1]))]
        until(lambda: sum(1 for e in rpcs() if e.get('rpc') == 'session/load' and e.get('session') == 'rpc-same') >= 2,
              30, 'both imports loaded')
        loads = sorted(e.get('home') for e in rpcs() if e.get('rpc_started')
                       and e.get('pid') in {x['pid'] for x in rpcs() if x.get('rpc') == 'session/load' and x.get('session') == 'rpc-same'})
        turn(imported[1], 'say in b', 'in b')
        ids = [e['id'] for e in run1 + run2]
        methods = lambda run: [e['rpc'] for e in run]
        result = {'run1': methods(run1), 'run2': methods(run2), 'native': native, 'manifest_native': manifest.get('harnessSession'),
                  'held_state': held_state, 'slow_run': slow_run, 'fresh_run': fresh_run,
                  'redraw_writes': redraw_writes, 'items': items, 'view': view, 'imported': imported,
                  'loads': loads, 'ids': ids, 'kept_queue': kept_queue}
        result['ok'] = (methods(run1) == ['initialize', 'session/new', 'session/prompt', 'session/prompt', 'session/prompt']
                        and methods(run2) == ['initialize', 'session/load', 'session/prompt']
                        and run2[1].get('session') == native and native.startswith('rpc-')
                        and manifest.get('harnessSession') == native
                        and ids == sorted(ids) and len(set(ids)) == len(ids)
                        and redraw_writes == []
                        and [m for m, _ in slow_run] == ['initialize', 'session/load', 'session/prompt']
                        and slow_run[1][1] == native and slow_run[2][1] == native
                        and held_state == '(1 nil)'
                        and kept_queue == '("say kept")'
                        and fresh_run == ['initialize', 'session/new', 'session/prompt']
                        and sorted(i[1] for i in items if i[0] == 'rpc-same') == ['fakerpc', 'fakerpc2']
                        and ['rpc-fixture', 'fakerpc', 'say from the fixture'] in items
                        and view and view[0] == 't' and 'from the fixture' in view[1]
                        and len(set(imported)) == 2
                        and loads == sorted([str(homes[0]), str(homes[1])])
                        and 'in b' in a.chat(imported[1]))
        return result
    finally:
        a.close()


def logging(args, base):
    """A server whose environment names no usage log keeps its own session
    record, as the launcher keeps a session's: STATE/romacs/sessions/
    START-PID/ with usage.jsonl and session.json.  An error a real key
    causes is logged with the functions its signal went through (first of
    its kind), a command slow in its command loop has its slow record, as
    does one fast itself whose redisplay is slow (the host's time of it), a
    stop writes the record's end, and the unit's end (`--server-exited',
    as systemd runs it for this invocation) fills how it exited in."""
    a = Agents(args, base, 'lg', env_extra={'INVOCATION_ID': 'live-logging-1'})
    try:
        a.up()
        sessions = a.home / '.local/state/romacs/sessions'
        until(lambda: any(sessions.glob('*/session.json')), 20, 'the session record')
        directory = next(sessions.glob('*/session.json')).parent
        a.keyboard_ready()
        time.sleep(1.5)

        # A command that fails and one that is slow, on keys (M-: would
        # enter the debugger, as `eval-expression-debug-on-error' asks).
        a.eval('(progn (defun logging-live-fail () (interactive) (car 1)) '
               '(defun logging-live-slow () (interactive) (sleep-for 0.15)) '
               '(global-set-key (kbd "<f9>") (function logging-live-fail)) '
               '(global-set-key (kbd "<f8>") (function logging-live-slow)) '
               # Fast itself; the redisplay after it slow (its header
               # line's :eval spins 80 ms, once).
               '(defvar logging-live-spin 0) '
               '(defun logging-live-spin () (let ((end (+ (float-time) (/ logging-live-spin 1000.0)))) '
               '(setq logging-live-spin 0) (while (< (float-time) end))) "spun") '
               '(defun logging-live-paint () (interactive) (setq logging-live-spin 80) '
               '(setq header-line-format (list (list :eval (list (quote logging-live-spin)))))) '
               '(global-set-key (kbd "<f7>") (function logging-live-paint)) t)')
        for key in ('F9', 'F9', 'F8', 'F7'):
            a.keys('-k', key)
            time.sleep(1)
        a.eval('(progn (romacs-usage-log-flush) t)')
        lines = [json.loads(line) for line in (directory / 'usage.jsonl').read_text().splitlines()]
        errors = [l for l in lines if l.get('kind') == 'error' and l.get('command') == 'logging-live-fail']
        slow = [l for l in lines if l.get('kind') == 'slow' and l.get('command') == 'logging-live-slow']
        painted = [l for l in lines if l.get('kind') == 'slow' and l.get('command') == 'logging-live-paint']
        started = json.loads((directory / 'session.json').read_text())
        a.client('--stop=none')
        until(lambda: not Path(f'/proc/{a.pid}').exists(), 15, 'server gone')
        own_end = json.loads((directory / 'session.json').read_text())
        subprocess.run([args.romacs, '--server-exited', a.name], check=True, timeout=30,
                       env={**a.env, 'INVOCATION_ID': 'live-logging-1', 'SERVICE_RESULT': 'success',
                            'EXIT_CODE': 'exited', 'EXIT_STATUS': '0'})
        ended = json.loads((directory / 'session.json').read_text())
        result = {'directory': directory.name, 'errors': errors, 'slow': slow, 'painted': painted,
                  'started': {k: started.get(k) for k in ('pid', 'server', 'start', 'end')},
                  'ended': {k: ended.get(k) for k in ('end', 'seconds', 'status')}}
        # Named, so a failure says which.
        checks = {
            'two errors': len(errors) == 2,
            'first has a backtrace': bool(errors) and isinstance(errors[0].get('backtrace'), list)
                                     and 'logging-live-fail' in errors[0]['backtrace'],
            'second has none': len(errors) > 1 and 'backtrace' not in errors[1],
            'slow loop': bool(slow) and slow[0]['max'] >= 150 and slow[0]['ms'] >= 150,
            'slow redisplay': bool(painted) and painted[0]['ms'] < 50 and painted[0]['redisplay_ms'] >= 80
                              and painted[0]['max'] >= 80,
            'started record': started.get('server') == a.name and 'end' not in started,
            'own end written': isinstance(own_end.get('end'), (int, float)) and 'status' not in own_end,
            # The server's own end kept (serde_json reads a float to within
            # an ulp, not exactly, and writes it back so).
            'unit end filled': isinstance(ended.get('end'), (int, float)) and isinstance(own_end.get('end'), (int, float))
                               and abs(ended['end'] - own_end['end']) < 1e-3 and ended.get('status') == 0
                               and ended.get('service', {}).get('result') == 'success',
        }
        result['failed'] = [name for name, ok in checks.items() if not ok]
        if result['failed']:
            result['own_end_record'], result['ended_record'] = own_end, ended
        result['load'] = os.getloadavg()[0]
        result['ok'] = not result['failed']
        return result
    finally:
        a.close()


# The first 100 characters of DRAFT in the agents typing rig's run.py.
SUBMIT_DRAFT = ('Please compare the journal replay trace with the live run and summarize '
                'where the time went before the frame was submitted. ')[:100]

SUBMIT_PROBE = r"""
(progn
  (defvar s8-submit-calls nil)
  (defvar s8-submit-answers nil)
  (defvar s8-submit-release nil)
  (defvar s8-submit-clears 0)
  (defvar s8-submit-barrier 0)
  (defun s8-submit-deliver (file callback answer)
    (if (or (null file) (file-exists-p file))
        (funcall callback answer)
      (run-at-time 0.02 nil #'s8-submit-deliver file callback answer)))
  (defun s8-submit-record (original session intent callback)
    (push (list session (copy-tree intent)) s8-submit-calls)
    (let ((index (length s8-submit-calls)) (file s8-submit-release))
      (funcall original session intent
               (lambda (answer)
                 (push (list index (copy-tree answer)) s8-submit-answers)
                 (s8-submit-deliver file callback answer)))))
  (defun s8-submit-sending-face-p ()
    (if romacs-agent-log--floating
        (let ((hdr (buffer-local-value 'header-line-format (romacs-agent-log--draft-buffer))))
          (and (stringp hdr) (string-search "sending" hdr) t))
      (let ((start (save-excursion
                     (goto-char romacs-agent-log--input)
                     (let ((inhibit-field-text-motion t)) (line-beginning-position)))))
        (cl-loop for p from start to romacs-agent-log--input
                 thereis
                 (let ((face (get-char-property p 'face))
                       (prefix (get-char-property p 'line-prefix)))
                   (string-match-p "\\_<romacs-agent-compose-sending\\_>"
                                   (format "%S %S" face (and (stringp prefix)
                                                             (text-properties-at 0 prefix)))))))))
  (advice-add 'romacs-agent-submit :around #'s8-submit-record)
  (global-set-key [f8] (lambda () (interactive) (cl-incf s8-submit-barrier)))
  t)
"""


def submit_read(a, form):
    # Repeated ids and cached answers can share Lisp objects.  The probe
    # reader needs their values without the server printer's sharing labels.
    printed = a.eval(f'(let ((print-circle nil) (print-length nil) (print-level nil)) (prin1-to-string {form}))')
    return parity_live.read_sexp(parity_live.read_sexp(printed))


def submit_ret(a, barrier=False):
    if not barrier:
        a.keys('-k', 'Return')
        return
    before = submit_read(a, 's8-submit-barrier')
    a.keys('-k', 'Return', '-k', 'F8')
    until(lambda: submit_read(a, 's8-submit-barrier') > before, 10, 'keys after second RET ran')


def submit_answers(a):
    return submit_read(a, '(reverse s8-submit-answers)') or []


def submit_calls(a, sid):
    calls = submit_read(a, '(reverse s8-submit-calls)') or []
    assert all(session == sid for session, _ in calls), calls
    return [parity_live.plist(intent) for _, intent in calls]


def submit_draft(a, chat):
    return submit_read(a, f'(with-current-buffer {chat} (romacs-agent-log--draft-raw))')


def submit_chat(a, text):
    sid = a.start('say submit ready')
    a.idle(sid)
    chat = f'(romacs-agent-log-chat {a.s(sid)})'
    a.eval(f'(progn (romacs-agent-show {a.s(sid)}) (goto-char (point-max)) t)')
    a.keys(text)
    until(lambda: submit_draft(a, chat) == text, 10, 'submit fixture typed')
    return sid, chat


def submit_inputs(a, sid):
    return [r['in']['message']['content'] for r in a.journal(sid)
            if isinstance(r.get('in'), dict) and r['in'].get('type') == 'user']


def composer_submit_hold(a):
    sid, chat = submit_chat(a, SUBMIT_DRAFT)
    release = a.root / 'submit-release'
    a.eval(f'(setq s8-submit-release {lisp(release)})')
    a.eval(f'(with-current-buffer {chat} (add-hook (quote romacs-agent-log-draft-replaced-hook) '
           '(lambda () (cl-incf s8-submit-clears)) nil t) t)')
    try:
        submit_ret(a)
        until(lambda: submit_answers(a), 10, 'submit answer held behind release file')
        draft = submit_draft(a, chat)
        assert draft == SUBMIT_DRAFT, ('draft erased before answer', draft)
        assert submit_read(a, f'(with-current-buffer (with-current-buffer {chat} (romacs-agent-log--draft-buffer)) '
                           '(condition-case nil (progn (goto-char (point-max)) (insert "x") nil) '
                           '((buffer-read-only text-read-only) t)))'), 'pending draft was writable'
        assert submit_read(a, f'(with-current-buffer {chat} (s8-submit-sending-face-p))') is not None, 'sending face missing'
        submit_ret(a, barrier=True)
        intents = submit_calls(a, sid)
        assert len(intents) == 1, ('second RET called submit', intents)
        assert intents[0]['text'] == SUBMIT_DRAFT.strip(), intents
        assert submit_read(a, 's8-submit-clears') == 0, 'draft cleared while answer was held'
    finally:
        release.touch()
        a.eval('(setq s8-submit-release nil)')
    until(lambda: submit_draft(a, chat) == '', 10, 'accepted draft cleared')
    assert submit_read(a, 's8-submit-clears') == 1, 'draft did not clear exactly once'
    return {'intent': intents[0], 'answers': submit_answers(a), 'clears': 1}


def composer_submit_retry(a):
    sid, chat = submit_chat(a, f'say {UNICODE}')
    before = submit_inputs(a, sid)
    os.kill(a.harness_pid(sid), signal.SIGKILL)
    until(lambda: a.state(sid) == 'ended' and a.eval(f'(process-live-p (romacs-agent-connection {a.s(sid)}))') == 'nil',
          20, 'harness ended')
    mark = submit_read(a, '(with-current-buffer "*Messages*" (point-max))')
    submit_ret(a)
    first = until(lambda: submit_answers(a), 10, 'closed refusal')
    answer = parity_live.plist(first[0][1])
    assert (answer['status'], answer['reason']) == ('refused', 'closed'), answer
    assert submit_draft(a, chat) == f'say {UNICODE}', 'refused draft lost'
    shown = submit_read(a, f'(with-current-buffer "*Messages*" (buffer-substring-no-properties {mark} (point-max)))')
    assert answer['message'] and answer['message'] in shown, ('refusal message missing', answer)
    assert submit_inputs(a, sid) == before, 'refusal wrote a journal input'
    a.eval(f'(romacs-agent-resume {a.s(sid)})')
    a.idle(sid)
    submit_ret(a)
    until(lambda: len(submit_answers(a)) >= 2, 10, 'retry answered')
    intents = submit_calls(a, sid)
    assert len(intents) == 2 and intents[0]['draft-id'] and intents[0]['draft-id'] == intents[1]['draft-id'], intents
    answers = submit_answers(a)
    assert [parity_live.plist(answer)['status'] for _, answer in answers] == ['refused', 'accepted'], answers
    until(lambda: submit_draft(a, chat) == '', 10, 'retried draft cleared')
    expected = before + [f'say {UNICODE}']
    until(lambda: len(submit_inputs(a, sid)) >= len(expected), 10, 'retried input journaled')
    a.idle(sid)
    assert submit_inputs(a, sid) == expected, submit_inputs(a, sid)
    return {'intents': intents, 'answers': answers, 'inputs': expected[len(before):]}


def composer_submit_twice(a):
    sid = a.start('say submit ready')
    a.idle(sid)
    before = submit_inputs(a, sid)
    a.eval('(setq s8-submit-twice-intent (list :draft-id (romacs-agent--uuid) '
           ':kind (quote send) :text "say submit twice" :attachments nil))')
    form = f'(progn (romacs-agent-submit {lisp_text(sid)} s8-submit-twice-intent (function ignore)) t)'
    a.eval(form)
    until(lambda: submit_answers(a), 10, 'first direct submit answered')
    a.eval(form)
    until(lambda: any(index == 2 for index, _ in submit_answers(a)), 10, 'repeated id answered')
    expected = before + ['say submit twice']
    until(lambda: len(submit_inputs(a, sid)) >= len(expected), 10, 'direct input journaled')
    a.idle(sid)
    answers = submit_answers(a)
    assert [index for index, _ in answers] == [1, 2], ('callback counts', answers)
    assert answers[0][1] == answers[1][1], answers
    assert parity_live.plist(answers[0][1])['status'] == 'accepted', answers
    intents = submit_calls(a, sid)
    assert len(intents) == 2 and intents[0] == intents[1], intents
    assert submit_inputs(a, sid) == expected, submit_inputs(a, sid)
    return {'intents': intents, 'answers': answers, 'inputs': expected[len(before):]}


def composer_submit_steps(a, steps):
    phases = {'submit_hold': composer_submit_hold, 'submit_refuse_then_retry': composer_submit_retry,
              'submit_twice': composer_submit_twice}
    if a.eval("(fboundp 'romacs-agent-submit)") == 'nil':
        steps.update({name: {'skipped': 'romacs-agent-submit unavailable'} for name in phases})
        return True
    a.eval(f"(eval '{SUBMIT_PROBE} t)")
    for name, phase in phases.items():
        a.eval('(setq s8-submit-calls nil s8-submit-answers nil)')
        try:
            steps[name] = {'ok': True, **phase(a)}
        except (AssertionError, RuntimeError) as error:
            steps[name] = {'ok': False, 'error': repr(error)}
    return all(steps[name]['ok'] for name in phases)


def composer_real(args, base):
    """`composer' with a real Claude Code (--claude-model): costs money."""
    return composer(args, base, real=True)


def composer(args, base, real=False):
    """Real keys typed into a chat's composer in the GUI: before the first
    prompt, after the first turn (the buffer renamed by it), DEL at the
    composer, and after M-> and a recenter in a long wrapped transcript;
    each time the composer holds exactly what was typed and no command
    signalled."""
    a = Agents(args, base, f'cm{os.getpid()}')
    try:
        user_manager_reachable(a.runtime)
        a.up()
        if a.eval('(getenv "INVOCATION_ID")') != 'nil':
            a.unit = f'romacs-server-{a.name}'
        a.work.mkdir(parents=True, exist_ok=True)
        if real:
            a.providers([('claude', args.claude_config, args.claude_program or real_program('claude'),
                          ['--model', args.claude_model])])
        a.keyboard_ready()
        time.sleep(1.5)  # the readiness probe's C-g presses, all taken
        sid = a.start('')
        chat = f'(romacs-agent-log-chat {a.s(sid)})'
        a.eval(f'(progn (delete-other-windows) (romacs-agent-show {a.s(sid)}) t)')
        mark = a.eval('(with-current-buffer "*Messages*" (point-max))')

        def look():
            # The composer's text, point, the end marker, point-max, the
            # buffer's name, whether it is shown, the window's start, and
            # whether its text shows: any invisible character, its
            # properties, and its width as laid out in the window.
            return parity_live.read_sexp(a.eval(
                f'(with-current-buffer {chat} '
                '(let* ((text (romacs-agent-log--draft)) '
                '(name (buffer-name)) '
                '(draft (romacs-agent-log--draft-buffer)) '
                '(win (or (get-buffer-window draft t) (selected-window)))) '
                '(with-current-buffer draft '
                '(let ((end (marker-position romacs-agent-log--input))) '
                '(list text (point) end (point-max) name '
                '(eq (window-buffer (selected-window)) (current-buffer)) (window-start win) '
                '(cl-loop for p from end below (point-max) thereis (invisible-p p)) '
                '(and (< end (point-max)) (format "%S" (text-properties-at end))) '
                '(and (< end (point-max)) (car (window-text-pixel-size win end (point-max)))))))))'))

        def messages():
            return parity_live.read_sexp(a.eval(f'(with-current-buffer "*Messages*" '
                                                f'(buffer-substring-no-properties (min {mark} (point-max)) (point-max)))'))

        steps = {}

        def typed(name, text, expect=None):
            if text:
                a.keys(text)
            expect = text if expect is None else expect
            try:
                until(lambda: look()[0] == expect, 10, f'{name} typed')
            except RuntimeError:
                pass
            state = look()
            steps[name] = {'state': state, 'expect': expect}
            return state[0] == expect and not state[7] and state[8] in (None, 'nil') and (state[9] or 0) > 0

        def cleared(name):
            """Kill the composer's line, as a user would: C-a C-k."""
            a.keys('-M', 'ctrl', '-k', 'a', '-m', 'ctrl', '-M', 'ctrl', '-k', 'k', '-m', 'ctrl')
            try:
                until(lambda: look()[0] == '', 10, name)
            except RuntimeError:
                steps[name] = {'state': look(), 'expect': ''}
                # Cleared for the steps after, whatever the keys did.
                a.eval(f'(with-current-buffer {chat} (romacs-agent-log--edit-draft (lambda () (delete-region romacs-agent-log--input (point-max))) :replaced t))')
                return False
            return True

        def dismiss():
            if a.eval(f'(and (romacs-agent-composer-visible-p {chat}) t)') == 't':
                a.keys('-k', 'Escape')
                until(lambda: a.eval(f'(and (romacs-agent-composer-visible-p {chat}) t)') == 'nil',
                      10, 'composer dismissed')

        def turn(name):
            done = a.eval(f'(romacs-agent-done-seq {a.s(sid)})')
            a.keys('-k', 'Return')
            until(lambda: a.eval(f'(romacs-agent-done-seq {a.s(sid)})') != done, 120, f'{name} answered')
            a.idle(sid)

        good = [typed('before_first_prompt', 'say hello from Romacs')]
        turn('first')
        # A call is open while a turn runs: typing then, and after the turn
        # ends, shows.
        release = a.root / 'release-hold'
        a.send(sid, f'hold {release} romacs_eval {{"instance": "?"}}')
        # Held until released: the call's output is the transcript's last text.
        transcript = lambda: parity_live.read_sexp(a.eval(
            f'(with-current-buffer {chat} (buffer-substring-no-properties (point-min) romacs-agent-log--end))')) or ''
        last_call = lambda: (lambda tail: '⎿' in tail and '❯' not in tail)(
            re.split(r'^  (?=\S)', transcript(), flags=re.M)[-1])
        until(lambda: a.state(sid) == 'running' and last_call(), 15, 'tool output last')
        steps['output_last'] = a.eval(f'(with-current-buffer {chat} (format "%S" (text-properties-at (1- romacs-agent-log--input))))')
        good.append(typed('while_output_last', 'typed while'))
        good.append(last_call() and a.state(sid) == 'running')
        release.write_text('')
        a.idle(sid)
        good.append(typed('after_output_turn', ' and after', 'typed while and after'))
        good.append(cleared('composer cleared'))
        good.append(typed('after_first_turn', 'say again'))
        a.keys('-k', 'BackSpace', '-k', 'BackSpace')
        good.append(typed('after_del', 'x', 'say agax'))
        # The chat's keys and its actions menu, with real keys.
        ctrl = lambda key: ['-M', 'ctrl', '-k', key, '-m', 'ctrl']
        popup = lambda: a.eval('(and (boundp (quote keymap-popup--buffer)) (buffer-live-p keymap-popup--buffer) t)') == 't'
        good.append(cleared('composer cleared for keys'))
        a.keys('a'); a.keys(*ctrl('j')); a.keys('b')
        good.append(typed('newline', '', 'a\nb'))
        a.keys(*ctrl('c'), *ctrl('o'))
        try:
            until(popup, 10, 'the actions menu')
            steps['menu_opened'] = True
        except RuntimeError:
            steps['menu_opened'] = False
        a.keys('R')
        until(lambda: a.eval('(and (active-minibuffer-window) t)') == 't', 10, 'the rename prompt')
        a.keys(*ctrl('a'), *ctrl('k'))
        a.keys('menu title')
        a.keys('-k', 'Return')
        until(lambda: a.eval(f'(romacs-agent-title {a.s(sid)})') == '"menu title"', 10, 'renamed from the menu')
        steps['renamed'] = a.eval(f'(buffer-name (romacs-agent-log-chat {a.s(sid)}))')
        good.append(steps['menu_opened'] and 'menu title' in steps['renamed'])
        a.eval(f'(with-current-buffer {chat} (romacs-agent-log--edit-draft (lambda () (delete-region romacs-agent-log--input (point-max))) :replaced t :show (quote hide)))')
        # A message queued while a turn runs is sent when it ends.
        a.keys('slow 30'); a.keys('-k', 'Return')
        until(lambda: a.state(sid) in ('running', 'starting'), 10, 'the slow turn')
        a.keys('say queued one'); a.keys(*ctrl('c'), *ctrl('q'))
        # The keys reach the editor before it handles them: wait for the
        # queued draft to leave the composer, or a loaded host reads it first.
        until(lambda: look()[0] == '', 10, 'queued composer cleared')
        steps['queued_composer'] = look()[0]
        until(lambda: 'queued one' in a.chat(sid).split('❯ say queued one', 1)[-1] and '❯ say queued one' in a.chat(sid),
              40, 'the queued message sent after the turn')
        a.idle(sid)
        good.append(steps['queued_composer'] == '')
        # Interrupt and send: the turn ends, then the composer's text is sent.
        a.keys('slow 200'); a.keys('-k', 'Return')
        until(lambda: a.state(sid) in ('running', 'starting'), 10, 'the long turn')
        a.keys('say after interrupt'); a.keys(*ctrl('c'), *ctrl('k'))
        until(lambda: '❯ say after interrupt' in a.chat(sid), 30, 'sent after the interrupt')
        a.idle(sid)
        steps['interrupted_then_sent'] = 'after interrupt' in a.chat(sid).split('❯ say after interrupt', 1)[-1]
        good.append(steps['interrupted_then_sent'])
        # M-p / M-n walk the composer's history; ? in the transcript opens the
        # menu, C-g closes it; w copies the turn at point.
        a.keys('-M', 'alt', '-k', 'p', '-m', 'alt')
        good.append(typed('history_previous', '', 'say after interrupt'))
        good.append(cleared('composer cleared for transcript keys'))
        dismiss()
        a.keys('-M', 'alt', '<', '-m', 'alt')
        a.keys('?')
        try:
            until(popup, 10, 'the menu from the transcript')
            steps['menu_from_transcript'] = True
        except RuntimeError:
            steps['menu_from_transcript'] = False
        a.keys(*ctrl('g'))
        until(lambda: not popup(), 10, 'the menu closed')
        a.keys('w')

        def copied():
            steps['copied'] = parity_live.read_sexp(a.eval('(current-kill 0)'))[:40]
            return steps['copied'].startswith('❯ say hello from Romacs')
        try:
            until(copied, 10, 'the turn copied')
        except RuntimeError:
            pass
        good.append(steps['menu_from_transcript'] and (steps['copied'] or '').startswith('❯ say hello from Romacs'))
        a.keys('-M', 'alt', '>', '-m', 'alt')
        # The queue is the session's: sent though the chat buffer is gone, and
        # after a Codex turn an interrupt ended (no result).
        a.send(sid, 'slow 30')
        until(lambda: a.state(sid) in ('running', 'starting'), 10, 'a turn to queue behind')
        a.eval(f'(progn (romacs-agent-send-later {a.s(sid)} "say queued unseen") '
               f'(let ((kill-buffer-query-functions nil)) (kill-buffer (romacs-agent-log-chat {a.s(sid)}))) t)')
        until(lambda: 'queued unseen' in (a.results(sid) or [''])[-1], 40, 'the queued message sent with no chat')
        a.idle(sid)
        a.eval(f'(progn (save-window-excursion (romacs-agent-show {a.s(sid)})) '
               f'(delete-other-windows) (switch-to-buffer (romacs-agent-log-chat {a.s(sid)})) (goto-char (point-max)) t)')
        a.codex_instance()
        codex = a.start('slow 30', 'codex')
        # Interruptible once Codex has named the turn.
        until(lambda: a.eval(f'(plist-get (romacs-agent-driver-state {a.s(codex)}) :turn)') != 'nil', 15, 'a Codex turn')
        a.eval(f'(progn (romacs-agent-send-later {a.s(codex)} "say queued codex") (romacs-agent-interrupt {a.s(codex)}) t)')
        until(lambda: 'queued codex' in str(a.eval(f'(romacs-agent-reply {a.s(codex)})')), 40, 'the Codex queue after an interrupt')
        steps['queue_survives'] = True
        a.providers([('claude', '~/.claude')])
        # Non-ASCII typed with real keys, then sent: the harness gets it whole.
        good.append(cleared('composer cleared for unicode'))
        good.append(typed('unicode_typed', f'say {UNICODE}'))
        turn('unicode')
        steps['unicode_sent'] = UNICODE in a.chat(sid).rsplit(f'❯ say {UNICODE}', 1)[-1]
        good.append(steps['unicode_sent'])
        good.append(cleared('composer cleared for selection'))
        # With delete-selection-mode, a selection in the composer is
        # replaced by a typed key, as anywhere.
        a.keys('replace me')
        until(lambda: look()[0] == 'replace me', 10, 'selection text typed')
        a.keys('-M', 'ctrl', '-k', 'a', '-m', 'ctrl', '-M', 'ctrl', '-k', 'space', '-m', 'ctrl',
               '-M', 'ctrl', '-k', 'e', '-m', 'ctrl')
        a.eval('(progn (delete-selection-mode 1) t)')
        good.append(typed('selection_replaced', 'x', 'x'))
        # A region-using key (electric-pair's quote) wraps the selection, as
        # self-insert-command does.
        good.append(cleared('composer cleared for pairing'))
        a.keys('keep me')
        until(lambda: look()[0] == 'keep me', 10, 'pairing text typed')
        a.eval('(progn (electric-pair-mode 1) t)')
        a.keys('-M', 'ctrl', '-k', 'a', '-m', 'ctrl', '-M', 'ctrl', '-k', 'space', '-m', 'ctrl',
               '-M', 'ctrl', '-k', 'e', '-m', 'ctrl')
        good.append(typed('selection_wrapped', '"', '"keep me"'))
        a.eval('(progn (electric-pair-mode -1) (delete-selection-mode -1) t)')
        good.append(cleared('composer cleared for yank'))
        # Transcript text copied and yanked into the composer: plain text there.
        a.eval(f'(with-current-buffer {chat} (kill-new (buffer-substring (point-min) (+ (point-min) 5))) t)')
        yanked = parity_live.read_sexp(a.eval(f'(with-current-buffer {chat} (buffer-substring-no-properties (point-min) (+ (point-min) 5)))'))
        a.keys('-M', 'ctrl', '-k', 'y', '-m', 'ctrl')
        good.append(typed('yanked_transcript', '', yanked))
        steps['after_change_hook_kept'] = a.eval(f'(with-current-buffer {chat} (and (memq (function romacs-agent-log--composer-plain) after-change-functions) t))')
        good.append(steps['after_change_hook_kept'] == 't')
        good.append(cleared('composer killed'))
        # A long wrapped transcript: replies far wider than the window.
        words = ' '.join(f'word{i}' for i in range(120))
        for _ in range(1 if real else 4):
            a.send(sid, f'say {words}' if not real else f'Repeat these words exactly, nothing else: {words}')
            a.idle(sid, 120)
        a.keys('-M', 'alt', '>', '-m', 'alt')
        good.append(typed('after_end_of_buffer', 'third'))
        a.keys('-M', 'ctrl', '-k', 'l', '-m', 'ctrl')
        good.append(typed('after_recenter', ' fourth', 'third fourth'))
        a.eval(f'(progn (romacs-agent-show {a.s(sid)}) t)')
        good.append(typed('after_show_again', ' fifth', 'third fourth fifth'))
        # Point in the transcript (M-<, as a scroll leaves it): a key typed
        # there goes to the composer (SPC there scrolls); M-> from there
        # reaches it too.
        dismiss()
        a.keys('-M', 'alt', '<', '-m', 'alt')
        good.append(typed('typed_in_transcript', '+sixth', 'third fourth fifth+sixth'))
        dismiss()
        a.keys('-M', 'alt', '<', '-m', 'alt')
        a.keys('-M', 'alt', '>', '-m', 'alt')
        good.append(typed('after_top_then_end', ' seventh', 'third fourth fifth+sixth seventh'))
        good.append(cleared('composer killed again'))
        # A session started from the board with c: its chat opens with no
        # prompt (asked only its directory), and its composer takes keys.
        a.eval(f'(progn (delete-other-windows) (romacs-agents) (delete-other-windows) (cd {lisp(a.work)}) t)')
        before = set(parity_live.read_sexp(a.eval('(mapcar (function romacs-agent-id) (romacs-agent-sessions))')) or [])
        a.keys('c')
        until(lambda: a.eval('(and (minibufferp (window-buffer (minibuffer-window))) (active-minibuffer-window) t)') == 't',
              10, 'directory asked')
        a.keys('-k', 'Return')
        until(lambda: set(parity_live.read_sexp(a.eval('(mapcar (function romacs-agent-id) (romacs-agent-sessions))')) or []) - before,
              10, 'session started')
        sid = next(iter(set(parity_live.read_sexp(a.eval('(mapcar (function romacs-agent-id) (romacs-agent-sessions))'))) - before))
        chat = f'(romacs-agent-log-chat {a.s(sid)})'
        until(lambda: a.eval(f'(eq (window-buffer (selected-window)) {chat})') == 't', 10, 'home chat shown')
        good.append(typed('home_first_prompt', 'say hello from Romacs'))
        turn('home first')
        good.append(typed('home_session', 'say from home'))
        turn('home')
        good.append(typed('home_after_turn', 'more'))
        said = messages()
        result = {'steps': steps, 'messages': said[-1500:], 'title': look()[4]}
        result['failed'] = [i for i, check in enumerate(good) if not check]
        result['ok'] = all(good) and not any(word in said for word in ('unsupported', 'read-only', 'error', 'Error'))
        if not real:
            result['ok'] = composer_submit_steps(a, steps) and result['ok']
        return result
    finally:
        a.close()


def history_fixtures(claude_dir, codex_home, cwd):
    """A Claude Code transcript and a Codex rollout of a conversation in
    CWD, as the harnesses write them: an injected context before each first
    prompt, and Codex's long instructions before its own."""
    def lines(path, objects):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(''.join(json.dumps(o, separators=(',', ':')) + '\n' for o in objects))
    cid, tid = '11111111-2222-4333-8444-555555555555', '01a1a2ee-0000-7000-8000-000000000001'
    at = lambda s: f'2026-11-03T10:00:{s:02d}.000Z'
    user = lambda content, s, **extra: {'parentUuid': None, 'isSidechain': False, 'type': 'user', 'cwd': str(cwd),
                                        'message': {'role': 'user', 'content': content}, 'timestamp': at(s), **extra}
    said = lambda mid, block, s: {'isSidechain': False, 'type': 'assistant', 'timestamp': at(s),
                                  'message': {'model': 'claude-haiku-5-5', 'id': mid, 'type': 'message', 'role': 'assistant',
                                              'content': [block], 'usage': {'input_tokens': 10, 'cache_read_input_tokens': 2000}}}
    lines(claude_dir / 'projects' / str(cwd).replace('/', '-') / f'{cid}.jsonl', [
        {'type': 'queue-operation', 'operation': 'enqueue', 'timestamp': at(0), 'sessionId': cid},
        user('<command-name>/clear</command-name>', 0, isMeta=True),
        user('list the files here\nplease', 1, permissionMode='default'),
        said('msg_1', {'type': 'text', 'text': 'Sure, **listing** now.'}, 2),
        said('msg_1', {'type': 'tool_use', 'id': 'toolu_1', 'name': 'Bash', 'input': {'command': 'ls'}}, 3),
        user([{'type': 'tool_result', 'tool_use_id': 'toolu_1', 'content': 'a.txt\nb.txt'}], 4),
        said('msg_2', {'type': 'text', 'text': 'Two files: a.txt and b.txt.'}, 9)])
    item = lambda s, kind, payload: {'timestamp': at(s), 'type': kind, 'payload': payload}
    lines(codex_home / 'sessions/2026/11/03' / f'rollout-2026-11-03T10-00-00-{tid}.jsonl', [
        item(0, 'session_meta', {'id': tid, 'cwd': str(cwd), 'base_instructions': 'x' * 200000}),
        item(0, 'response_item', {'type': 'message', 'role': 'user',
                                  'content': [{'type': 'input_text', 'text': '# AGENTS.md instructions for here'}]}),
        item(0, 'turn_context', {'model': 'gpt-6-luna', 'cwd': str(cwd)}),
        item(1, 'event_msg', {'type': 'item_completed', 'thread_id': tid,
                              'item': {'type': 'UserMessage', 'content': [{'type': 'text', 'text': 'count the lines of a.txt'}]}}),
        item(1, 'response_item', {'type': 'reasoning', 'encrypted_content': 'zzz'}),
        item(2, 'response_item', {'type': 'function_call', 'name': 'exec_command', 'arguments': '{"cmd":"wc -l a.txt"}',
                                  'call_id': 'call_1'}),
        item(3, 'response_item', {'type': 'function_call_output', 'call_id': 'call_1', 'output': '3 a.txt'}),
        item(4, 'event_msg', {'type': 'token_count', 'info': {'last_token_usage': {'input_tokens': 4200},
                                                              'model_context_window': 272000}}),
        item(5, 'response_item', {'type': 'message', 'role': 'assistant',
                                  'content': [{'type': 'output_text', 'text': 'a.txt has 3 lines.'}]}),
        item(6, 'event_msg', {'type': 'task_complete'})])
    return cid, tid


def tree_state(*roots):
    return {str(p): (p.stat().st_size, p.stat().st_mtime_ns) for root in roots for p in sorted(root.rglob('*'))}


def history(args, base):
    """The harnesses' own sessions, as T3 Code imports them: a Claude Code
    transcript and a Codex rollout in private configuration directories are
    listed under their project, titled by the first typed prompt (injected
    context skipped, Codex's past a long head); opened read-only in the
    chat's look; resumed through the harness's own resume (claude --resume
    <id> in the instance's directory, codex's thread/resume), the
    transcript drawn before the session's own turns and no longer listed as
    history; after a restart both are sessions again.  Nothing is written
    under the configuration directories."""
    a = Agents(args, base, 'hi')
    try:
        a.up()
        claude_dir, codex_home = a.home / '.config/claude/acct', a.home / '.config/codex-acct'
        a.work.mkdir(parents=True, exist_ok=True)
        cid, tid = history_fixtures(claude_dir, codex_home, a.work)
        before = tree_state(claude_dir, codex_home)
        setting = [('claude', claude_dir), ('codex', codex_home, CODEX, [])]
        a.providers(setting)
        text = lambda form: parity_live.read_sexp(a.eval(form))
        board = lambda settled: text(f'(progn (save-window-excursion (romacs-agents)) (with-current-buffer "*romacs-agents*" '
                                     f'(setq romacs-agent-board--settled {settled}) (romacs-agent-board--redraw t) '
                                     '(buffer-substring-no-properties (point-min) (point-max))))')
        home = board('nil')
        project = board('t')
        item = lambda ident: (f'(seq-find (lambda (i) (equal (plist-get i :id) {lisp_text(ident)})) '
                              '(romacs-agent-history-items))')
        views = {}
        for ident in (cid, tid):
            views[ident] = text(f'(with-current-buffer (save-window-excursion (romacs-agent-history-open {item(ident)})) '
                                '(format "%s|%s|%s" (buffer-name) buffer-read-only '
                                '(buffer-substring-no-properties (point-min) (point-max))))')
        resumed = {}
        for ident, prompt in ((cid, 'say resumed one'), (tid, 'say resumed two')):
            sid = a.eval(f'(with-current-buffer (save-window-excursion (romacs-agent-history-resume {item(ident)})) '
                         '(romacs-agent-id romacs-agent-ui--session))').strip('"')
            a.idle(sid) if ident == tid else until(
                lambda: a.eval(f'(and (process-live-p (romacs-agent-connection {a.s(sid)})) t)') == 't', 15, 'resumed')
            a.send(sid, prompt)
            until(lambda: prompt.removeprefix('say ') in a.chat(sid), 30, f'{prompt} answered')
            a.idle(sid)
            resumed[ident] = sid
        claude_run = [e for e in a.logged() if e.get('started') == cid]
        codex_run = [e for e in a.codex_runs() if e.get('codex') == tid]
        chats = {ident: a.chat(sid) for ident, sid in resumed.items()}
        listed = text('(progn (romacs-agent-history-list) (mapcar (lambda (i) (plist-get i :id)) (romacs-agent-history-items)))') or []
        a.client('--stop=none')
        until(lambda: not Path(f'/proc/{a.pid}').exists(), 15, 'server gone')
        a.restart()
        a.providers(setting)
        again = text(f'(progn (require \'romacs-agent-history) (romacs-agent-history-list) '
                     f'(list (mapcar (lambda (i) (plist-get i :id)) (romacs-agent-history-items)) '
                     f'(plist-get (romacs-agent-imported {a.s(resumed[cid])}) :path) '
                     f'(romacs-agent-harness-session {a.s(resumed[tid])})))')
        chat_again = a.chat(resumed[cid])
        untouched = tree_state(claude_dir, codex_home) == before
        # Another server's import of a conversation already going on finds its
        # session (the harness has since appended to the transcript: the cut stays).
        transcript = next((claude_dir / 'projects').rglob(f'{cid}.jsonl'))
        cut = transcript.stat().st_size
        with open(transcript, 'a') as handle:
            handle.write('{"type":"user","message":{"role":"user","content":"later"}}\n')
        imported_again = text(f'(let ((s (romacs-agent-import \'claude {lisp_text(cid)} {lisp_text(str(transcript))} '
                              f'{lisp(a.work)} "x" "claude" {lisp_text(str(claude_dir))}))) '
                              f'(list (eq s {a.s(resumed[cid])}) (plist-get (romacs-agent-imported s) :size)))')
        # A stale history row of a stopped session resumes it.
        a.eval(f'(romacs-agent-stop {a.s(resumed[cid])})')
        until(lambda: a.state(resumed[cid]) in ('ended', 'detached'), 15, 'stopped')
        runs = len([e for e in a.logged() if e.get('started') == cid])
        a.eval(f'(save-window-excursion (romacs-agent-history-resume (list :id {lisp_text(cid)} :harness \'claude '
               f':path {lisp_text(str(transcript))} :cwd {lisp(a.work)} :title "x" :provider "claude" '
               f':config-dir {lisp_text(str(claude_dir))})))')
        until(lambda: len([e for e in a.logged() if e.get('started') == cid]) > runs, 15, 'stale row resumed')
        # A conversation another server is importing right now is refused.
        busy = '01a1a2ee-0000-7000-8000-0000000000ff'
        # Its directory, named by the conversation's identity.
        busy_dir = text(f'(romacs-agent--import-id \'codex {lisp_text(str(codex_home))} {lisp_text(busy)})')
        (a.home / '.local/state/romacs/agents' / busy_dir).mkdir()
        refused = text(f'(condition-case err (romacs-agent-import \'codex {lisp_text(busy)} {lisp_text(str(transcript))} {lisp(a.work)} '
                       f'"x" "codex" {lisp_text(str(codex_home))}) (user-error (cadr err)))')
        # Two conversations whose time-ordered ids share their first
        # characters run overlapping turns, each with its own supervisor.
        threads = ['01a1a2ee-0000-7000-8000-0000000000a1', '01a1a2ee-0000-7000-8000-0000000000a2']
        twins = []
        for twin in threads:
            rollout = codex_home / 'sessions/2026/11/03' / f'rollout-2026-11-03T10-00-01-{twin}.jsonl'
            rollout.write_text(json.dumps({'timestamp': '2026-11-03T10:00:01.000Z', 'type': 'session_meta',
                                           'payload': {'id': twin, 'cwd': str(a.work)}}) + '\n')
            twins.append(text(f'(romacs-agent-id (romacs-agent-import \'codex {lisp_text(twin)} {lisp_text(str(rollout))} '
                              f'{lisp(a.work)} "twin" "codex" {lisp_text(str(codex_home))}))'))
        sockets = text(f'(list (romacs-agent-host-socket {a.s(twins[0])}) (romacs-agent-host-socket {a.s(twins[1])}))')
        for twin in twins:
            a.send(twin, 'slow 2')
        for twin in twins:
            until(lambda: a.eval(f'(romacs-agent-done-seq {a.s(twin)})') != '0', 30, f'{twin} answered')
        twin_runs = sorted({e.get('codex') for e in a.codex_runs() if e.get('codex') in threads})
        twin_failed = text(f'(list (romacs-agent-failed {a.s(twins[0])}) (romacs-agent-failed {a.s(twins[1])}))')
        # Byte ranges: a line starting at BEG is whole; one cut at BEG (inside
        # a UTF-8 character) or at END is left out.
        ranges = a.work / 'ranges.jsonl'
        rows = ['{"type":"a"}\n', '{"type":"b","t":"é"}\n', '{"type":"c"}\n']
        ranges.write_bytes(''.join(rows).encode())
        b0, b1 = len(rows[0].encode()), len(rows[0].encode()) + len(rows[1].encode())
        read = lambda beg, end: text(f'(mapcar (lambda (o) (gethash "type" o)) (romacs-agent-transcript-read '
                                     f'{lisp_text(str(ranges))} {beg} {end} (lambda (&rest _) t)))') or []
        cuts = {'aligned': read(b0, b1 + len(rows[2])), 'in-char': read(b0 + 18, b1 + len(rows[2])),
                'partial-end': read(0, b1 + 3), 'whole': read(0, b1 + len(rows[2]))}
        order = lambda chat, first, then: first in chat and then in chat and chat.index(first) < chat.index(then)
        result = {
            'home': home, 'project': project, 'views': {k: v[:400] for k, v in views.items()},
            'claude_argv': claude_run[-1]['argv'] if claude_run else None,
            'claude_config_dir': claude_run[-1].get('config_dir') if claude_run else None,
            'codex_resumed': codex_run[-1]['resumed'] if codex_run else None,
            'chats': {k: v[:500] for k, v in chats.items()}, 'listed_after': listed, 'after_restart': again,
            'untouched': untouched, 'imported_again': imported_again, 'refused': refused, 'cuts': cuts,
            'twin_sockets': sockets, 'twin_runs': twin_runs, 'twin_failed': twin_failed}
        result['ok'] = bool(
            a.work.name in home and '◇ 2 transcripts' in home and '◇ list the files here' not in home
            and '◇ list the files here' in project and '◇ count the lines of a.txt' in project and 'AGENTS.md' not in project
            and project.index(a.work.name) < project.index('◇ list')
            and all(v.split('|')[1] == 't' for v in views.values())
            and views[cid].startswith('*history: list the files here*')
            and order(views[cid], '❯ list the files here', 'Two files') and '\n  $ ls' in views[cid]
            and order(views[tid], '❯ count the lines of a.txt', 'a.txt has 3 lines') and '\n  $ wc -l a.txt' in views[tid]
            and claude_run and claude_run[-1]['argv'][claude_run[-1]['argv'].index('--resume') + 1] == cid
            and claude_run[-1].get('config_dir') == str(claude_dir)
            and codex_run and codex_run[-1]['resumed'] and codex_run[-1]['codex'] == tid
            and order(chats[cid], '❯ list the files here', '❯ say resumed one')
            and order(chats[tid], '❯ count the lines of a.txt', '❯ say resumed two')
            and cid not in listed and tid not in listed
            and again[0] in (None, []) and again[1].endswith(f'{cid}.jsonl') and again[2] == tid
            and order(chat_again, '❯ list the files here', '❯ say resumed one')
            and imported_again == ['t', cut] and 'Another Romacs' in (refused or '')
            and cuts == {'aligned': ['b', 'c'], 'in-char': ['c'], 'partial-end': ['a', 'b'], 'whole': ['a', 'b', 'c']}
            and sockets[0] != sockets[1] and twin_runs == threads and twin_failed in (None, [None, None], [])
            and untouched)
        return result
    finally:
        a.close()


def real_program(name):
    """NAME's real executable on PATH, past version-manager shims and
    wrappers, which need the real HOME's configuration."""
    for directory in os.environ.get('PATH', '').split(':'):
        candidate = Path(directory) / name
        if (not any(part in directory for part in ('command-wrappers', '/shims'))
                and candidate.is_file() and os.access(candidate, os.X_OK)):
            return str(candidate.resolve())
    return name


def real(args, base):
    """A real Claude Code session (--claude-model, default haiku) in an
    isolated Romacs calls every Romacs MCP tool, each result checked, and
    has a real Codex child (--codex-model, default gpt-6-luna) review a
    tiny diff through romacs_delegate_task.  Costs money: not a default
    workflow.  The instances use the real configuration directories
    (--claude-config, --codex-home) for their logins."""
    a = Agents(args, base, 'rl')
    try:
        a.up()
        a.providers([('claude', args.claude_config, args.claude_program or real_program('claude'), ['--model', args.claude_model]),
                     ('codex', args.codex_home, args.codex_program or real_program('codex'), [])])
        tour_setup(a)
        target = {'provider': 'codex', 'model': args.codex_model, 'options': {'reasoningEffort': args.codex_effort}}
        steps = tour(a.work, {'task': REVIEW, 'target': target})
        plan = '\n'.join(f'{n}. {tool} {json.dumps(arguments)}' for n, (tool, arguments, _) in enumerate(steps, 1))
        sid = a.start('Using only the romacs MCP tools, make these calls in this order, each exactly once, '
                      'with exactly these arguments (fill a taskId from the delegate call\'s reply, a page from browser_open\'s); do not stop '
                      'at an error. Then reply DONE.\n' + plan)

        def allow():
            a.eval(f'(let ((s {a.s(sid)})) (dolist (id (hash-table-keys (romacs-agent-approvals s))) '
                   '(romacs-agent-respond s id t)) t)')
            return a.state(sid)
        until(lambda: allow() == 'idle', 900, 'the tour')
        uses, outputs = {}, {}
        for record in a.journal(sid):
            out = record.get('out') if isinstance(record.get('out'), dict) else {}
            content = (out.get('message') or {}).get('content')
            if out.get('type') == 'assistant' and isinstance(content, list):
                for block in content:
                    if block.get('type') == 'tool_use':
                        uses[block['id']] = block['name'].removeprefix('mcp__romacs__')
            if out.get('type') == 'user' and isinstance(content, list):
                for block in content:
                    if block.get('type') == 'tool_result':
                        text = block.get('content')
                        text = ''.join(c.get('text', '') for c in text) if isinstance(text, list) else str(text)
                        outputs.setdefault(uses.get(block['tool_use_id']), (text, block.get('is_error')))
        checked = {tool: tool in outputs and bool(outputs[tool][1]) == (tool in REFUSED_IN_TOUR) and check(outputs[tool][0])
                   for tool, _, check in steps}
        missing = sorted(set(offered(a)) - set(checked) - set(ELSEWHERE) - {t for t in offered(a) if t.startswith('gnosis_')}
                         - ({t for t in offered(a) if t.startswith('browser_')} if not browser_ready() else set()))
        cost = [r['out'].get('total_cost_usd') for r in a.journal(sid)
                if isinstance(r.get('out'), dict) and r['out'].get('type') == 'result']
        review = outputs.get('romacs_delegate_task', ('', None))[0]
        result = {'checked': checked, 'not_in_tour': missing, 'review': review[:600], 'claude_cost': cost,
                  'failed': {t: outputs.get(t, ('missing',))[0][:200] for t, ok in checked.items() if not ok}}
        result['ok'] = all(checked.values()) and not missing
        return result
    finally:
        a.close()


def chat_log(args, base):
    """The chat as its user sees it, with a real Claude Code (--claude-model,
    default haiku) on its own configuration: screenshots of a turn that
    thinks, runs a command, reads a file and starts a subagent, with C-p
    from the composer up through the transcript while it runs; a question
    the agent asks, waiting in sight; a plan in plan mode, asked of the user
    and answered by real keys.  Costs money: not a default workflow."""
    a = Agents(args, base, 'cl')
    try:
        a.up()
        a.providers([('claude', args.claude_config, args.claude_program or real_program('claude'), ['--model', args.claude_model]),
                     ('codex', args.codex_home, args.codex_program or real_program('codex'),
                      ['-c', f'model="{args.codex_model}"', '-c', f'model_reasoning_effort="{args.codex_effort}"'])])
        a.work.mkdir(parents=True, exist_ok=True)
        (a.work / 'notes.txt').write_text('hello\nworld\n')
        result, shots = {}, []

        def shot(name):
            a.eval('(progn (redisplay t) t)')
            time.sleep(.5)
            path = base / f'chat-log-{name}.png'
            subprocess.run([f'{args.tools}/grim', str(path)], env=a.env, check=True, timeout=30)
            shots.append(str(path))

        def pending(sid):
            return int(a.eval(f'(hash-table-count (romacs-agent-approvals {a.s(sid)}))'))

        def at_end():
            a.eval('(with-selected-window (selected-window) (set-buffer (window-buffer)) '
                   '(goto-char (point-max)) (recenter -1) t)')

        ctrl = lambda key: ['-M', 'ctrl', '-k', key, '-m', 'ctrl']
        sid = a.eval(f'(let ((session (romacs-agent-start {lisp(a.work)}))) (romacs-agent-show session) '
                     '(delete-other-windows) (romacs-agent-id session))').strip('"')
        a.keyboard_ready()

        # A turn of work: C-p climbs out of the composer while it runs.
        a.eval(f'(progn (romacs-agent-send {a.s(sid)} {lisp_text(TURN_PROMPT)}) t)')
        until(lambda: a.eval('(and (text-property-any (point-min) romacs-agent-log--end (quote romacs-agent-log-entry) (quote tool)) t)') == 't',
              patient(300), 'a tool call drawn')
        at_end()
        for _ in range(3):
            a.keys(*ctrl('p'))
            time.sleep(.1)
        result['moved_up'] = a.eval('(< (point) (marker-position romacs-agent-log--end))') == 't'
        result['still_running'] = a.state(sid) != 'idle'
        shot('moved-up')
        a.idle(sid, 600)
        at_end()
        shot('turn')

        # A question: in sight, answered by the user.
        a.eval(f'(progn (romacs-agent-send {a.s(sid)} {lisp_text(ASK_PROMPT)}) t)')
        a.until(sid, lambda: pending(sid) > 0, 300, 'a question asked')
        at_end()
        shot('question')
        result['question_asked'] = pending(sid) > 0
        if result['question_asked']:
            # Its own question's words, as the event carried them.
            a.eval(f'(let* ((s {a.s(sid)}) (id (car (hash-table-keys (romacs-agent-approvals s)))) '
                   '(question (car (car (romacs-agent--claude-questions (gethash "input" (gethash id (romacs-agent-approvals s)))))))) '
                   '(romacs-agent-respond s id (list :answers (list (cons question "Blue"))) nil (quote user)) t)')
        a.idle(sid, 300)

        # A plan, in plan mode: asked of the user, who proceeds by a key.
        a.eval(f'(progn (romacs-agent-set-plan {a.s(sid)} t) t)')
        a.eval(f'(progn (romacs-agent-send {a.s(sid)} {lisp_text(PLAN_PROMPT)}) t)')
        # The presented plan itself (its ExitPlanMode request), not any
        # request waiting.
        def plan_request():
            found = a.eval(f'(let ((s {a.s(sid)})) (seq-find (lambda (id) (let ((request (gethash id (romacs-agent-approvals s)))) '
                           '(and (hash-table-p request) (equal (gethash "tool_name" request) "ExitPlanMode")))) '
                           '(hash-table-keys (romacs-agent-approvals s))))')
            return None if found == 'nil' else found
        a.until(sid, lambda: plan_request() is not None, 300, 'a plan asked')
        plan_id = plan_request()
        at_end()
        shot('plan')
        result['plan_asked'] = plan_id is not None
        if result['plan_asked']:
            a.keys(*(ctrl('c') + ctrl('y')))
            a.until(sid, lambda: a.eval(f'(gethash {plan_id} (romacs-agent-approvals {a.s(sid)}))') == 'nil', 60, 'the plan answered')
            time.sleep(2)
            at_end()
            shot('plan-answered')
            # Its answer is the user's, said under the plan.
            chat_now = a.chat(sid)
            after = chat_now.split('presents its plan', 1)[1] if 'presents its plan' in chat_now else ''
            result['plan_answered_by_user'] = '✓ allowed by you' in after
        a.idle(sid, 300)
        text = a.chat(sid)

        # A Codex session: a command's output shows as it runs.
        codex = a.eval(f'(let ((session (romacs-agent-start {lisp(a.work)} nil nil "codex"))) (romacs-agent-show session) '
                       '(delete-other-windows) (romacs-agent-id session))').strip('"')
        a.eval(f'(progn (romacs-agent-send {a.s(codex)} {lisp_text(CODEX_PROMPT)}) t)')
        try:
            a.until(codex, lambda: a.eval(f'(with-current-buffer (romacs-agent-log-chat {a.s(codex)}) (and (text-property-any (point-min) romacs-agent-log--end (quote romacs-agent-log-entry) (quote tool)) t))') == 't',
                    300, 'a Codex command drawn')
            # Its output shows under its call while it runs, then whole once
            # it ends: the text from the command's row to the separator.
            def command_block():
                """The command's tool entry, its row and what is under it, to
                the next entry."""
                return parity_live.read_sexp(a.eval(
                    f'(with-current-buffer (romacs-agent-log-chat {a.s(codex)}) '
                    '(let ((pos (point-min)) (found nil)) '
                    '(while (setq pos (text-property-any pos romacs-agent-log--end (quote romacs-agent-log-entry) (quote tool))) '
                    '(when (string-match-p "seq 1 40" (buffer-substring-no-properties pos (save-excursion (goto-char pos) (line-end-position)))) '
                    '(setq found pos)) (setq pos (1+ pos))) '
                    '(if found (buffer-substring-no-properties found (or (next-single-property-change (1+ found) '
                    '(quote romacs-agent-log-entry) nil romacs-agent-log--end) romacs-agent-log--end)) "")))')) or ''
            a.until(codex, lambda: a.state(codex) == 'running'
                    and re.search(r'⋮ running.*\n\s+line \d+', command_block()) is not None,
                    120, 'Codex output while it runs')
            at_end()
            shot('codex-running')
            a.idle(codex, 300)
            at_end()
            shot('codex-done')
            # Ended well: its row alone, how many lines it gave (RET shows them).
            result['codex'] = (re.search(r'· 40 lines', command_block()) is not None
                               and '⎿' not in command_block())
        except RuntimeError as error:
            result['codex'] = repr(error)[:300]
        result.update({'shots': shots, 'denied_by_romacs': 'denied by Romacs' in text,
                       'shows': {word: word in text for word in ('seq 1', 'notes.txt', '∴', '⎿', 'allowed by you', '✻')}})
        result['ok'] = (result['moved_up'] and result['question_asked'] and result['plan_asked'] and result.get('plan_answered_by_user') and result['codex'] is True
                        and not result['denied_by_romacs'] and all(result['shows'].values()))
        return result
    finally:
        a.close()


UI_THEMES = ('omarchy-matte-black', 'catppuccin-latte', 'flatwhite', 'nord', 'leet', 'rum')


def ui_review(args, base):
    """Shots for a blind UI review of the chat (romacs-ui-review): a real
    Claude Code (--claude-model) session, the chat in each of UI_THEMES
    while a turn runs, while it waits on the user (a question), and at
    rest, plus a strip of frames of the working thread while it runs.
    Costs money: not a default workflow."""
    # The software rasterizer draws no animation unless asked to, as a GPU does.
    a = Agents(args, base, 'ur', env_extra={'ROMACS_LAYER_ANIMATION': '1'})
    try:
        a.up()
        a.providers([('claude', args.claude_config, args.claude_program or real_program('claude'), ['--model', args.claude_model])])
        a.work.mkdir(parents=True, exist_ok=True)
        (a.work / 'notes.txt').write_text('hello\nworld\n')
        shots = []

        def shot(name):
            a.eval('(progn (redisplay t) t)')
            time.sleep(.4)
            path = base / f'{name}.png'
            subprocess.run([f'{args.tools}/grim', str(path)], env=a.env, check=True, timeout=30)
            shots.append(str(path))
            return path

        def themed(state):
            for theme in UI_THEMES:
                a.eval(f'(progn (mapc (function disable-theme) custom-enabled-themes) (load-theme (quote {theme}) t) '
                       '(with-selected-window (selected-window) (set-buffer (window-buffer)) (goto-char (point-max)) (recenter -1)) t)')
                shot(f'{theme}-{state}')

        def pending(sid):
            return int(a.eval(f'(hash-table-count (romacs-agent-approvals {a.s(sid)}))'))

        sid = a.eval(f'(let ((session (romacs-agent-start {lisp(a.work)}))) (romacs-agent-show session) '
                     '(delete-other-windows) (romacs-agent-id session))').strip('"')
        a.keyboard_ready()
        a.eval(f'(progn (romacs-agent-send {a.s(sid)} {lisp_text(TURN_PROMPT)}) t)')
        a.idle(sid, 600)
        # Running: a command long enough for every theme's shot.
        a.eval(f'(progn (romacs-agent-send {a.s(sid)} {lisp_text(UI_RUN_PROMPT)}) t)')
        a.until(sid, lambda: a.eval(f'(with-current-buffer (romacs-agent-log-chat {a.s(sid)}) '
                                    '(and romacs-agent-log--current t))') == 't',
                300, 'a running command')
        for i in range(10):
            path = base / f'motion-{i:02d}.png'
            subprocess.run([f'{args.tools}/grim', str(path)], env=a.env, check=True, timeout=30)
            time.sleep(.12)
        themed('running')
        a.idle(sid, 300)
        # Waiting on the user.
        a.eval(f'(progn (romacs-agent-send {a.s(sid)} {lisp_text(ASK_PROMPT)}) t)')
        a.until(sid, lambda: pending(sid) > 0, 300, 'a question asked')
        # The question asked, with its Blue: anything else fails the capture.
        # Its id is kept, and that request alone is answered.
        asked = a.eval(f'(let* ((s {a.s(sid)}) (id (car (hash-table-keys (romacs-agent-approvals s)))) '
                       '(request (gethash id (romacs-agent-approvals s)))) '
                       '(and (equal (gethash "tool_name" request) "AskUserQuestion") '
                       '(member "Blue" (plist-get (cdr (car (romacs-agent--claude-questions (gethash "input" request)))) :options)) id))')
        if not asked.startswith('"'):
            raise RuntimeError(f'the agent asked something other than the colour question: {asked}')
        themed('waiting')
        answered = a.eval(f'(let* ((s {a.s(sid)}) (request (gethash {asked} (romacs-agent-approvals s)))) '
                          f'(when request (romacs-agent-respond s {asked} (list :answers (list (cons (car (car '
                          '(romacs-agent--claude-questions (gethash "input" request)))) "Blue"))) nil (quote user)) t))')
        if answered != 't':
            raise RuntimeError(f'the colour question {asked} was no longer pending')
        a.idle(sid, 300)
        themed('idle')
        return {'ok': True, 'shots': shots}
    finally:
        a.close()


def chat_menu(args, base):
    """The chat's actions menu by its real key, across UI_THEMES: titled
    by its session, its Workers the delegated sessions at work only (one
    waiting on the user first, one running; a failed and a finished one
    left to the board), its model and effort said."""
    a = Agents(args, base, 'cm')
    try:
        a.up()
        a.work.mkdir(parents=True, exist_ok=True)
        a.codex_instance()
        a.eval("(setq romacs-agent-approval-policy 'ask)")
        parent = a.start('say ready')
        a.idle(parent)

        def delegate(task, title, provider):
            a.send(parent, 'call romacs_delegate_task ' + json.dumps(
                {'task': task, 'title': title, 'target': {'provider': provider}, 'clientRequestId': title}))
            a.idle(parent, 60)
            return json.loads(a.called('romacs_delegate_task')['text'])['taskId']

        delegate('slow 300', 'long build', 'codex')
        # A title past what a menu row leaves: the popup cuts its end, the
        # state before it stays whole.
        delegate('slow 300', LONG_WORKER, 'codex')
        waiting = delegate('ask true', 'needs approval', 'claude')
        failed = delegate('fail', 'broken task', 'codex')
        a.until(failed, lambda: a.state(failed) == 'idle', 20, 'failed child ended')
        done = delegate('say fine', 'finished task', 'codex')
        a.until(done, lambda: a.state(done) == 'idle', 20, 'done child ended')
        a.idle(parent, 60)
        until(lambda: a.state(waiting) == 'waiting-approval', 20, 'child waiting')
        a.eval(f'(progn (romacs-agent-show {a.s(parent)}) (delete-other-windows) t)')
        a.keyboard_ready()

        def menu():
            return parity_live.read_sexp(a.eval(
                '(and (buffer-live-p keymap-popup--buffer) (with-current-buffer keymap-popup--buffer '
                '(buffer-substring-no-properties (point-min) (point-max))))')) or ''

        def well_formed(text):
            rows = text.splitlines()
            first = lambda word: next((i for i, row in enumerate(rows) if word in row), None)
            waiting, running = first('asks you · needs approval'), first('running · long build')
            return ('Agent · say ready' in text and 'Model: fake-model' in text and 'Effort: default' in text
                    and 'Plan mode: off' in text and 'broken task' not in text and 'finished task' not in text
                    and waiting is not None and running is not None and waiting < running
                    and 'running · ' + LONG_WORKER[:20] in text)

        shots, result = [], {'menus': {}}
        for theme in UI_THEMES:
            a.eval(f'(progn (mapc (function disable-theme) custom-enabled-themes) (load-theme (quote {theme}) t) t)')
            a.keys('-M', 'ctrl', '-k', 'c', '-k', 'o', '-m', 'ctrl')
            until(lambda: 'Workers' in menu(), 15, 'menu open')
            a.eval('(progn (redisplay t) t)')
            time.sleep(.5)
            result['menus'][theme] = menu()
            path = base / f'{theme}-menu.png'
            subprocess.run([f'{args.tools}/grim', str(path)], env=a.env, check=True, timeout=30)
            shots.append(str(path))
            a.keys('-M', 'ctrl', '-k', 'g', '-m', 'ctrl')
            until(lambda: not menu(), 15, 'menu closed')
        result['menu'] = result['menus'][UI_THEMES[0]]
        result['ok'] = all(well_formed(text) for text in result['menus'].values())
        result['shots'] = shots
        return result
    finally:
        a.close()


def history_view(args, base):
    """A harness transcript's read-only view (the agent board's history),
drawn as a chat's transcript, across UI_THEMES."""
    a = Agents(args, base, 'hv')
    try:
        a.up()
        a.work.mkdir(parents=True, exist_ok=True)
        lines = [
            {'type': 'user', 'message': {'role': 'user', 'content': 'list the files here, then say how many'}},
            {'type': 'assistant', 'message': {'id': 'm1', 'content': [
                {'type': 'text', 'text': 'Listing them.'},
                {'type': 'tool_use', 'id': 't1', 'name': 'Bash', 'input': {'command': 'ls', 'description': 'List files'}}]}},
            {'type': 'user', 'message': {'content': [{'type': 'tool_result', 'tool_use_id': 't1', 'content': 'a.txt\nb.txt\nnotes.md'}]}},
            {'type': 'assistant', 'message': {'id': 'm2', 'content': [
                {'type': 'text', 'text': 'There are **three** files: `a.txt`, `b.txt` and `notes.md`.'}]}},
        ]
        path = a.work / 'transcript.jsonl'
        # Spaced, as another writer leaves a transcript: read all the same.
        path.write_text(''.join(json.dumps(line) + '\n' for line in lines))
        a.eval(f'(progn (romacs-agent-history-open (list :path {lisp(path)} :title "list the files" :harness (quote claude) '
               f':provider "claude" :id "h1" :cwd {lisp(a.work)})) (delete-other-windows) t)')
        a.keyboard_ready()
        shots, texts = [], {}
        for theme in UI_THEMES:
            a.eval(f'(progn (mapc (function disable-theme) custom-enabled-themes) (load-theme (quote {theme}) t) t)')
            # Its frame drawn in this theme, the view the window shows.
            until(lambda: a.eval(f'(progn (redisplay t) (and (memq (quote {theme}) custom-enabled-themes) '
                                 '(derived-mode-p (quote romacs-agent-history-mode)) t))') == 't', 15, f'{theme} shown')
            texts[theme] = parity_live.read_sexp(a.eval('(with-current-buffer (window-buffer (selected-window)) '
                                                        '(buffer-substring-no-properties (point-min) (point-max)))'))
            # Painted: two shots alike, and unlike the theme before's.
            path_png = base / f'{theme}-history.png'
            last = None
            for _ in range(20):
                subprocess.run([f'{args.tools}/grim', str(path_png)], env=a.env, check=True, timeout=30)
                now = path_png.read_bytes()
                if now == last and (not shots or now != Path(shots[-1]).read_bytes()):
                    break
                last = now
                time.sleep(.3)
            else:
                raise RuntimeError(f'{theme}: the frame never settled in its theme')
            shots.append(str(path_png))
        text = texts[UI_THEMES[0]]
        return {'ok': all('list the files here' in t and 'three' in t and 'a.txt' in t for t in texts.values()),
                'text': text[:800], 'shots': shots}
    finally:
        a.close()


LONG_WORKER = 'review every caller of the display protocol and report what each one reads'
UI_RUN_PROMPT = 'Run this shell command and wait for it: for i in $(seq 1 60); do echo step $i; sleep 0.5; done. Then say done.'
CODEX_PROMPT = ('Think briefly, then run this shell command and wait for it: '
                'for i in $(seq 1 40); do echo line $i; sleep 0.25; done. Then say how many lines it printed.')
ASK_PROMPT = 'Use the AskUserQuestion tool to ask me "Which colour do you prefer?" with the options Red and Blue. Then say what I chose.'
TURN_PROMPT = ('Think briefly first. Then, one step at a time: run the shell command `seq 1 30` with Bash; '
               'read notes.txt; use a subagent (the Agent tool) to count the words in notes.txt. '
               'End with a two-line summary.')
PLAN_PROMPT = 'Plan how you would add the line "third" to notes.txt. Present the plan; do not edit anything.'


def board_keys(args, base):
    """The agent board by real keys (C-x C-a a, RET), a flat todo drawer:
    active sessions appear across all projects sorted by urgency/recency with
    delegated threads folded under their parent; Settled (M-RET) lists settled
    threads and transcripts; RET opens the selected thread or transcript in the
    underlying window and dismisses the drawer; on "◇ N more", every transcript
    is shown and the drawer stays; a thread gone since the board was drawn says
    so and redraws."""
    a = Agents(args, base, 'hk')
    try:
        a.up()
        claude_dir, codex_home = a.home / '.config/claude/acct', a.home / '.config/codex-acct'
        a.work.mkdir(parents=True, exist_ok=True)
        transcripts = a.root / 'transcripts'
        transcripts.mkdir()
        cid, tid = history_fixtures(claude_dir, codex_home, transcripts)
        claude_file = next((claude_dir / 'projects').rglob(f'{cid}.jsonl'))
        codex_file = next(codex_home.rglob(f'*{tid}.jsonl'))
        now = time.time()
        os.utime(claude_file, (now - 100, now - 100))
        os.utime(codex_file, (now - 50, now - 50))
        a.providers([('claude', claude_dir), ('codex', codex_home, CODEX, [])])
        sids = []
        for prompt in ('say one', 'say two', 'say three'):
            sid = a.start(prompt)
            until(lambda: a.eval(f'(romacs-agent-done-seq {a.s(sid)})') != '0', 30, f'{prompt} answered')
            a.idle(sid)
            sids.append(sid)
        # The third, delegated by the first, folds under it; of the two
        # threads left, the second was active last.
        a.eval(f'(progn (setf (romacs-agent-options {a.s(sids[2])}) '
               f'(plist-put (romacs-agent-options {a.s(sids[2])}) :parent {lisp_text(sids[0])})) '
               f'(romacs-agent--index {a.s(sids[2])}) t)')
        for sid, at in zip(sids, (now - 30, now - 20, now - 10)):
            a.eval(f'(progn (setf (romacs-agent-last-time {a.s(sid)}) {at}) t)')
        a.eval('(progn (setq romacs-agent-history-per-project 1) (delete-other-windows) t)')
        a.keyboard_ready()
        board = '(get-buffer-window "*romacs-agents*" t)'
        shown = lambda: a.eval(f'(and {board} (frame-visible-p (window-frame {board})) t)')
        # The session whose chat the selected window shows, if any.
        showing = lambda: parity_live.read_sexp(a.eval(
            '(with-current-buffer (window-buffer (selected-window)) '
            '(and (bound-and-true-p romacs-agent-ui--session) (romacs-agent-id romacs-agent-ui--session)))'))

        def open_board():
            a.keyboard_ready()
            a.keys('-M', 'ctrl', '-k', 'x', '-k', 'a', '-m', 'ctrl', '-k', 'a')
            until(lambda: shown() == 't', 15, 'board shown')
            def moved():
                before = a.log().count('"native_command":"romacs-list-next"')
                a.keys('-k', 'n')
                time.sleep(.3)
                return a.log().count('"native_command":"romacs-list-next"') > before
            until(moved, 30, 'keys reach the board')

        def ret_on(regexp):
            """Point to the board's line REGEXP matches; RET there."""
            a.eval(f'(with-selected-window {board} (goto-char (point-min)) '
                   f'(re-search-forward {lisp_text(regexp)}) (beginning-of-line) t)')
            a.keys('-k', 'Return')

        def settled(read, want, seconds=15):
            end = time.time() + seconds
            value = read()
            while value != want and time.time() < end:
                time.sleep(0.2)
                value = read()
            return value

        steps = {}
        open_board()

        def section(on):
            """The board in the Settled section when ON, else off it, by M-RET."""
            want = 't' if on else 'nil'
            if a.eval(f'(with-selected-window {board} (and romacs-agent-board--settled t))') != want:
                a.keys('-M', 'alt', '-k', 'Return', '-m', 'alt')
                until(lambda: a.eval(f'(with-selected-window {board} (and romacs-agent-board--settled t))') == want,
                      15, f'settled section {want}')

        # Transcripts count as settled: the Settled view lists them flat.
        section(True)
        until(lambda: a.eval(f'(with-selected-window {board} (save-excursion (goto-char (point-min)) '
                             '(and (re-search-forward "transcripts" nil t) t)))') == 't', 30, 'transcripts listed')
        ret_on('transcripts')
        steps['project_without_session'] = settled(lambda: parity_live.read_sexp(a.eval(
            '(with-current-buffer (window-buffer (selected-window)) '
            '(list buffer-read-only (plist-get (bound-and-true-p romacs-agent-history--item) :path)))')) + [shown()],
            ['t', str(codex_file), 'nil'])
        open_board()
        section(False)
        ret_on('say two')
        steps['project_with_session'] = settled(lambda: [showing(), shown()], [sids[1], 'nil'])
        steps['nested'] = parity_live.read_sexp(a.eval(
            f'(length (plist-get (seq-find (lambda (row) (equal (plist-get row :id) {lisp_text(sids[0])})) '
            '(romacs-agent-board-rows (romacs-agent-summary nil) nil '
            '(romacs-agent-board--view))) '
            ':children))'))
        open_board()
        section(True)
        ret_on('◇ +[0-9]+ more')
        steps['more'] = settled(lambda: [shown(), a.eval('(buffer-local-value (quote romacs-agent-board--all-history) (get-buffer "*romacs-agents*"))'),
                                         a.eval('(with-current-buffer "*romacs-agents*" (and (string-search " more  (" (buffer-string)) t))')],
                                ['t', 't', 'nil'])
        section(False)
        hooks = "'(romacs-agent-ui-changed-hook)"
        a.eval(f'(progn (dolist (hook {hooks}) (remove-hook hook (function romacs-agent-board--refresh))) t)')
        a.eval(f'(let ((id {lisp_text(sids[1])})) (delete-directory (romacs-agent-dir (romacs-agent-get id)) t) '
               '(remhash id romacs-agent--sessions) t)')
        ret_on('say two')
        steps['gone'] = settled(lambda: [shown(), parity_live.read_sexp(a.eval('(current-message)'))],
                                ['t', 'That thread is gone: the board is drawn again'])
        a.eval(f'(progn (dolist (hook {hooks}) (add-hook hook (function romacs-agent-board--refresh))) t)')
        ret_on('say one')
        steps['after_gone'] = settled(showing, sids[0])
        open_board()
        thread = lisp_text(sids[0])

        def thread_row():
            return a.eval(f'(with-selected-window {board} (and (romacs-list--find {thread}) t))')

        def settle_thread(want):
            a.eval(f'(with-selected-window {board} (goto-char (romacs-list--find {thread})) t)')
            a.keys('-k', 's')
            return settled(thread_row, want)

        steps['hidden_after_settle'] = settle_thread('nil')
        steps['shows_settled_count'] = a.eval(f'(with-selected-window {board} (goto-char (point-min)) '
                                             '(and (string-search "0 open" (buffer-substring-no-properties '
                                             '(line-beginning-position) (line-end-position))) t))')
        a.keys('-M', 'alt', '-k', 'Return', '-m', 'alt')
        steps['visible_in_settled'] = settled(thread_row, 't')
        steps['gone_from_settled_after_undo'] = settle_thread('nil')
        result = {'steps': steps, 'sessions': sids, 'codex_file': str(codex_file)}
        result['ok'] = (steps['project_without_session'] == ['t', str(codex_file), 'nil']
                        and steps['project_with_session'] == [sids[1], 'nil'] and steps['nested'] == 1
                        and steps['more'] == ['t', 't', 'nil']
                        and steps['gone'][0] == 't' and 'gone' in (steps['gone'][1] or '')
                        and steps['after_gone'] == sids[0]
                        and steps['hidden_after_settle'] == 'nil'
                        and steps['shows_settled_count'] == 't'
                        and steps['visible_in_settled'] == 't'
                        and steps['gone_from_settled_after_undo'] == 'nil')
        return result
    finally:
        a.close()


def start_picker(args, base):
    """Starting a session by real keys through the palette: C-u c on the
    home page, the directory of the project at point, a row found by typing
    (its instance's group, a model its harness reported),
    the effort, then the first message in the chat it opens.  The fake
    harnesses record what they were given.
    Each run's initialize answers its models, kept with only their rows;
    Codex's are asked of it as the palette opens (`model/list');
    with one enabled instance no palette is asked."""
    a = Agents(args, base, 'pk')
    try:
        a.up()
        a.work.mkdir(parents=True, exist_ok=True)
        # A repository's subdirectory: `c' there offers it, not the root.
        (a.root / 'repository/.git').mkdir(parents=True)
        other = a.root / 'repository/other'
        other.mkdir()
        a.codex_instance()
        kept = a.home / '.local/state/romacs/agents/models/claude.json'

        first = a.start('say one')
        until(lambda: kept.exists(), 30, 'models kept')
        a.idle(first)
        second = a.eval(f'(romacs-agent-id (romacs-agent-start {lisp(other)} "say two"))').strip('"')
        a.idle(second)
        result = {'asked': sum(1 for e in a.logged() if e.get('control') == 'initialize'),
                  'kept': kept.read_text()}
        kept_ok = 'claude-fake-1' in result['kept'] and 'someone@example.org' not in result['kept']

        a.eval('(progn (delete-other-windows) (romacs-agents) (delete-other-windows) t)')
        a.keyboard_ready()

        def prompt():
            return parity_live.read_sexp(a.eval(
                '(when (active-minibuffer-window) (with-current-buffer (window-buffer (active-minibuffer-window)) '
                '(substring-no-properties (minibuffer-prompt))))')) or ''

        def contents():
            return parity_live.read_sexp(a.eval(
                '(with-current-buffer (window-buffer (active-minibuffer-window)) (minibuffer-contents-no-properties))'))

        def asked(text):
            """Wait for the prompt TEXT; on its timeout, the prompt and input open then."""
            try:
                until(lambda: text in prompt(), 15, f'{text} asked')
            except RuntimeError as error:
                open_now = prompt()
                raise RuntimeError(f'{error}; prompt {open_now!r}, echo {a.eval("(current-message)")}; '
                                   f'{where()}') from None

        def on_project(path):
            a.eval('(progn (switch-to-buffer "*romacs-agents*") (delete-other-windows) (goto-char (point-min)) '
                   f'(re-search-forward {lisp_text(path.name)}) (goto-char (car (romacs-list-row-bounds))) t)')

        def where():
            """The selected window's buffer and mode, and the minibuffer's input
            and panel: what a wait that timed out found."""
            return a.eval(
                '(prin1-to-string (list (buffer-name (window-buffer (selected-window))) '
                '(with-current-buffer (window-buffer (selected-window)) major-mode) (minibuffer-depth) '
                '(and (active-minibuffer-window) (with-current-buffer (window-buffer (active-minibuffer-window)) '
                '(list (minibuffer-contents-no-properties) romacs-complete--input '
                '(length romacs-complete--candidates)))) last-command))')

        def narrowed(typed):
            """Wait until the panel's candidates are those of TYPED, all of it
            in the input: Return then takes the row it finds, whatever the load."""
            try:
                until(lambda: a.eval(
                    '(with-current-buffer (window-buffer (active-minibuffer-window)) '
                    f'(and (equal (minibuffer-contents-no-properties) {lisp_text(typed)}) '
                    '(equal (car-safe romacs-complete--input) (minibuffer-contents-no-properties)) '
                    'romacs-complete--candidates t))') == 't', 15, f'{typed} narrowed')
            except RuntimeError as error:
                raise RuntimeError(f'{error}; {where()}') from None

        def pick(project, typed, effort, text):
            """C-u c at PROJECT's section; the row TYPED finds, at EFFORT."""
            on_project(project)
            # One sequence: the prefix cannot be lost between two runs of wtype.
            a.keys('-M', 'ctrl', '-k', 'u', '-m', 'ctrl', 'c')
            asked('Project directory')
            directory = contents()
            a.keys('-k', 'Return')
            asked('Agent')
            a.keys(typed)
            narrowed(typed)
            a.keys('-k', 'Return')
            asked('Effort')
            a.keys(effort)
            narrowed(effort)
            a.keys('-k', 'Return')
            composed(text)
            a.keys('-k', 'Return')
            # Keys and evaluations come by separate ways: until the Return is
            # taken, an evaluation switching buffers could take it elsewhere.
            until(lambda: not holds(text), 15, f'{text} sent')
            return directory

        def chat_shown():
            """Whether the selected window shows a chat, its composer the place to type."""
            return a.eval('(with-current-buffer (window-buffer (selected-window)) '
                          '(and (derived-mode-p (quote romacs-agent-log-mode)) romacs-agent-log--input (not (active-minibuffer-window)) t))') == 't'

        def holds(text):
            """Whether the selected chat's composer ends with TEXT."""
            return a.eval('(with-current-buffer (window-buffer (selected-window)) (and romacs-agent-log--input (string-suffix-p '
                          + lisp_text(text) + ' (buffer-substring-no-properties romacs-agent-log--input (point-max)))))') == 't'

        def composed(text):
            """TEXT typed in the chat a start opened: its first message."""
            until(chat_shown, 15, 'chat opened')
            a.keys(text)
            until(lambda: holds(text), 15, f'{text} typed')

        # The palette, as drawn: Codex asked for its models as it opened.
        codex_kept = a.home / '.local/state/romacs/agents/models/codex.json'
        on_project(other)
        a.keys('c')
        asked('Project directory')
        a.keys('-k', 'Return')
        asked('Agent')
        until(codex_kept.exists, 30, 'codex models kept')
        rows = parity_live.read_sexp(a.eval(
            '(mapcar (function car) (romacs-agent--picker-rows))'))
        shot = base / 'start-picker.png'
        subprocess.run([f'{args.tools}/grim', str(shot)], env=a.env, check=True, timeout=30)
        result['screenshot'] = str(shot)
        a.keys('-M', 'ctrl', '-k', 'g', '-m', 'ctrl')
        until(lambda: not prompt(), 15, 'palette closed')

        result['directory'] = pick(other, 'son', 'high', 'say sonnet')
        until(lambda: any(e.get('argv') and '--model' in e['argv'] for e in a.logged()), 30, 'claude started')
        claude_argv = next(e['argv'] for e in a.logged() if e.get('argv') and '--model' in e['argv'])
        pick(other, 'cod luna', 'low', 'say luna')
        until(lambda: any(r['model'] == 'gpt-6-luna' for r in a.codex_runs()), 30, 'codex ran')
        codex_turn = next(r for r in a.codex_runs() if r['model'] == 'gpt-6-luna')
        result.update(claude_argv=claude_argv, codex_turn=[codex_turn['model'], codex_turn['effort']], rows=rows)

        # One enabled instance: from the directory straight to the prompt.
        a.eval('(progn (setq romacs-agent-providers (list (cons "claude" "~/.claude"))) t)')
        on_project(other)
        a.keys('c')
        asked('Project directory')
        a.keys('-k', 'Return')
        until(chat_shown, 15, 'chat opened')
        result['single'] = 'chat'

        after = lambda argv, flag: argv[argv.index(flag) + 1] if flag in argv else None
        # Each run initializes once (its hooks); the models it answers are
        # kept, the account left out.
        result['ok'] = (result['asked'] == 2 and kept_ok
                        and Path(result['directory'].rstrip('/')).name == other.name
                        and after(claude_argv, '--model') == 'claude-sonnet-5-5'
                        and after(claude_argv, '--effort') == 'high'
                        and result['codex_turn'] == ['gpt-6-luna', 'low']
                        and rows[0] == 'Claude Code · default' and 'Claude Code · Fake 1' in rows
                        and 'Codex · GPT-Fake-Sol' in rows and result['single'] == 'chat')
        return result
    finally:
        a.close()


def select(args, base):
    """A new model or effort in a running session.  Fake Claude: both control
    requests between turns, armed during one, messages held until each is
    confirmed, a refusal or silence restarting on `--resume' with the new
    words, clearing the effort restarting, a harness dying mid-turn resuming
    on the selection; Codex's next turn carrying it, once the running one
    ended.  A server restart replays the divider in place and finds an
    armed selection, which applies at the live turn end only."""
    a = Agents(args, base, 'sl')
    try:
        a.up()
        a.work.mkdir(parents=True, exist_ok=True)
        a.codex_instance()
        a.eval('(progn (setq romacs-agent-select-timeout 1) t)')
        result = {}

        def selected(sid, model, effort):
            models = 'nil' if model is None else lisp_text(model)
            efforts = 'nil' if effort is None else lisp_text(effort)
            return a.eval(f'(romacs-agent-select {a.s(sid)} {models} {efforts})')

        def options(sid):
            return parity_live.read_sexp(a.eval(
                f'(let ((o (romacs-agent-options {a.s(sid)}))) (list (plist-get o :model) (plist-get o :effort)))'))

        def settled(sid, seconds=20):
            until(lambda: a.eval(f'(romacs-agent-pending-selection {a.s(sid)})') == 'nil', seconds, 'selection settled')

        def controls(sid):
            return [r['in'] for r in a.journal(sid) if isinstance(r.get('in'), dict)
                    and r['in'].get('type') == 'control_request'
                    and r['in']['request']['subtype'] in ('set_model', 'apply_flag_settings')]

        def order(sid):
            """What was written to SID's harness, in order."""
            return [(r['in'].get('type'), r['in'].get('request', {}).get('subtype')) for r in a.journal(sid)
                    if isinstance(r.get('in'), dict) and r['in'].get('request', {}).get('subtype') != 'initialize']

        def starts(sid):
            return [e['argv'] for e in a.logged() if e.get('started') == sid]

        def after(argv, flag):
            return argv[argv.index(flag) + 1] if flag in argv else None

        # Idle: live, confirmed, and the next message on it.
        one = a.start('say one')
        a.idle(one)
        selected(one, 'claude-sonnet-5-5', 'low')
        settled(one)
        result['live'] = {'requests': [c['request']['subtype'] for c in controls(one)], 'options': options(one),
                          'busy': [e['busy'] for e in a.logged() if e.get('control') in ('set_model', 'apply_flag_settings')],
                          'starts': len(starts(one))}

        # Armed during a turn: nothing mid-turn, the message waits for both.
        # The turn is held until it has been looked at.
        gate = a.work / 'release-armed'
        a.send(one, f'wait {gate}')
        until(lambda: a.state(one) == 'running', 10, 'turn running')
        selected(one, 'claude-opus-5-5', 'high')
        a.send(one, 'say after')
        header = parity_live.read_sexp(a.eval(
            f'(with-current-buffer (romacs-agent-show {a.s(one)}) (substring-no-properties (format-mode-line header-line-format)))'))
        armed = a.eval(f'(and (romacs-agent-pending-selection {a.s(one)}) t)')
        gate.touch()
        a.until(one, lambda: 'after' in (a.results(one) or [''])[-1], 30, 'queued message answered')
        written = order(one)
        result['armed'] = {'header': header, 'armed': armed, 'written': written, 'options': options(one),
                           'busy': [e['busy'] for e in a.logged() if e.get('control') in ('set_model', 'apply_flag_settings')]}

        # The divider, again after a server restart, between the same turns.
        divider = '· claude-sonnet-5-5 · low → claude-opus-5-5 · high'
        before = a.chat(one)
        a.restart()
        until(lambda: a.eval(f'(and (romacs-agent-get {lisp_text(one)}) t)') == 't', 15, 'session restored')
        a.eval('(progn (setq romacs-agent-select-timeout 1) t)')
        a.codex_instance()
        replayed = a.chat(one)
        result['divider'] = {'before': before.count(divider), 'after': replayed.count(divider),
                             'in_place': replayed.find(divider) < replayed.find('after')}

        # A restart of the server while armed: applied at the live turn's end,
        # the turn held until the restored selection has been read.
        gate = a.work / 'release-restart'
        a.send(one, f'wait {gate}')
        until(lambda: a.state(one) == 'running', 10, 'turn running')
        selected(one, 'claude-haiku-5-5', 'high')
        a.restart()
        until(lambda: a.eval(f'(and (romacs-agent-get {lisp_text(one)}) t)') == 't', 15, 'session restored')
        a.eval('(progn (setq romacs-agent-select-timeout 1) t)')
        a.codex_instance()
        found = a.eval(f'(plist-get (romacs-agent-pending-selection {a.s(one)}) :model)')
        gate.touch()
        settled(one, 30)
        result['restart_armed'] = {'found': found, 'options': options(one),
                                   'busy': [e['busy'] for e in a.logged() if e.get('control') == 'set_model'][-1]}

        # Refused, and silent: a new harness on the selection.
        restarts = {}
        for how, model in (('error', 'claude-haiku-5-5'), ('silent', 'claude-sonnet-5-5')):
            a.eval(f'(progn (setenv "FAKE_SELECT" {lisp_text(how)}) t)')
            sid = a.start('say first')
            a.idle(sid)
            selected(sid, model, None)
            # Waits behind the selection, and goes to the new harness.
            a.send(sid, 'say again')
            settled(sid, 30)
            a.eval('(progn (setenv "FAKE_SELECT" nil) t)')
            a.until(sid, lambda: 'again' in (a.results(sid) or [''])[-1], 30, 'answered after restart')
            argv = starts(sid)[-1]
            restarts[how] = {'runs': len(starts(sid)), 'resume': after(argv, '--resume') == sid,
                             'model': after(argv, '--model')}
        result['restarts'] = restarts

        # Clearing the effort takes a new harness too.
        cleared = a.eval(f'(romacs-agent-id (romacs-agent-start {lisp(a.work)} "say first" nil nil (list :effort "high")))').strip('"')
        a.idle(cleared)
        selected(cleared, None, None)
        settled(cleared, 30)
        until(lambda: len(starts(cleared)) == 2, 15, 'restarted')
        result['cleared'] = {'requests': controls(cleared), 'first': after(starts(cleared)[0], '--effort'),
                             'second': after(starts(cleared)[-1], '--effort'),
                             'resume': after(starts(cleared)[-1], '--resume') == cleared}

        # A harness that dies mid-turn: its resume uses the selection.
        dying = a.start('say first')
        a.idle(dying)
        a.send(dying, 'slow 200')
        until(lambda: a.state(dying) == 'running', 10, 'turn running')
        selected(dying, 'claude-haiku-5-5', None)
        a.send(dying, 'say held')
        os.kill(a.harness_pid(dying), signal.SIGKILL)
        settled(dying, 30)
        until(lambda: a.state(dying) == 'ended', 15, 'ended')
        a.eval(f'(romacs-agent-resume {a.s(dying)})')
        until(lambda: len(starts(dying)) == 2, 15, 'resumed')
        result['died'] = {'options': options(dying), 'model': after(starts(dying)[-1], '--model')}

        # Codex: its next turn names them, once the running one ended.
        # Its turn under way, not starting (a selection made while it starts
        # rightly reaches the first turn), and held until the next message waits.
        gate = a.work / 'release-codex'
        run = a.start(f'wait {gate}', 'codex')
        until(lambda: a.state(run) == 'running', 15, 'run running')
        selected(run, 'gpt-6-luna', 'low')
        a.send(run, 'say next')
        gate.touch()
        until(lambda: any(r['model'] == 'gpt-6-luna' for r in a.codex_runs()), 30, 'second turn')
        runs = a.codex_runs()
        result['codex'] = {'first': runs[0]['model'] == 'gpt-6-luna', 'second': runs[-1]['model'] == 'gpt-6-luna',
                           'effort': runs[-1]['effort'] == 'low', 'turns': len(runs),
                           'one_process': len({r['pid'] for r in runs}) == 1}

        live, armed_r, div = result['live'], result['armed'], result['divider']
        result['ok'] = (live['requests'] == ['set_model', 'apply_flag_settings'] and live['starts'] == 1
                        and live['options'] == ['claude-sonnet-5-5', 'low'] and not any(live['busy'])
                        and armed_r['armed'] == 't' and '→ claude-opus-5-5 · high' in armed_r['header']
                        and not any(armed_r['busy']) and armed_r['options'] == ['claude-opus-5-5', 'high']
                        and armed_r['written'][-3:] == [('control_request', 'set_model'),
                                                        ('control_request', 'apply_flag_settings'), ('user', None)]
                        and div['before'] == 1 and div['after'] == 1 and div['in_place']
                        and result['restart_armed']['found'].strip('"') == 'claude-haiku-5-5'
                        and result['restart_armed']['options'] == ['claude-haiku-5-5', 'high']
                        and result['restart_armed']['busy'] is False
                        and restarts['error'] == {'runs': 2, 'resume': True, 'model': 'claude-haiku-5-5'}
                        and restarts['silent'] == {'runs': 2, 'resume': True, 'model': 'claude-sonnet-5-5'}
                        and result['cleared']['requests'] == [] and result['cleared']['first'] == 'high'
                        and result['cleared']['second'] is None and result['cleared']['resume']
                        and result['died']['model'] == 'claude-haiku-5-5'
                        and not result['codex']['first'] and result['codex']['second'] and result['codex']['effort']
                        and result['codex']['one_process'])
        return result
    finally:
        a.close()


def select_real(args, base):
    """`select' on the real harnesses: Claude Code (--claude-model) from
    effort low to medium between two turns, both control requests confirmed
    and the second turn answered; Codex (--codex-model) over two turns, the
    second's turn/start carrying the new effort.  Costs money: not a default workflow."""
    a = Agents(args, base, 'sr')
    try:
        a.up()
        a.work.mkdir(parents=True, exist_ok=True)
        claude = args.claude_program or real_program('claude')
        codex = args.codex_program or real_program('codex')
        a.providers([('claude', args.claude_config, claude, []), ('codex', args.codex_home, codex, [])])
        result = {}

        def turn(sid, text, expect):
            a.send(sid, text)
            until(lambda: expect in (a.eval(f'(romacs-agent-reply {a.s(sid)})') or ''), 180, f'{expect} answered')
            a.idle(sid, 60)

        def start(provider, model, effort, text, expect):
            sid = a.eval(f'(romacs-agent-id (romacs-agent-start {lisp(a.work)} {lisp_text(text)} nil {lisp_text(provider)} '
                         f'(list :model {lisp_text(model)} :effort {lisp_text(effort)})))').strip('"')
            until(lambda: expect in (a.eval(f'(romacs-agent-reply {a.s(sid)})') or ''), 180, f'{expect} answered')
            a.idle(sid, 60)
            return sid

        sid = start('claude', args.claude_model, 'low', 'Reply with only the word ALPHA.', 'ALPHA')
        a.eval(f'(romacs-agent-select {a.s(sid)} {lisp_text(args.claude_model)} "medium")')
        until(lambda: a.eval(f'(romacs-agent-pending-selection {a.s(sid)})') == 'nil', 30, 'selection confirmed')
        turn(sid, 'Reply with only the word BRAVO.', 'BRAVO')
        records = a.journal(sid)
        result['claude'] = {
            'written': [r['in']['request'] for r in records if isinstance(r.get('in'), dict)
                        and r['in'].get('request', {}).get('subtype') == 'apply_flag_settings'],
            'answers': [r['out']['response'].get('subtype') for r in records if isinstance(r.get('out'), dict)
                        and r['out'].get('type') == 'control_response'
                        and str(r['out']['response'].get('request_id', '')).startswith('romacs-select')],
            'runs': sum(1 for r in records if r.get('note', {}).get('type') == 'run') if records else 0,
            'models': [sorted(r['out'].get('modelUsage', {})) for r in records if isinstance(r.get('out'), dict)
                       and r['out'].get('type') == 'result'],
            'cost': [r['out'].get('total_cost_usd') for r in records if isinstance(r.get('out'), dict)
                     and r['out'].get('type') == 'result'][-1]}

        run = start('codex', args.codex_model, 'low', 'Reply with only the word CHARLIE.', 'CHARLIE')
        a.eval(f'(romacs-agent-select {a.s(run)} {lisp_text(args.codex_model)} "medium")')
        turn(run, 'Reply with only the word DELTA.', 'DELTA')
        result['codex'] = {'efforts': [r['in']['params'].get('effort') for r in a.journal(run)
                                       if isinstance(r.get('in'), dict) and r['in'].get('method') == 'turn/start']}
        c = result['claude']
        result['ok'] = (c['written'] == [{'subtype': 'apply_flag_settings', 'settings': {'effortLevel': 'medium'}}]
                        and c['answers'] == ['success'] and c['runs'] == 1
                        and result['codex']['efforts'] == ['low', 'medium'])
        return result
    finally:
        a.close()


def codex_listed(codex, home, env):
    """The models CODEX's own app-server answers `model/list' with, its
    CODEX_HOME HOME, each (id, label): what Romacs is to show."""
    lines = [{'id': 'initialize:1', 'method': 'initialize',
              'params': {'clientInfo': {'name': 'agent_live', 'version': '0'}, 'capabilities': {}}},
             {'method': 'initialized'}, {'id': 'model/list:2', 'method': 'model/list', 'params': {}}]
    process = subprocess.Popen([codex, 'app-server'], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                               stderr=subprocess.DEVNULL, env={**env, 'CODEX_HOME': str(home)}, text=True)
    try:
        process.stdin.write(''.join(json.dumps(line) + '\n' for line in lines))
        process.stdin.flush()
        for line in process.stdout:
            answer = json.loads(line)
            if answer.get('id') == 'model/list:2':
                return [(m['model'], m['displayName']) for m in answer['result']['data']]
        raise RuntimeError('codex app-server ended before model/list answered')
    finally:
        process.kill()
        process.wait()


def models_real(args, base):
    """The models each real harness (--claude-program, --codex-program) reports,
    in private configuration directories, nothing signed in, no turn taken:
    none known at first; a real Codex session's model menu (C-c o m) shows
    what is known and asks Codex in the background, and the open menu comes
    to list what Codex's own app-server answers `model/list'; opened again
    it lists the same, and the capabilities tool says the same.  `romacs-agent-refresh' asks Claude Code too.
    Free, but needs the real programs: not a default workflow."""
    a = Agents(args, base, 'mr')
    try:
        a.up()
        a.work.mkdir(parents=True, exist_ok=True)
        claude = args.claude_program or real_program('claude')
        codex = args.codex_program or real_program('codex')
        homes = {name: a.home / f'.config/{name}-models' for name in ('claude', 'codex')}
        for home in homes.values():
            home.mkdir(parents=True)
        # Codex answers late: the menu is surely open, showing nothing it
        # reports, before its answer comes.
        late = a.root / 'late-codex'
        late.write_text(f'#!/bin/sh\nsleep 3\nexec {shlex.quote(codex)} "$@"\n')
        late.chmod(0o755)
        a.providers([('claude', homes['claude'], claude, []), ('codex', homes['codex'], late, [])])
        kept = a.home / '.local/state/romacs/agents/models'

        def known(name):
            return parity_live.read_sexp(a.eval(
                f'(mapcar (function car) (romacs-agent--models (romacs-agent--configured {lisp_text(name)})))')) or []

        listed = codex_listed(codex, homes['codex'], a.env)
        result = {'before': known('codex'), 'listed': [m for m, _ in listed]}
        wanted = ['Codex · default'] + ['Codex · ' + label for _, label in listed]
        sid = a.eval(f'(romacs-agent-id (romacs-agent-start {lisp(a.work)} nil nil "codex"))').strip('"')
        a.idle(sid, 60)
        a.eval(f'(progn (romacs-agent-show {a.s(sid)}) (delete-other-windows) t)')
        a.keyboard_ready()

        def shown():
            """The rows the open menu's panel shows: the UI's own, not the table asked anew."""
            return parity_live.read_sexp(a.eval(
                '(when (active-minibuffer-window) (with-current-buffer (window-buffer (active-minibuffer-window)) '
                '(mapcar (function substring-no-properties) romacs-complete--candidates)))')) or []

        def menu(name):
            """The model menu by its keys, held open until its panel shows
            what Codex lists: the menu never opened again."""
            a.keys('-M', 'ctrl', '-k', 'c', '-k', 'o', '-m', 'ctrl')
            until(lambda: a.eval('(buffer-live-p keymap-popup--buffer)') == 't', 15, 'menu open')
            a.keys('m')
            first = until(shown, 15, 'models offered')
            minibuffer = a.eval('(prin1-to-string (window-buffer (active-minibuffer-window)))')
            until(lambda: shown() == wanted, 60, 'Codex\'s models shown in the open menu')
            a.eval('(progn (redisplay t) t)')
            time.sleep(.5)
            shot = base / f'models-{name}.png'
            subprocess.run([f'{args.tools}/grim', str(shot)], env=a.env, check=True, timeout=30)
            same = a.eval('(prin1-to-string (window-buffer (active-minibuffer-window)))') == minibuffer
            a.keys('-M', 'ctrl', '-k', 'g', '-m', 'ctrl')
            until(lambda: not shown(), 15, 'menu closed')
            return {'first': first, 'same_menu': same, 'screenshot': str(shot)}

        # Opened with nothing kept: its rows are computed before Codex is
        # asked, so the models it shows came to the open menu.
        result['cold'] = menu('cold')
        result['kept'] = known('codex')
        result['warm'] = menu('warm')
        capabilities = json.loads(parity_live.read_sexp(a.eval(
            '(decode-coding-string (json-serialize (romacs-agent-tools--capabilities (romacs-mcp--object))) (quote utf-8))')))
        result['capabilities'] = {p['providerInstanceId']: [m['id'] for m in p['models']]
                                  for p in capabilities['providers']}
        a.eval('(progn (romacs-agent-refresh) t)')
        until((kept / 'claude.json').exists, 60, 'claude models kept')
        result['claude'] = known('claude')
        result['ok'] = (result['before'] == [] and bool(result['listed'])
                        and result['cold']['first'] == ['Codex · default']
                        and result['cold']['same_menu'] and result['warm']['same_menu']
                        and result['kept'] == result['listed']
                        and result['capabilities']['codex'] == result['listed'] and bool(result['claude']))
        return result
    finally:
        a.close()


def history_real(args, base):
    """A real Claude Code conversation (--claude-model) and a real Codex one
    (--codex-model), each made outside Romacs in the real configuration
    directories, are listed on the home page, resumed through the harness's
    own resume, and asked what they were told before.  Costs money: not a
    default workflow.  Leaves the two conversations in those directories."""
    a = Agents(args, base, 'hr')
    try:
        a.up()
        a.work.mkdir(parents=True, exist_ok=True)
        claude = args.claude_program or real_program('claude')
        codex = args.codex_program or real_program('codex')
        env = {k: v for k, v in os.environ.items() if k not in ('CLAUDE_CONFIG_DIR', 'CODEX_HOME')}
        made = subprocess.run([claude, '-p', '--model', args.claude_model, '--output-format', 'json',
                               'Remember the word PAPAYA. Reply only OK.'],
                              cwd=a.work, env={**env, 'CLAUDE_CONFIG_DIR': args.claude_config},
                              capture_output=True, text=True, timeout=300, stdin=subprocess.DEVNULL)
        cid = json.loads(made.stdout)['session_id']
        made = subprocess.run([codex, 'exec', '--json', '--skip-git-repo-check', '-m', args.codex_model,
                               '-c', f'model_reasoning_effort="{args.codex_effort}"', 'Remember the word MANGO. Reply only OK.'],
                              cwd=a.work, env={**env, 'CODEX_HOME': args.codex_home},
                              capture_output=True, text=True, timeout=300, stdin=subprocess.DEVNULL)
        tid = next(json.loads(line)['thread_id'] for line in made.stdout.splitlines()
                   if line.startswith('{') and json.loads(line).get('type') == 'thread.started')
        a.providers([('claude', args.claude_config, claude, ['--model', args.claude_model]),
                     ('codex', args.codex_home, codex, ['-m', args.codex_model,
                                                        '-c', f'model_reasoning_effort="{args.codex_effort}"'])])
        home = parity_live.read_sexp(a.eval('(progn (save-window-excursion (romacs-agents)) (with-current-buffer "*romacs-agents*" '
                                            '(buffer-substring-no-properties (point-min) (point-max))))'))
        answers, ids = {}, {}
        for ident, word in ((cid, 'PAPAYA'), (tid, 'MANGO')):
            sid = a.eval(f'(with-current-buffer (save-window-excursion (romacs-agent-history-resume '
                         f'(seq-find (lambda (i) (equal (plist-get i :id) {lisp_text(ident)})) (romacs-agent-history-items)))) '
                         '(romacs-agent-id romacs-agent-ui--session))').strip('"')
            ids[ident] = sid
            if ident == cid:
                until(lambda: a.eval(f'(and (process-live-p (romacs-agent-connection {a.s(sid)})) t)') == 't', 60, 'resumed')
            a.send(sid, 'What word did I ask you to remember? Answer with the word only.')
            until(lambda: a.eval(f'(romacs-agent-done-seq {a.s(sid)})') != '0', 300, f'{word} answered')
            a.idle(sid, 60)
            answers[word] = a.eval(f'(romacs-agent-reply {a.s(sid)})')
        chats = {word: a.chat(ids[ident])[:600] for ident, word in ((cid, 'PAPAYA'), (tid, 'MANGO'))}
        cost = [r['out'].get('total_cost_usd') for r in a.journal(ids[cid])
                if isinstance(r.get('out'), dict) and r['out'].get('type') == 'result']
        result = {'claude_session': cid, 'codex_thread': tid, 'answers': answers, 'chats': chats, 'claude_cost': cost,
                  'listed': [line for line in home.splitlines() if 'Remember the word' in line]}
        result['ok'] = (len(result['listed']) == 2 and 'PAPAYA' in answers['PAPAYA'] and 'MANGO' in answers['MANGO']
                        and all(c.index('❯ Remember the word') < c.index('❯ What word') for c in chats.values()))
        return result
    finally:
        a.close()


def png(path, width, height, hue):
    """A PNG of WIDTH by HEIGHT at PATH, like a screenshot: a backdrop
    shaded by HUE (0-255) top to bottom, a light window with a title bar."""
    def chunk(kind, data):
        return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data) & 0xffffffff)
    left, top, right, bottom = width // 8, height // 6, width * 5 // 8, height * 3 // 5
    rows = []
    for y in range(height):
        shade = bytes((40 + y * 60 // height, hue // 2, hue))
        window = bytes((236, 239, 244)) if y > top + height // 20 else bytes((94, 129, 172))
        inside = top <= y < bottom
        rows.append(b'\0' + shade * left + (window if inside else shade) * (right - left) + shade * (width - right))
    path.write_bytes(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0))
                     + chunk(b'IDAT', zlib.compress(b''.join(rows), 6)) + chunk(b'IEND', b''))


def chat_images(args, base):
    """Images in the chat as links to their files (lisp/romacs/agents/chat/romacs-agent-log-images.el),
    by real keys: C-c C-a with a screenshot in the clipboard links the saved
    file, copying nothing; with an image of no file, saves it once in the
    screenshots directory; a link pasted in shows its image too.  The
    composer and the sent message show each image under the text, the
    harness gets the links as typed.  Shots across UI_THEMES."""
    a = Agents(args, base, 'ci')
    try:
        a.up()
        a.work.mkdir(parents=True, exist_ok=True)
        shots_dir = a.home / 'Pictures/Screenshots'
        shots_dir.mkdir(parents=True)
        shot = shots_dir / 'screenshot-2026-11-21_05-53-33-romacs.png'
        png(shot, 1280, 800, 200)
        loose = a.work / 'copied-from-a-browser.png'
        png(loose, 900, 600, 90)
        typed = a.work / 'typed.png'
        png(typed, 600, 900, 140)
        sid = a.start('say ready')
        a.idle(sid)
        a.eval(f'(progn (romacs-agent-show {a.s(sid)}) (delete-other-windows) t)')
        a.keyboard_ready()
        chat = '(window-buffer (selected-window))'

        def composer():
            return parity_live.read_sexp(a.eval(
                f'(with-current-buffer {chat} (buffer-substring-no-properties romacs-agent-log--input (point-max)))'))

        def drawn():
            """The composer's drawn links' files, and whether images show under it."""
            files, block = parity_live.read_sexp(a.eval(
                f'(with-current-buffer {chat} (list (cons 0 (mapcar (lambda (o) (overlay-get o (quote romacs-agent-log-image))) '
                '(car romacs-agent-log-images--composer))) (if (cdr romacs-agent-log-images--composer) 1 0)))'))
            return [files[1:], block == 1]

        def copy(path):
            with path.open('rb') as image:
                subprocess.run(['wl-copy', '--type', 'image/png'], stdin=image, env=a.env, check=True, timeout=15)

        def attach():
            a.keys('-M', 'ctrl', '-k', 'c', '-k', 'a', '-m', 'ctrl')

        def picture(name):
            a.eval('(progn (redisplay t) t)')
            time.sleep(.5)
            path = base / f'{name}.png'
            subprocess.run([f'{args.tools}/grim', str(path)], env=a.env, check=True, timeout=30)
            return str(path)

        result, shots = {}, []
        state = a.home / '.local/state/romacs/agents'
        a.keys('say look at ')
        copy(shot)
        attach()
        until(lambda: str(shot) in composer(), 20, 'the screenshot linked')
        a.keys(' what is wrong')
        until(lambda: composer().endswith('wrong'), 10, 'typed after the link')
        result['screenshot'] = composer()
        result['screenshot_drawn'] = drawn()
        result['screenshots_after'] = sorted(p.name for p in shots_dir.iterdir())
        shots.append(picture('composer-screenshot'))
        a.keys('-M', 'ctrl', '-k', 'c', '-k', 's', '-m', 'ctrl')
        a.idle(sid)
        transcript = lambda: parity_live.read_sexp(a.eval(
            f'(with-current-buffer {chat} (buffer-substring-no-properties (point-min) romacs-agent-log--end))'))
        until(lambda: transcript().count(f'[image]({shot})') == 2, 20, 'the reply echoes the link')
        result['echoed'] = transcript().count(f'[image]({shot}) what is wrong') == 2
        shots.append(picture('sent-screenshot'))
        copy(loose)
        attach()
        until(lambda: 'Screenshots/clipboard-' in composer(), 20, 'the loose image saved and linked')
        saved = [p for p in shots_dir.iterdir() if p.name.startswith('clipboard-')]
        result['loose'] = composer()
        result['loose_saved'] = len(saved) == 1 and saved[0].read_bytes() == loose.read_bytes()
        a.keys(' and ')
        subprocess.run(['wl-copy', f'[image]({typed})'], env=a.env, check=True, timeout=15)
        a.keys('-M', 'ctrl', '-k', 'y', '-m', 'ctrl')
        try:
            until(lambda: len(drawn()[0]) == 2, 10, 'the pasted link drawn')
        except RuntimeError as error:
            raise RuntimeError(f'{error}: {composer()!r} {drawn()!r}') from None
        result['typed_drawn'] = drawn()
        result['session_copies'] = sorted(str(p) for p in state.glob('*/attachments/*')) if state.exists() else []
        for theme in UI_THEMES:
            a.eval(f'(progn (mapc (function disable-theme) custom-enabled-themes) (load-theme (quote {theme}) t) t)')
            shots.append(picture(f'{theme}-composer'))
        result['shots'] = shots
        result['ok'] = (result['screenshot'] == f'say look at [image]({shot}) what is wrong'
                        and result['screenshot_drawn'] == [[str(shot)], True]
                        and result['screenshots_after'] == [shot.name]
                        and result['echoed'] and result['loose_saved']
                        and result['typed_drawn'] == [[str(saved[0]), str(typed)], True]
                        and not result['session_copies'])
        return result
    finally:
        a.close()


WORKFLOWS = {'gone_cwd': gone_cwd, 'limit_move': limit_move, 'one_answer': one_answer, 'chat_images': chat_images, 'chat_menu': chat_menu, 'history_view': history_view, 'host': host, 'sockets': sockets, 'reap': reap, 'deadline': deadline, 'providers': providers, 'session': session, 'survive': survive, 'outcome': outcome, 'budget': budget, 'unit': unit, 'probe': probe,
             'tools': tools, 'delegate': delegate, 'real': real, 'restart': restart, 'restart-unit': restart_unit, 'restart-race': restart_race, 'restart-rollback': restart_rollback, 'restart-hang': restart_hang, 'renew': renew,
             'gnosis': gnosis, 'history': history, 'history-real': history_real, 'composer': composer,
             'composer-real': composer_real, 'launcher': launcher, 'unicode': unicode,
             'environment': environment, 'logging': logging, 'board_keys': board_keys, 'start_picker': start_picker, 'chat_log': chat_log, 'ui_review': ui_review, 'select': select, 'select-real': select_real, 'models-real': models_real, 'rpc': rpc,
             'instances': instances, 'mcp_tour': mcp_tour}


def main():
    parser = argparse.ArgumentParser()
    # --binary: the name romacs-check gives every live harness its binary by.
    parser.add_argument('--romacs', '--binary', dest='romacs', required=True)
    parser.add_argument('--output', required=True)
    parser.add_argument('--tools', default=parity_live.TOOLS)
    parser.add_argument('--emacsclient', default='emacsclient')
    parser.add_argument('--workflow', action='append', choices=sorted(WORKFLOWS))
    parser.add_argument('--limit-case', action='append', choices=LIMIT_CASES,
                        help='run only the selected limit_move cases')
    # The real-harness workflow's models: cheap by default; real reviews use Sol, high.
    parser.add_argument('--claude-model', default='haiku')
    parser.add_argument('--codex-model', default='gpt-6-luna')
    parser.add_argument('--codex-effort', default='low')
    parser.add_argument('--claude-config', default=os.environ.get('CLAUDE_CONFIG_DIR') or os.path.expanduser('~/.claude'))
    parser.add_argument('--codex-home', default=os.environ.get('CODEX_HOME') or os.path.expanduser('~/.codex'))
    parser.add_argument('--claude-program')
    parser.add_argument('--codex-program')
    args = parser.parse_args()
    out = Path(args.output)
    out.mkdir(parents=True, exist_ok=False)
    results = {}
    for name in args.workflow or ['host', 'sockets', 'reap', 'session', 'composer', 'providers', 'tools', 'delegate', 'restart', 'gnosis', 'history', 'launcher', 'unicode', 'environment', 'logging', 'board_keys', 'rpc', 'instances', 'mcp_tour', 'survive',
                                  'outcome', 'budget', 'deadline', 'probe', 'select', 'renew']:
        try:
            results[name] = WORKFLOWS[name](args, out)
        except Exception as error:  # a workflow's failure is its result
            results[name] = {'ok': False, 'error': repr(error)}
        # No process a workflow started outlives it: one left fails it.
        try:
            outlived = end_marked(str(out.resolve()))
        except RuntimeError as error:
            outlived = repr(error)
        if outlived:
            results[name] = {**results[name], 'ok': False, 'outlived': outlived}
        print(name, json.dumps(results[name]), flush=True)
    (out / 'summary.json').write_text(json.dumps(results, indent=2))
    ok = all(r.get('ok') is not False for r in results.values())
    # What romacs-check reads of a live harness.
    (out / 'report.json').write_text(json.dumps({'status': 'PASS' if ok else 'FAIL',
                                                 'failed': [n for n, r in results.items() if r.get('ok') is False]}))
    return 0 if ok else 1


if __name__ == '__main__':
    sys.exit(main())
