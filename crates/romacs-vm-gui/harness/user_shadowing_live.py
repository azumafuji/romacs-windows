#!/usr/bin/env python3
"""A user's own versions of bundled Lisp win over the bundled ones in every
startup path a --loadup session takes, as GNU's load-path shadowing does.

A private HOME's init puts ~/my-lisp first on `load-path' and requires two
libraries a session does not load at startup, a Romacs one (romacs-agent-diff)
and a GNU one (hexl), each copied there from the installation with a marker
added; it redefines one hexl function, advises another, and writes what it
finds to a state file.  First a session whose init requires the bundled
copies loads them, so the compiled-Lisp store holds their artifacts.  Then,
with the user's init: a source boot (ROMACS_WORLD=off); a session restored
from the base world; and another, which loads the libraries again through the
compiled-Lisp store and lets its background compiles end.  In each, the
user's copies, redefinition and advice must be the ones running, and the
store's use log must show no bundled artifact of a shadowed library used
after the bundled session.  Libraries a session loads before the init (one the
base world preloads, thingatpt; one the defaults turn on, romacs-cursor) are
loaded again from the user's copy once the init has run (romacs-user-shadows.el),
as a GNU session that first loads them then would, and checked in every launch.

Every process gets a private HOME/XDG tree and the private compositor's
WAYLAND_DISPLAY.  labwc and wlr-randr come from --tools or PATH.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / 'tools/lib'))
import lisp_layout  # noqa: E402
import fileio_live as fio  # noqa: E402
import find_file_live as ff
import private_runtime
import live_oracle as live

# Each a library and the feature its file provides.
SHADOWED = ('romacs-agent-diff', 'hexl')
PRELOADED = ('thingatpt', 'romacs-cursor')

STATE = '''(add-hook 'emacs-startup-hook (lambda () (write-region
 (prin1-to-string
  (list :diff-file (symbol-file 'romacs-agent-diff 'provide)
        :diff-marker (and (boundp 'romacs-shadowing-romacs-agent-diff) romacs-shadowing-romacs-agent-diff)
        :hexl-file (symbol-file 'hexl 'provide)
        :hexl-marker (and (boundp 'romacs-shadowing-hexl) romacs-shadowing-hexl)
        :redefined (and (fboundp 'hexl-hex-char-to-integer) (hexl-hex-char-to-integer ?a))
        :advised (and (fboundp 'hexl-printable-character) (hexl-printable-character ?a))
        :thingatpt-file (symbol-file 'thingatpt 'provide)
        :thingatpt-marker (and (boundp 'romacs-shadowing-thingatpt) romacs-shadowing-thingatpt)
        :cursor-file (symbol-file 'romacs-cursor 'provide)
        :cursor-marker (and (boundp 'romacs-shadowing-romacs-cursor) romacs-shadowing-romacs-cursor)))
 nil {state})))
'''

BUNDLED_INIT = ''';; -*- lexical-binding: t -*-
(require 'hexl)
(require 'romacs-agent-diff)
''' + STATE

USER_INIT = ''';; -*- lexical-binding: t -*-
(add-to-list 'load-path (expand-file-name "my-lisp" "~"))
(require 'hexl)
(require 'romacs-agent-diff)
(require 'thingatpt)
(require 'romacs-cursor)
(defun hexl-hex-char-to-integer (_character) 'user-redefined)
(advice-add 'hexl-printable-character :override (lambda (&rest _) 'user-advised))
''' + STATE


def user_copy(source, feature):
    """SOURCE's text with a marker defined before its `provide'."""
    text = source.read_text()
    provide = f"(provide '{feature})"
    assert provide in text, f'{source} provides no {feature}'
    return text.replace(provide, f"(defvar romacs-shadowing-{feature} 'user)\n{provide}", 1)


def running(pattern):
    """Whether a process whose command line holds PATTERN runs."""
    return bool(subprocess.run(['pgrep', '-f', '--', pattern], capture_output=True, text=True).stdout.split())


def settle(patterns, limit):
    """Until no process matches any of PATTERNS, three checks a second apart."""
    deadline, quiet = time.monotonic() + limit, 0
    while time.monotonic() < deadline and quiet < 3:
        quiet = 0 if any(running(p) for p in patterns) else quiet + 1
        time.sleep(1)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True)
    parser.add_argument('--output', required=True)
    parser.add_argument('--runtime', help='the Romacs tree holding lisp/ (default: the binary\'s own)')
    parser.add_argument('--tools', help='directory with labwc and wlr-randr')
    parser.add_argument('--timeout', type=float, default=300)
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    output = Path(args.output).resolve()
    output.mkdir(parents=True, exist_ok=True)
    runtime = Path(args.runtime or os.environ.get('ROMACS_RUNTIME_ROOT') or Path(__file__).resolve().parents[3])
    report = {'binary': str(binary), 'binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest(),
              'status': 'FAIL', 'launches': [], 'checks': [], 'failures': []}
    compositor = None
    try:
        with tempfile.TemporaryDirectory(prefix='user-shadowing-') as temporary:
            root = Path(temporary)
            root.chmod(0o700)
            home, work, config = [root / name for name in ('home', 'work', 'config')]
            for directory in (home, work, config):
                directory.mkdir()
            (config / 'rc.xml').write_text(live.RC_XML)
            path = os.environ.get('PATH', '/usr/bin:/bin')
            env = {'PATH': f'{args.tools}:{path}' if args.tools else path,
                   'HOME': str(home), 'LANG': 'C.UTF-8', 'ROMACS_DIAGNOSTICS': '1',
                   'ROMACS_RUNTIME_ROOT': str(runtime),
                   **private_runtime.runtime_env(root), 'XDG_CONFIG_HOME': str(home / 'config'),
                   'XDG_CACHE_HOME': str(home / 'cache'), 'XDG_DATA_HOME': str(home / 'data'),
                   'XDG_STATE_HOME': str(home / 'state'), 'TMPDIR': str(root),
                   'WLR_BACKENDS': 'headless', 'WLR_RENDERER': 'pixman', 'WLR_HEADLESS_OUTPUTS': '1',
                   'WLR_LIBINPUT_NO_DEVICES': '1', 'LIBSEAT_BACKEND': 'noop'}
            for key in ('ROMACS_LISP_DIR', 'ROMACS_GATE_FONTCONFIG'):
                if key in os.environ:
                    env[key] = os.environ[key]
            if 'ROMACS_GATE_FONTCONFIG' in env:
                env['FONTCONFIG_FILE'] = env['ROMACS_GATE_FONTCONFIG']
            store = home / 'cache/romacs/worlds'
            init_dir = home / 'config/romacs'
            init_dir.mkdir(parents=True)
            my_lisp = home / 'my-lisp'
            my_lisp.mkdir()
            for feature in (*SHADOWED, *PRELOADED):
                (my_lisp / f'{feature}.el').write_text(user_copy(lisp_layout.library(runtime, feature), feature))

            def check(name, ok, detail):
                report['checks'].append({'check': name, 'ok': bool(ok), 'detail': detail})
                if not ok:
                    report['failures'].append(name)

            def uses(name):
                """The compiled-Lisp store's use-log lines naming NAME's file."""
                lines = []
                for log in Path(f'{binary}.lisp').glob('*/use.log'):
                    lines += [line for line in log.read_text(errors='replace').splitlines() if line.endswith(f'/{name}')]
                return lines

            with (output / 'compositor.log').open('w') as compositor_log:
                compositor = subprocess.Popen([shutil.which('labwc', path=env['PATH']) or live.LABWC, '-C', str(config)],
                                              env=private_runtime.compositor_env(env, root), stdout=compositor_log, stderr=compositor_log)
                fio.wait(lambda: any(p.is_socket() for p in root.glob('wayland-*')), 15, 'private compositor', compositor)
                env['WAYLAND_DISPLAY'] = str(next(p for p in root.glob('wayland-*') if p.is_socket()))
                subprocess.run(['wlr-randr', '--output', 'HEADLESS-1', '--custom-mode', '1280x800'],
                               env=env, check=True, timeout=15)

                def launch(name, init, extra_env=None, compiles=False):
                    """Run --loadup with INIT to its first frame and its state
                    file, and with COMPILES until the compiles it started in the
                    background are done (they end with it), end it, and let the
                    builders it started finish: how it booted and what its init
                    found."""
                    # One state file for every launch, outside HOME.
                    state = output / 'init.state'
                    state.unlink(missing_ok=True)
                    (init_dir / 'init.el').write_text(init.format(state=json.dumps(str(state))))
                    log_path = output / f'{name}.stderr'
                    with log_path.open('w') as log:
                        process = subprocess.Popen([str(binary), '--loadup', '--trace-scene'], env={**env, **(extra_env or {})}, cwd=work,
                                                   stdin=subprocess.DEVNULL, stdout=log, stderr=log)
                        try:
                            fio.wait(lambda: ff.current_rows(log_path.read_text(errors='replace')),
                                     args.timeout, f'{name}: first frame', process)
                            fio.wait(state.exists, args.timeout, f'{name}: init state', process)
                            if compiles:
                                time.sleep(5)
                                settle(['--compile-lisp'], args.timeout)
                        finally:
                            process.terminate()
                            try:
                                process.wait(timeout=30)
                            except subprocess.TimeoutExpired:
                                process.kill()
                                process.wait()
                    settle([f'--world-store {store}', '--compile-lisp'], args.timeout)
                    text = log_path.read_text(errors='replace')
                    boot = [json.loads(line.split(': ', 1)[1]) for line in text.splitlines() if line.startswith('romacs-world: {') and '"mode"' in line]
                    found = state.read_text()
                    (output / f'{name}.state').write_text(found)
                    entry = {'launch': name, 'boot': boot, 'state': found}
                    report['launches'].append(entry)
                    return entry

                def booted(entry, mode):
                    """Whether ENTRY booted in MODE."""
                    return any(b.get('mode') == mode for b in entry['boot'])

                def bundled_used(before):
                    """The shadowed libraries whose bundled file the store's use
                    log names more often than BEFORE, the counts by name."""
                    return [name for name in SHADOWED
                            if len([line for line in uses(f'{name}.el') if str(my_lisp) not in line]) > before[name]]

                def user_versions(entry):
                    found = entry['state']
                    return (f'{my_lisp}/romacs-agent-diff.el' in found and f'{my_lisp}/hexl.el' in found
                            and ':diff-marker user' in found and ':hexl-marker user' in found
                            and ':redefined user-redefined' in found and ':advised user-advised' in found)

                # Bundled sessions until a session loads every shadowed
                # library's bundled copy from the compiled-Lisp store, or a
                # bounded number: each session's background compiles reach
                # the files its loads read from source in turn, and a store
                # that starts empty may never reach one (hexl, here) in that
                # many. At least one must be cached, or the compiled launch
                # tests no cached bundled code.
                start_uses = {name: len([line for line in uses(f'{name}.el') if str(my_lisp) not in line]) for name in SHADOWED}
                for attempt in range(8):
                    bundled = launch(f'bundled-{attempt}', BUNDLED_INIT, compiles=True)
                    cached = bundled_used(start_uses) if attempt else []
                    if len(cached) == len(SHADOWED) or (attempt >= 3 and cached):
                        break
                check('the bundled session loads the bundled copies',
                      'my-lisp' not in bundled['state'] and ':hexl-marker nil' in bundled['state'], bundled)
                cached = bundled_used(start_uses)
                report['cached_bundled'] = cached
                check('the compiled-Lisp store holds a bundled copy of a shadowed library, and a session loads it from it',
                      cached, {name: uses(f'{name}.el')[-3:] for name in SHADOWED})
                bundled_uses = {name: len([line for line in uses(f'{name}.el') if str(my_lisp) not in line]) for name in SHADOWED}
                source = launch('source', USER_INIT, {'ROMACS_WORLD': 'off'})
                check('the source launch boots from source', booted(source, 'source'), source['boot'])
                check("a source boot runs the user's copies, redefinition and advice", user_versions(source), source)
                base = launch('base', USER_INIT)
                check('the base launch restores the base world', booted(base, 'restored'), base['boot'])
                check("a session restored from the base world runs the user's copies, redefinition and advice",
                      user_versions(base), base)
                compiled = launch('compiled', USER_INIT, compiles=True)
                check('the compiled launch restores the base world', booted(compiled, 'restored'), compiled['boot'])
                check("a session loading through the compiled-Lisp store runs the user's copies, redefinition and advice",
                      user_versions(compiled), compiled)
                later_uses = {name: len(uses(f'{name}.el')) for name in SHADOWED}
                bundled_paths = {name: [line for line in uses(f'{name}.el') if str(my_lisp) not in line][bundled_uses[name]:]
                                 for name in SHADOWED}
                check('no bundled artifact of a shadowed library is used once the user copies shadow it',
                      not any(bundled_paths.values()), {'after': bundled_paths, 'uses': later_uses})
                for entry in (source, base, compiled):
                    found = entry['state']
                    check(f"in the {entry['launch']} launch, a library loaded before the init runs the user's copy after it",
                          all(f'{my_lisp}/{name}.el' in found for name in PRELOADED)
                          and ':thingatpt-marker user' in found and ':cursor-marker user' in found, found)
                report['status'] = 'PASS' if not report['failures'] else 'FAIL'
    finally:
        if compositor is not None:
            compositor.terminate()
            compositor.wait(timeout=15)
        (output / 'report.json').write_text(json.dumps(report, indent=2))
    print(report['status'], json.dumps({'failures': report['failures']}))
    return 0 if report['status'] == 'PASS' else 1


if __name__ == '__main__':
    raise SystemExit(main())
