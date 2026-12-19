#!/usr/bin/env python3
"""A --loadup session's world by default, in a private headless compositor.

With no world flag, a live --loadup launch keeps its world in
$XDG_CACHE_HOME/romacs/worlds. The first launch in a fresh HOME finds none,
says so and paints "Preparing Romacs (first start)…" before it waits,
builds the world and boots from it. A later launch restores it without
building, and after its first frame prunes a week-old world planted beside
it. One with ROMACS_WORLD=off boots from source and leaves the store alone.
A restored launch takes the per-process startup steps a source boot takes:
started in a subdirectory with a file argument from another, without -Q,
its startup screen starts in the launch's directory,
`command-line-default-directory', as GNU's does, the same as a source
boot's.  So are its language and coding systems: with LANG
unset, C or en_US.UTF-8 (which the world reads as keyed facts, so a
changed one has it built again), a restored launch's are a source boot's
and pinned GNU's (ROMACS_GNU_ORACLE, batch) under that LANG.  A restored
launch's editing Lisp is the world's own, so a key's command dispatches
natively; a source boot's dispatches in Lisp.  Each launch must reach its first frame. The binary's own lines say which:
`romacs-world: {"mode": ...}`, `{"event": "loading-frame"...}` (the launch
screen, every launch), `{"event": "preparing"...}` (a world build, which the
screen says), `{"event": "pruned"...}`.

Every process gets a private HOME/XDG tree and the private compositor's
WAYLAND_DISPLAY; DISPLAY is never set. labwc and wlr-randr come from
--tools (the gate's headless tools) or PATH.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

import fileio_live as fio
import find_file_live as ff
import live_oracle as live
import private_runtime


def events(text, event):
    """The binary's world events named EVENT."""
    return [json.loads(line.split(': ', 1)[1]) for line in text.splitlines()
            if line.startswith('romacs-world: {') and f'"event":"{event}"' in line]


def world_line(text):
    """The binary's world line: how this launch booted."""
    for line in text.splitlines():
        if line.startswith('romacs-world: {') and '"mode"' in line:
            return json.loads(line.split(': ', 1)[1])
    return None


def store_state(store):
    """Each file of the store, but the identity cache, with its mtime."""
    if not store.exists():
        return {}
    return {p.name: p.stat().st_mtime_ns for p in store.iterdir() if p.is_file()}


# The language and coding state startup.el's locale step leaves.
LOCALE_STATE = """(list (terminal-coding-system) (keyboard-coding-system) locale-coding-system
  current-language-environment current-iso639-language default-process-coding-system
  (default-value 'buffer-file-coding-system) (car (coding-system-priority-list)))"""


def check_locale(launch, home, output):
    """Per LANG, a restored launch's locale state, a source boot's and
    pinned GNU's in batch."""
    gnu = os.environ.get('ROMACS_GNU_ORACLE')
    if not gnu:
        raise AssertionError('ROMACS_GNU_ORACLE names no pinned GNU')
    results = []
    for lang in (None, 'C', 'en_US.UTF-8'):
        extra, drop = ({'LANG': lang}, ()) if lang else ({}, ('LANG',))
        tag = lang or 'unset'
        states = {}
        for name, world in (('restored', {}), ('source', {'ROMACS_WORLD': 'off'})):
            path = output / f'locale-{tag}-{name}.state'
            (home / 'config/romacs/init.el').write_text(f"""(run-with-timer 0.5 nil
  (lambda () (with-temp-file {json.dumps(str(path) + '.part')} (prin1 {LOCALE_STATE} (current-buffer)))
    (rename-file {json.dumps(str(path) + '.part')} {json.dumps(str(path))} t)))
""")
            entry = launch(f'locale-{tag}-{name}', {**extra, **world}, arguments=(), state=path, drop=drop)
            states[name] = path.read_text()
            states[f'{name}_mode'] = (entry['world'] or {}).get('mode')
        gnu_env = {k: v for k, v in {'HOME': str(home), 'PATH': os.environ.get('PATH', '/usr/bin:/bin'), **extra}.items()}
        answer = subprocess.run([gnu, '-Q', '--batch', '--eval', f'(prin1 {LOCALE_STATE})'], env=gnu_env,
                                capture_output=True, text=True, timeout=60)
        states['gnu'] = answer.stdout
        states['lang'] = lang
        states['ok'] = (states['restored_mode'] == 'restored' and states['source_mode'] == 'source'
                        and states['restored'] == states['source'] == states['gnu'])
        results.append(states)
    return results


# A key's command, read by the host loop from `unread-command-events': whether
# romacs-editing.el's selection policy has been written since the world was
# restored, whether the dispatch ran in Lisp (`romacs--command-execute'
# on the backtrace), and `transient-mark-mode', which the editing Lisp the
# world now holds sets, a delayed variable startup sets again.  It carries a `delete-selection' property, as
# `self-insert-command' does, with no region active.
DISPATCH_INIT = """(defvar world-live-delayed-set nil)
(defcustom world-live-delayed-option 'late-ok
  "Late option verifying `custom-initialize-delay' runs after GUI startup."
  :type 'symbol
  :initialize #'custom-initialize-delay
  :set (lambda (sym val)
         (setq world-live-delayed-set t)
         (set-default sym val)))
(defun world-live-dispatch ()
  (interactive)
  (let ((frames nil))
    (mapbacktrace (lambda (_evald function _args _flags) (push function frames)))
    (with-temp-file PART
      (prin1 (list (romacs--written-p 'romacs-delete-selection-before-command)
                   (and (memq 'romacs--command-execute frames) t)
                   transient-mark-mode
                   custom-delayed-init-variables
                   (and (boundp 'world-live-delayed-option) world-live-delayed-option)
                   world-live-delayed-set)
             (current-buffer)))
    (rename-file PART PATH t)))
(put 'world-live-dispatch 'delete-selection t)
(global-set-key [f12] #'world-live-dispatch)
(run-with-timer 0.5 nil (lambda () (deactivate-mark) (setq unread-command-events (list 'f12))))
"""


def check_dispatch(launch, home, output):
    """A key's dispatch in a restored launch and in a source boot."""
    states = {}
    for name, world in (('restored', {}), ('source', {'ROMACS_WORLD': 'off'})):
        path = output / f'dispatch-{name}.state'
        part = json.dumps(str(path) + '.part')
        (home / 'config/romacs/init.el').write_text(DISPATCH_INIT.replace('PART', part).replace('PATH', json.dumps(str(path))))
        entry = launch(f'dispatch-{name}', world, arguments=(), state=path)
        states[name] = path.read_text() if (entry['world'] or {}).get('mode') == name else entry['world']
    return states


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True)
    parser.add_argument('--output', required=True)
    parser.add_argument('--tools', help='directory with labwc and wlr-randr')
    parser.add_argument('--timeout', type=float, default=180)
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    output = Path(args.output).resolve()
    output.mkdir(parents=True, exist_ok=True)
    report = {'binary': str(binary), 'binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest(),
              'status': 'FAIL', 'launches': [], 'checks': [], 'failures': []}
    compositor = temporary = None
    try:
        with tempfile.TemporaryDirectory(prefix='world-live-', delete=False) as temporary:
            root = Path(temporary)
            root.chmod(0o700)
            home, work, config = [root / name for name in ('home', 'work', 'config')]
            for directory in (home, work, config):
                directory.mkdir()
            (config / 'rc.xml').write_text(live.RC_XML)
            path = os.environ.get('PATH', '/usr/bin:/bin')
            env = {'PATH': f'{args.tools}:{path}' if args.tools else path,
                   'HOME': str(home), 'LANG': 'C.UTF-8', 'ROMACS_DIAGNOSTICS': '1',
                   **private_runtime.runtime_env(root), 'XDG_CONFIG_HOME': str(home / 'config'),
                   'XDG_CACHE_HOME': str(home / 'cache'), 'XDG_DATA_HOME': str(home / 'data'),
                   'XDG_STATE_HOME': str(home / 'state'), 'TMPDIR': str(root),
                   'WLR_BACKENDS': 'headless', 'WLR_RENDERER': 'pixman', 'WLR_HEADLESS_OUTPUTS': '1',
                   'WLR_LIBINPUT_NO_DEVICES': '1', 'LIBSEAT_BACKEND': 'noop'}
            for key in ('ROMACS_LISP_DIR', 'ROMACS_RUNTIME_ROOT', 'ROMACS_GATE_FONTCONFIG'):
                if key in os.environ:
                    env[key] = os.environ[key]
            if 'ROMACS_GATE_FONTCONFIG' in env:
                env['FONTCONFIG_FILE'] = env['ROMACS_GATE_FONTCONFIG']
            store = home / 'cache/romacs/worlds'

            def check(name, ok, detail):
                report['checks'].append({'check': name, 'ok': bool(ok), 'detail': detail})
                if not ok:
                    report['failures'].append(name)

            with (output / 'compositor.log').open('w') as compositor_log:
                compositor = subprocess.Popen([shutil.which('labwc', path=env['PATH']) or live.LABWC, '-C', str(config)],
                                              env=private_runtime.compositor_env(env, root), stdout=compositor_log, stderr=compositor_log)
                fio.wait(lambda: any(p.is_socket() for p in root.glob('wayland-*')), 15, 'private compositor', compositor)
                env['WAYLAND_DISPLAY'] = str(next(p for p in root.glob('wayland-*') if p.is_socket()))
                assert 'DISPLAY' not in env and (root / env['WAYLAND_DISPLAY']).is_socket()
                subprocess.run(['wlr-randr', '--output', 'HEADLESS-1', '--custom-mode', '1280x800'],
                               env=env, check=True, timeout=15)

                def launch(name, extra_env, arguments=('-Q',), cwd=work, state=None, drop=()):
                    """Run --loadup to its first frame, and to STATE when given: how
                    it booted and how long that took.  DROP names variables
                    the launch's environment lacks."""
                    log_path = output / f'{name}.stderr'
                    # Written whole by this launch alone: an earlier run's
                    # file in a reused output directory satisfies no wait.
                    if state is not None:
                        state.unlink(missing_ok=True)
                    with log_path.open('w') as log:
                        started = time.monotonic()
                        process = subprocess.Popen([str(binary), '--loadup', '--trace-scene', *arguments],
                                                   env={k: v for k, v in {**env, **extra_env}.items() if k not in drop}, cwd=cwd,
                                                   stdin=subprocess.DEVNULL, stdout=log, stderr=log)
                        try:
                            if name == 'first':
                                # The window while the world builds, for review.
                                fio.wait(lambda: '"event":"preparing"' in log_path.read_text(errors='replace'),
                                         args.timeout, f'{name}: preparing', process)
                                time.sleep(1.5)
                                fio.shot(output / 'preparing.png', env, report)
                            fio.wait(lambda: ff.current_rows(log_path.read_text(errors='replace')),
                                     args.timeout, f'{name}: first frame', process)
                            seconds = time.monotonic() - started
                            if state is not None:
                                fio.wait(state.exists, args.timeout, f'{name}: startup state', process)
                            # Pruning follows the first frame, off its path.
                            time.sleep(1.5)
                        finally:
                            process.terminate()
                            try:
                                process.wait(timeout=30)
                            except subprocess.TimeoutExpired:
                                process.kill()
                                process.wait()
                    text = log_path.read_text(errors='replace')
                    entry = {'launch': name, 'seconds': round(seconds, 3), 'world': world_line(text),
                             'loading': events(text, 'loading-frame'), 'preparing': events(text, 'preparing'),
                             'pruned': events(text, 'pruned')}
                    report['launches'].append(entry)
                    return entry

                first = launch('first', {})
                built = store_state(store)
                check('a first launch builds its world in XDG_CACHE_HOME/romacs/worlds and boots from it',
                      (first['world'] or {}).get('mode') == 'restored'
                      and any(n.endswith('.rwi') for n in built) and any(n.endswith('.json') for n in built), first)
                check('the default store is private', store.exists() and store.stat().st_mode & 0o777 == 0o700,
                      oct(store.stat().st_mode & 0o777) if store.exists() else None)
                check('a first launch paints its launch screen, and says there that it prepares',
                      [p['painted'] for p in first['loading']] == [True] and len(first['preparing']) == 1,
                      [first['loading'], first['preparing']])
                # A world of another build, unused for a week.
                old = 'e' * 64
                week_ago = time.time() - 8 * 86400
                for suffix in ('rwi', 'json', 'log', 'lock'):
                    path = store / f'{old}.{suffix}'
                    path.write_text('old')
                    os.utime(path, (week_ago, week_ago))
                built = store_state(store)
                later = launch('later', {})
                after = store_state(store)
                check('a later launch restores the world without building, and says nothing of preparing',
                      (later['world'] or {}).get('mode') == 'restored' and not later['preparing']
                      and [p['painted'] for p in later['loading']] == [True]
                      and {k: v for k, v in after.items() if k in built and not k.startswith(old)}
                      == {k: v for k, v in built.items() if not k.startswith(old) and not k.endswith('.use')} | {k: after[k] for k in after if k.endswith('.use')},
                      {'launch': later})
                check('after its first frame, a launch prunes a world unused for a week',
                      not any(k.startswith(old) for k in after) and later['pruned'] == [{'event': 'pruned', 'worlds': [old]}],
                      {'store': sorted(after), 'pruned': later['pruned']})
                built = after
                check('a later launch is faster than the first', later['seconds'] < first['seconds'],
                      [first['seconds'], later['seconds']])
                off = launch('off', {'ROMACS_WORLD': 'off'})
                check('ROMACS_WORLD=off boots from source and leaves the store alone',
                      off['world'] == {'mode': 'source', 'reason': 'ROMACS_WORLD=off'} and store_state(store) == built
                      and not off['preparing'], off)
                # The startup screen beside a file from another directory.
                launched, other = work / 'launched', work / 'other'
                for directory in (launched, other):
                    directory.mkdir()
                (other / 'visited.txt').write_text('visited\n')
                (home / 'config/romacs').mkdir(parents=True, exist_ok=True)
                states = {}
                for name, extra in (('screen', {}), ('screen-source', {'ROMACS_WORLD': 'off'})):
                    states[name] = output / f'{name}.state'
                    (home / 'config/romacs/init.el').write_text(f"""(run-with-timer 0.5 nil
  (lambda () (with-temp-file {json.dumps(str(states[name]) + '.part')}
    (prin1 (list command-line-default-directory
                 (with-current-buffer "*Romacs*" default-directory)
                 (with-current-buffer "visited.txt" default-directory)
                 (mapcar (lambda (w) (buffer-name (window-buffer w))) (window-list)))
           (current-buffer)))
    (rename-file {json.dumps(str(states[name]) + '.part')} {json.dumps(str(states[name]))} t)))
""")
                    entry = launch(name, extra, arguments=('../other/visited.txt',), cwd=launched, state=states[name])
                    entry['state'] = states[name].read_text()
                expected = f'("{launched}/" "{launched}/" "{other}/" ("visited.txt" "*Romacs*"))'
                screen = report['launches'][-2]
                check('a restored launch\'s startup screen starts in the launch\'s directory, as a source boot\'s',
                      (screen['world'] or {}).get('mode') == 'restored' and screen['state'] == expected
                      and report['launches'][-1]['state'] == expected,
                      {'expected': expected, 'launches': report['launches'][-2:]})
                locale = check_locale(launch, home, output)
                check('a restored launch takes its own locale, as a source boot and pinned GNU do there',
                      all(r['ok'] for r in locale), locale)
                dispatch = check_dispatch(launch, home, output)
                check('a restored launch\'s editing Lisp is the world\'s own and its keys dispatch natively; a source boot\'s, in Lisp; late custom-initialize-delay options initialize',
                      dispatch == {'restored': '(nil nil t t late-ok t)', 'source': '(t t t t late-ok t)'}, dispatch)
        report['status'] = 'PASS' if not report['failures'] else 'FAIL'
    except Exception as error:  # noqa: BLE001 - the report carries it
        report['error'] = repr(error)
    finally:
        live.stop(compositor)
        live.remove_root(temporary)
        (output / 'report.json').write_text(json.dumps(report, indent=2))
    print(report['status'], json.dumps({'launches': report['launches'], 'failures': report['failures'],
                                        'error': report.get('error')}))
    return 0 if report['status'] == 'PASS' else 1


if __name__ == '__main__':
    raise SystemExit(main())
