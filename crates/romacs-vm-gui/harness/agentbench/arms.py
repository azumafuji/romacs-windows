"""The arms: each a browser MCP server an agent drives, with its browser
automation tools alone, a 1280x800 viewport, and a fresh, isolated browser
profile per session.

  romacs           a private Romacs (its own HOME, runtime directory,
                   server socket and headless labwc), its browser_* tools;
                   a new browser profile before each session, the browser
                   ended after it
  playwright       @playwright/mcp, --headless --isolated, system Chromium
  chrome-devtools  chrome-devtools-mcp, --headless --isolated, system
                   Chromium, its memory, performance, network and
                   emulation categories off, usage statistics and CrUX
                   lookups off

NOT_AUTOMATION names the inspection and emulation tools left in the
servers' default sets; no arm offers them.  Every MCP server a session
starts runs with HOME, XDG and TMPDIR under the session's directory and
no D-Bus (`session_env').  The npm packages are installed, pinned, under
NPM_DIR (outside the repository) on first use.
"""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import types

HARNESS = Path(__file__).resolve().parent.parent
if str(HARNESS) not in sys.path:
    sys.path.insert(0, str(HARNESS))

import agent_live  # noqa: E402
import parity_live  # noqa: E402
from romacs_mcp_client import RomacsMcp  # noqa: E402

import transcript  # noqa: E402

NPM_DIR = Path(os.environ.get('ROMACS_AGENTBENCH_NPM', '~/.cache/romacs-agentbench/npm')).expanduser()
CHROMIUM = '/usr/bin/chromium'
VIEWPORT = (1280, 800)
PLAYWRIGHT = ('@playwright/mcp', '0.0.86', 'playwright-mcp')
DEVTOOLS = ('chrome-devtools-mcp', '1.15.0', 'chrome-devtools-mcp')
NOT_AUTOMATION = frozenset({
    'browser_console_messages', 'browser_network_request', 'browser_network_requests', 'browser_emulate_media',
    'browser_resize', 'get_console_message', 'list_console_messages', 'get_css_styles', 'lighthouse_audit',
    'screencast_start', 'screencast_stop', 'set_logpoints'})
MARKER = 'AGENTBENCH_SESSION'
# Where sessions and start-time probes run: short, as Chromium's socket
# paths under TMPDIR must fit 108 bytes.
# The longest TMPDIR Romacs gives its browser helper (browser_start.rs).
TMPDIR_MAX = 62
SESSIONS = Path(os.environ.get('ROMACS_AGENTBENCH_SESSIONS', '~/.cache/romacs-agentbench/s')).expanduser()
VIEWPORT_JS = '() => [innerWidth, innerHeight]'


def git(directory, *args):
    return subprocess.run(['git', '-C', str(directory), *args], capture_output=True, text=True).stdout.strip()


def session_env(directory, marker):
    """The environment of an MCP server in session DIRECTORY: its own HOME,
    XDG and TMPDIR there, no display and no D-Bus, and MARKER, by which
    every process it starts is found and ended."""
    home = Path(directory) / 'home'
    return {'HOME': str(home), 'XDG_CONFIG_HOME': str(home / '.config'), 'XDG_CACHE_HOME': str(home / '.cache'),
            'XDG_DATA_HOME': str(home / '.local/share'), 'XDG_STATE_HOME': str(home / '.local/state'),
            'TMPDIR': str(directory), 'DBUS_SESSION_BUS_ADDRESS': 'unix:path=/nonexistent', 'DISPLAY': '',
            'WAYLAND_DISPLAY': '', MARKER: marker}


def headless_env():
    """This environment without a display: a browser that tried to show
    itself fails instead of reaching the user's."""
    return {k: v for k, v in os.environ.items() if k not in ('DISPLAY', 'WAYLAND_DISPLAY')}


def listing(argv, env):
    """(tool definitions, server instructions) of the MCP server ARGV."""
    with RomacsMcp([str(a) for a in argv], env=env) as client:
        _, reply = client.request('tools/list', {})
        return reply['result']['tools'], client.server.get('instructions') or ''


def pair(text):
    numbers = re.search(r'\[\s*(\d+)\s*,\s*(\d+)\s*\]', text)
    return [int(numbers[1]), int(numbers[2])] if numbers else text[:200]


class Arm:
    """One MCP server.  `start' readies it, `session(dir, marker)' gives one
    session's MCP config, `reset' runs before a session and `end' after."""
    name = server = None

    def __init__(self):
        self.definitions, self.instructions, self.version, self.viewport = [], '', {}, None

    @property
    def tools(self):
        return sorted(d['name'] for d in self.definitions)

    def exposed(self):
        return [t for t in self.tools if t not in NOT_AUTOMATION]

    def allowed(self):
        return [f'mcp__{self.server}__{t}' for t in self.exposed()]

    def denied(self):
        """Every other tool the server lists: absent from the session's
        context, not merely refused."""
        return [f'mcp__{self.server}__{t}' for t in self.tools if t not in self.exposed()]

    def offered_problem(self, offered):
        """Why the tools a session saw (its init event) are not this arm's
        exposed ones, or None."""
        if offered is None:
            return 'no init event'
        wanted = {f'mcp__{self.server}__{t}' for t in self.exposed()} | {transcript.ANSWER_TOOL}
        extra, missing = sorted(set(offered) - wanted), sorted(wanted - set(offered))
        return f'offered {extra} beyond, missing {missing}' if extra or missing else None

    def meta(self):
        shown = [d for d in self.definitions if d['name'] in self.exposed()]
        return {**self.version, 'tools': self.exposed(), 'tool_count': len(shown),
                'schema_bytes': len(json.dumps(shown, separators=(',', ':')).encode()),
                'instructions_bytes': len(self.instructions.encode()), 'viewport': self.viewport,
                'escape_tools': transcript.escapes(self.exposed())}

    def reset(self):
        """Before a session: a fresh browser profile."""

    def end(self):
        """After a session: no browser of it left running."""

    def close(self):
        pass


class NpmArm(Arm):
    package = pin = binary = None

    def start(self, base_url, work):
        prefix = NPM_DIR / f'{self.binary}-{self.pin}'
        self.program = prefix / 'node_modules/.bin' / self.binary
        if not self.program.exists():
            prefix.mkdir(parents=True, exist_ok=True)
            subprocess.run(['npm', 'install', '--prefix', str(prefix), '--no-fund', '--no-audit', '--save-exact',
                            f'{self.package}@{self.pin}'], check=True, capture_output=True, text=True,
                           env={**os.environ, 'PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD': '1', 'PUPPETEER_SKIP_DOWNLOAD': '1'})
        installed = json.loads((prefix / 'node_modules' / self.package / 'package.json').read_text())['version']
        if installed != self.pin:
            raise RuntimeError(f'{self.package}: {installed} installed, {self.pin} pinned')
        SESSIONS.mkdir(parents=True, exist_ok=True)
        probe = Path(tempfile.mkdtemp(prefix='l', dir=SESSIONS))
        try:
            (probe / 'home').mkdir()
            env = {**headless_env(), **session_env(probe, 'listing')}
            self.definitions, self.instructions = listing([self.program, *self.arguments(probe)], env)
            with RomacsMcp([str(self.program), *self.arguments(probe)], env=env) as client:
                self.viewport = self.measure(client, base_url)
            chromium = chromium_version(env)
        finally:
            shutil.rmtree(probe, ignore_errors=True)
        if self.viewport != list(VIEWPORT):
            raise RuntimeError(f'{self.name}: viewport {self.viewport}, not {list(VIEWPORT)}')
        lock = prefix / 'package-lock.json'
        self.version = {'package': self.package, 'version': installed, 'chromium': chromium,
                        'lockfile_sha256': hashlib.sha256(lock.read_bytes()).hexdigest() if lock.exists() else None,
                        'packages': installed_packages(prefix)}

    def session(self, directory, marker):
        return {'mcpServers': {self.server: {'command': str(self.program), 'args': self.arguments(directory),
                                             'env': session_env(directory, marker)}}}


def installed_packages(prefix):
    """Every npm package under PREFIX and its version."""
    found = {}
    for manifest in sorted((prefix / 'node_modules').glob('**/package.json')):
        try:
            data = json.loads(manifest.read_text())
        except (ValueError, OSError):
            continue
        if data.get('name') and data.get('version') and manifest.parent.name == data['name'].split('/')[-1]:
            found.setdefault(data['name'], data['version'])
    return found


class Playwright(NpmArm):
    name, server = 'playwright', 'playwright'
    package, pin, binary = PLAYWRIGHT

    def arguments(self, directory):
        config = Path(directory) / 'playwright.json'
        config.write_text(json.dumps({'browser': {'contextOptions': {
            'viewport': {'width': VIEWPORT[0], 'height': VIEWPORT[1]}}}}))
        # --codegen none: no Playwright code for each action in its answers.
        return ['--headless', '--isolated', '--executable-path', CHROMIUM, '--config', str(config),
                '--output-dir', str(directory), '--codegen', 'none']

    def measure(self, client, base_url):
        client.tool('browser_navigate', {'url': base_url + '/'})
        return pair(client.tool('browser_evaluate', {'function': VIEWPORT_JS})[1])


class DevTools(NpmArm):
    name, server = 'chrome-devtools', 'chrome_devtools'
    package, pin, binary = DEVTOOLS

    def arguments(self, directory):
        return ['--headless', '--isolated', '--executablePath', CHROMIUM, '--viewport', 'x'.join(map(str, VIEWPORT)),
                '--usageStatistics', 'false', '--performanceCrux', 'false', '--categoryMemory=false',
                '--categoryPerformance=false', '--categoryNetwork=false', '--categoryEmulation=false']

    def measure(self, client, base_url):
        opened = client.tool('new_page', {'url': base_url + '/'})[1]
        page = re.findall(r'^(\d+):.*\[selected\]', opened, re.M)
        return pair(client.tool('evaluate_script', {'function': VIEWPORT_JS, 'pageId': int(page[0]) if page else 1})[1])


def chromium_version(env):
    """The system Chromium's version, asked in ENV (a private TMPDIR: the
    question alone leaves directories in the temporary one)."""
    return subprocess.run([CHROMIUM, '--version'], capture_output=True, text=True, env=env).stdout.strip()


class Romacs(Arm):
    name, server = 'romacs', 'romacs'

    def __init__(self, launcher, lisp, tools=parity_live.TOOLS):
        super().__init__()
        self.launcher, self.lisp, self.headless_tools = Path(launcher).resolve(), Path(lisp).resolve(), tools
        self.instance = self.tmp = None

    def start(self, base_url, work):
        args = types.SimpleNamespace(romacs=str(self.launcher), tools=self.headless_tools, emacsclient='emacsclient')
        # A TMPDIR short enough that Romacs gives it to the browser helper
        # (a longer one, too long for Chromium's socket, becomes /tmp).
        SESSIONS.mkdir(parents=True, exist_ok=True)
        self.tmp = Path(tempfile.mkdtemp(prefix='r', dir=SESSIONS))
        if len(str(self.tmp)) > TMPDIR_MAX:
            raise RuntimeError(f'romacs: TMPDIR {self.tmp} is longer than {TMPDIR_MAX} bytes: '
                               'Romacs would give its browser /tmp')
        self.instance = agent_live.Agents(args, work, 'ab', env_extra={'ROMACS_LISP_DIR': str(self.lisp),
                                                                       'TMPDIR': str(self.tmp)})
        a = self.instance
        a.client('-n')
        a.pid = int(a.eval('(emacs-pid)'))
        a.eval("(progn (require 'romacs-agent) (require 'romacs-browser) t)")
        self.check_lisp()
        self.socket = Path(a.env['XDG_RUNTIME_DIR']) / 'romacs' / a.name / 'server.sock'
        if not (self.socket.is_socket() and self.socket.is_relative_to(a.runtime)):
            raise RuntimeError(f'no private server socket at {self.socket}')
        self.relay = self.launcher.with_name('romacs-mcp')
        self.profiles = a.root / 'profiles'
        self.profiles.mkdir()
        self.definitions, self.instructions = listing([self.relay, '--socket', self.socket], a.env)
        with RomacsMcp.connect(self.socket, self.relay, a.env) as client:
            self.isolation(client, base_url)
        record = self.launcher.parent.parent / 'build.json'
        build = json.loads(record.read_text()) if record.is_file() else {}
        with self.launcher.with_name('romacs-vm-gui').open('rb') as binary:
            digest = hashlib.file_digest(binary, 'sha256').hexdigest()
        self.version = {'binary_commit': build.get('commit'), 'binary': str(self.launcher),
                        'binary_sha256': digest,
                        'lisp': str(self.lisp), 'lisp_commit': git(self.lisp, 'rev-parse', 'HEAD'),
                        'lisp_dirty': bool(git(self.lisp, 'status', '--porcelain', '--', '.')),
                        'cef': self.cef}

    def check_lisp(self):
        """The browser tools come from the Lisp tree given, whatever the
        environment says."""
        loaded = parity_live.read_sexp(self.instance.eval('(locate-library "romacs-agent-browser")'))
        if not str(loaded).startswith(str(self.lisp) + '/'):
            raise RuntimeError(f'the Romacs arm loads its browser tools from {loaded}, not {self.lisp}')

    def isolation(self, client, base_url):
        """A value a page stores is gone after a reset: each session's
        profile is new, as --isolated gives the other arms.  The page's
        viewport is measured on the way."""
        self.reset()
        page = client.call('browser_open', url=base_url + '/')['page']
        client.call('browser_eval', page=page, expression="localStorage.setItem('agentbench', '1')")
        self.end()
        self.reset()
        page = client.call('browser_open', url=base_url + '/')['page']
        kept = client.call('browser_eval', page=page, expression="localStorage.getItem('agentbench')")
        self.viewport = client.call('browser_eval', page=page, expression='[innerWidth, innerHeight]').get('value')
        if self.viewport != list(VIEWPORT):
            raise RuntimeError(f'romacs: viewport {self.viewport}, not {list(VIEWPORT)}')
        self.cef = self.instance.eval('(plist-get (romacs-browser-status) :cef-version)').strip('"')
        self.end()
        if kept.get('value') is not None:
            raise RuntimeError(f'the Romacs browser profile survived a reset: {kept}')

    def exposed(self):
        return [t for t in self.tools if t.startswith('browser_') and t not in NOT_AUTOMATION]

    def session(self, directory, marker):
        return {'mcpServers': {'romacs': {'command': str(self.relay), 'args': ['--socket', str(self.socket)],
                                          'env': session_env(directory, marker)}}}

    def reset(self):
        profile = Path(tempfile.mkdtemp(prefix='p-', dir=self.profiles))
        self.instance.eval(f'(setq romacs-browser-profile-directory {parity_live.lisp_string(str(profile) + "/")})')

    def end(self):
        """The browser ended with its pages, their buffers and what the
        tools kept of them (late events, last answers), as the other arms'
        end with their session's process group."""
        pages = self.instance.eval(
            '(progn (romacs-browser-shutdown) '
            '(dolist (b (buffer-list)) (when (buffer-local-value (quote romacs-browser-page) b) (kill-buffer b))) '
            '(dolist (table (list romacs-agent-browser--late romacs-agent-browser--last romacs-agent-browser--opened '
            'romacs-agent-browser--owners romacs-agent-browser--downloads)) (clrhash table)) '
            '(setq romacs-agent-browser--watches nil) '
            '(plist-get (romacs-browser-status) :pages))')
        if pages not in ('0', 'nil'):
            raise RuntimeError(f'the Romacs browser kept {pages} pages after its shutdown')

    def close(self):
        try:
            if self.instance:
                self.instance.close()
        finally:
            if self.tmp:
                shutil.rmtree(self.tmp, ignore_errors=True)


def make(names, launcher, lisp):
    made = {'romacs': lambda: Romacs(launcher, lisp), 'playwright': Playwright, 'chrome-devtools': DevTools}
    unknown = set(names) - set(made)
    if unknown:
        raise ValueError(f'unknown arms {sorted(unknown)}; known: {sorted(made)}')
    return [made[n]() for n in names]
