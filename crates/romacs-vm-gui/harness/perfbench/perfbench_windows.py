#!/usr/bin/env python3
"""perfbench's rows on native Windows: Romacs against GNU Emacs and Neomacs.

perfbench.py measures on Linux, with `perf stat' counting instructions,
/proc/loadavg gating noisy runs and a headless Wayland compositor typing into
each GUI.  Windows has none of the three.  This runner keeps everything that
makes a row comparable across engines: the rows themselves (batch.py, gui.py,
headline.py), the Lisp that runs them in every engine (perfbench.el,
perfbench-headline.el, perfbench-gui.el, perfbench-session.el,
parity_probe.el), the pinned inputs, a private HOME per engine, and the median
of --runs runs, the engines taking turns.  It measures wall time only: no
instruction counts.  GUI keys go to each editor from inside it, through
`unread-command-events' (perfbench-windows.el), not through the window system;
a key's latency runs, as on Linux, from `pre-command-hook' to the next idle
moment, and a session command's UI freeze is the longest gap between the ticks
of a 5 ms timer, as on Linux.

  fixtures --out DIR [--elb TAR]
        DIR/emacs-45b0f769 must be a checkout whose pinned files match
        common.PINNED (GNU's c9d5ef0f does); writes the 5,000-file directory,
        the headline corpus and the elisp-benchmarks tarball beside it.
  run --fixtures DIR --out DIR --romacs EXE [--gnu EXE] [--neomacs EXE]
      [--grammars DIR] [--only AREA|ROW|GLOB ...] [--runs N]
        Results go to OUT/TIME/results.json and table.md as each row ends.
  table RESULTS.json
        The Markdown table of a run, rows the runner could not measure on
        Windows marked TBD with the reason.

Rows that Windows cannot run yet are listed in TBD, each with the reason.
"""
import argparse
import ctypes
import fnmatch
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import traceback
import types

HERE = Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))
# perfbench's modules import these at their top, for Linux code paths this
# runner never calls.
for _name in ('fcntl', 'resource', 'termios'):
    sys.modules.setdefault(_name, types.ModuleType(_name))

import batch  # noqa: E402
import common  # noqa: E402
import gui  # noqa: E402

headline = common.headline
probe = common.parity_live
lisp_string = probe.lisp_string

ENGINES = ('romacs', 'gnu', 'neomacs')
NAMES = {'romacs': 'Romacs', 'gnu': 'GNU Emacs', 'neomacs': 'Neomacs', 'gnu_native': 'GNU native'}
WINDOWS_LISP = HERE / 'perfbench-windows.el'
FONT, FONT_SIZE = 'Consolas', 14  # on every Windows; Iosevka, Linux's, is not
FRAME = (1280, 860)  # pixels, the same in every engine
NO_WINDOW = 0x08000000  # CREATE_NO_WINDOW: no console for a console program; a GUI's frames still show
BATCH_TIMEOUT, HEADLINE_TIMEOUT, SESSION_START = 900, 300, 240
NOT_RUN_HERE = {
    'launch to first paint': 'first paint is reported by Romacs alone (--trace-latency); '
                             'no first-paint probe for GNU or Neomacs on Windows yet',
    'vc-print-root-log whole history': "needs a clone of GNU's whole history; not measured on Windows yet",
    'type during keep-lines 6.5 MB': 'Romacs runs the job in a worker VM, and Windows has no worker VMs yet',
    'stream 100-byte chunk into 1 MB chat': 'needs worker VMs and the gptel and markdown-mode packages; '
                                            'not measured on Windows yet',
    'stream 100-byte chunk into 100 MB chat': 'needs worker VMs and the gptel and markdown-mode packages; '
                                              'not measured on Windows yet',
    'type while two 1 MB chats stream': 'needs worker VMs and the gptel and markdown-mode packages; '
                                        'not measured on Windows yet',
    'mail (romacs-mail vs notmuch)': 'romacs-mail is not built on Windows yet',
}


def now():
    """System time in seconds, from the clock `float-time' reads, as finely
    as Windows keeps it (Python's own `time.time' may step by 15.6 ms)."""
    stamp = ctypes.c_ulonglong()
    ctypes.windll.kernel32.GetSystemTimePreciseAsFileTime(ctypes.byref(stamp))
    return stamp.value / 1e7 - 11_644_473_600


# --- engines and their processes ---------------------------------------------

# What a shell such as Git Bash or MSYS2 adds to its children's environment,
# which a program started from the Start menu does not have: GNU's and
# Neomacs's `shell-file-name' would follow SHELL to /usr/bin/bash.
SHELL_ONLY = ('SHELL', 'TERM', 'TERM_PROGRAM', 'TERM_PROGRAM_VERSION', 'COLORTERM', 'MSYSTEM', 'MSYSTEM_CARCH',
              'MSYSTEM_CHOST', 'MSYSTEM_PREFIX', 'MINGW_CHOST', 'MINGW_PACKAGE_PREFIX', 'MINGW_PREFIX', 'SHLVL', 'PWD',
              'OLDPWD', '_', 'ORIGINAL_PATH', 'ORIGINAL_TEMP', 'ORIGINAL_TMP', 'EXEPATH', 'PLINK_PROTOCOL', 'MANPATH',
              'INFOPATH', 'ACLOCAL_PATH', 'PKG_CONFIG_PATH', 'CONFIG_SITE', 'HOSTNAME', 'DISPLAY', 'LANG', 'LC_ALL',
              'LC_CTYPE', 'HISTFILE', 'PS1')


def windows_path():
    """PATH as Windows gives a program it starts, the system's then the
    user's, with Git for Windows's usr\\bin and cmd first: the grep and find
    that project-find-regexp runs, where many Windows users of Emacs put them."""
    import winreg  # noqa: PLC0415 -- Windows only
    parts = []
    for hive, key in ((winreg.HKEY_LOCAL_MACHINE, r'SYSTEM\CurrentControlSet\Control\Session Manager\Environment'),
                      (winreg.HKEY_CURRENT_USER, 'Environment')):
        try:
            with winreg.OpenKey(hive, key) as opened:
                parts += os.path.expandvars(winreg.QueryValueEx(opened, 'Path')[0]).split(';')
        except OSError:
            pass
    git = Path(os.environ.get('ProgramFiles', r'C:\Program Files')) / 'Git'
    first = [str(git / 'usr' / 'bin'), str(git / 'cmd')]
    return ';'.join(dict.fromkeys(p for p in first + parts if p and Path(p).is_dir()))


def private_env(work, prefix, extra):
    """A fresh private root under WORK: (root, environment).  Nothing of the
    owner's Emacs, Romacs or XDG settings passes through, nor what the shell
    that started this runner adds (SHELL_ONLY), and PATH is Windows's own."""
    root = Path(tempfile.mkdtemp(prefix=f'{prefix}-', dir=work))
    home = root / 'home'
    for directory in ('home/.config', 'home/.cache', 'home/.local/share', 'home/.local/state', 'tmp', 'probe', 'work'):
        (root / directory).mkdir(parents=True)
    keep = {k: v for k, v in os.environ.items()
            if not k.upper().startswith(('EMACS', 'ROMACS_', 'XDG_', 'PERFBENCH_', 'PARITY_'))
            and k.upper() not in ('HOME', 'TMP', 'TEMP', 'TMPDIR', 'RUST_MIN_STACK', 'PATH', *SHELL_ONLY)}
    return root, {**keep, 'PATH': windows_path(), 'HOME': str(home), 'TMP': str(root / 'tmp'),
                  'TEMP': str(root / 'tmp'), 'TMPDIR': str(root / 'tmp'), 'XDG_CONFIG_HOME': str(home / '.config'),
                  'XDG_CACHE_HOME': str(home / '.cache'), 'XDG_DATA_HOME': str(home / '.local/share'),
                  'XDG_STATE_HOME': str(home / '.local/state'), 'PARITY_PROBE_DIR': str(root / 'probe'), **extra}


def spawn(argv, env, cwd, output):
    return subprocess.Popen([str(a) for a in argv], env=env, cwd=cwd, stdin=subprocess.DEVNULL, stdout=output,
                            stderr=subprocess.STDOUT, creationflags=NO_WINDOW)


def kill_tree(process):
    """End PROCESS and every process it started."""
    if process.poll() is None:
        subprocess.run(['taskkill', '/PID', str(process.pid), '/T', '/F'], capture_output=True, check=False)
    try:
        process.wait(15)
    except subprocess.TimeoutExpired:
        pass


def run_capture(argv, env, cwd, timeout):
    """ARGV's output text, its wall time and exit status; Refused on a timeout."""
    started = now()
    process = spawn(argv, env, cwd, subprocess.PIPE)
    try:
        out, _ = process.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        kill_tree(process)
        process.communicate()
        raise common.Refused(f'timed out after {timeout}s') from None
    return out.decode('utf-8', 'replace'), now() - started, process.returncode


class Context:
    def __init__(self, args, run_dir):
        self.args, self.run_dir, self.runs = args, run_dir, args.runs
        self.fixtures = Path(args.fixtures).resolve()
        self.exe = {e: str(Path(getattr(args, e)).resolve()) for e in ENGINES if getattr(args, e)}
        self.compared = tuple(self.exe)
        self.work = Path(tempfile.mkdtemp(prefix='w-', dir=Path(args.out).resolve()))
        self.cache = Path(args.out).resolve() / 'cache'
        self.cache.mkdir(exist_ok=True)
        grammars = {'PERFBENCH_GRAMMARS': str(Path(args.grammars).resolve())} if args.grammars else {}
        self.engine_env = {'romacs': {}, 'gnu': dict(grammars), 'neomacs': dict(grammars)}
        self.env = {e: private_env(self.work, f'batch-{e}', self.engine_env[e])[1] for e in self.compared}
        # Every engine's `gc-cons-threshold', when --gc-cons-threshold equalizes
        # them: Romacs's default is 128 MiB (its collector is generational and the
        # threshold paces its full collections), GNU's and Neomacs's 800 KB.
        self.gc = ['--eval', f'(setq gc-cons-threshold {args.gc_cons_threshold})'] if args.gc_cons_threshold else []
        self.headline = {name: self.fixtures / 'headline' / file for name, file in
                         (('corpus', 'mixed.txt'), ('typing', 'typing.txt'), ('lisp', 'large.el'))}

    def log(self, name, text):
        logs = self.run_dir / 'logs'
        logs.mkdir(exist_ok=True)
        safe = ''.join(c if c.isalnum() or c in '._-' else '-' for c in name)[:120]
        (logs / f'{safe}.log').write_text(text, encoding='utf-8', errors='replace')

    def batch(self, engine, workload, extra=None, *, skip=False, timeout=BATCH_TIMEOUT):
        """ENGINE's `-Q --batch' on perfbench.el: its PERFBENCH result, with
        the process's wall time and output."""
        env = {**self.env[engine], 'PERFBENCH_WORKLOAD': workload, 'PERFBENCH_FIXTURES': str(self.fixtures),
               **(extra or {})}
        if skip:
            env['PERFBENCH_SKIP'] = '1'
        argv = [self.exe[engine], '-Q', '--batch', *self.gc, '-l', common.DRIVER.as_posix()]
        text, wall, status = run_capture(argv, env, self.fixtures, timeout)
        result = common.perfbench_line(text)
        if result is None:
            self.log(f'{engine} {workload} {time.time_ns()}', text)
            last = next((line for line in reversed(text.splitlines()) if line.strip()), '')
            raise common.Refused(f'no result (exit {status}): {last[:160]!r}')
        return dict(result, process_wall=wall, output=text)

    def rounds(self, sample):
        """{engine: its samples, or why it has none}: --runs rounds, each
        engine once a round, the order turning every round."""
        samples, failed = {e: [] for e in self.compared}, {}
        for n in range(self.runs):
            shift = n % len(self.compared)
            for engine in self.compared[shift:] + self.compared[:shift]:
                if engine in failed:
                    continue
                try:
                    samples[engine].append(sample(engine))
                except common.SESSION_FAILURES as error:
                    failed[engine] = f'not run: {str(error)[:200]}'
                    self.log(f'{engine} failure {time.time_ns()}', traceback.format_exc())
        return {e: failed.get(e) or samples[e] for e in self.compared}


def figures(taken, key='seconds'):
    """One engine's figures from its samples TAKEN, or the reason it has none."""
    if isinstance(taken, str):
        return {'wall': None, 'failed': taken}
    walls = [s[key] for s in taken]
    return {'wall': common.median(walls), 'walls': walls, 'check': taken[0].get('check') if taken else None}


def row(name, group, unit, engines, note=''):
    """A result row; its note says so when the engines made different things."""
    checks = {e: f.get('check') for e, f in engines.items() if not f.get('failed')}
    if len({json.dumps(c, default=str) for c in checks.values()}) > 1:
        differ = ', '.join(f'{NAMES[e]} {json.dumps(c, default=str)[:60]}' for e, c in checks.items())
        note = '; '.join(filter(None, [note, f'results differ: {differ}']))
    failed = [f'{NAMES[e]}: {f["failed"]}' for e, f in engines.items() if f.get('failed')]
    return {'row': name, 'group': group, 'unit': unit, 'engines': engines,
            'note': '; '.join(filter(None, [note, *failed]))}


# --- batch rows ---------------------------------------------------------------

def batch_row(ctx, name, workload):
    taken = ctx.rounds(lambda e: ctx.batch(e, workload))
    key = 'process_wall' if workload == 'startup' else 'seconds'
    note = 'process start to exit' if workload == 'startup' else 'the body alone'
    return row(name, 'batch', 'run', {e: figures(t, key) for e, t in taken.items()}, note)


def syntax_row(ctx, name, path, mode, op, what):
    extra = {'PERFBENCH_FILE': f'{common.TREE}/{path}', 'PERFBENCH_MODE': mode, 'PERFBENCH_OP': op}
    taken = ctx.rounds(lambda e: ctx.batch(e, 'syntax', extra))
    return row(name, 'syntax', 'run', {e: figures(t) for e, t in taken.items()}, what)


def micro_files(ctx, body):
    """{engine: the micro loop BODY as it loads it}: GNU's and Neomacs's
    byte-compiled by themselves, Romacs's source (it has no compiled store on
    Windows yet)."""
    directory = ctx.cache / 'micro'
    directory.mkdir(exist_ok=True)
    source = batch.micro_source(directory, body)
    files = {'romacs': source}
    for engine in ('gnu', 'neomacs'):
        if engine not in ctx.exe:
            continue
        own = directory / engine
        own.mkdir(exist_ok=True)
        copy = own / source.name
        if not copy.with_suffix('.elc').exists():
            shutil.copy(source, copy)
            run_capture([ctx.exe[engine], '-Q', '--batch', '--eval', '(setq byte-compile-warnings nil)',
                         '-f', 'batch-byte-compile', copy.as_posix()], ctx.env[engine], own, 300)
        files[engine] = copy.with_suffix('.elc')
    return files


def micro_taken(ctx, body):
    files = micro_files(ctx, body)
    return ctx.rounds(lambda e: ctx.batch(e, 'micro', {'PERFBENCH_MICRO': files[e].as_posix(),
                                                       'PERFBENCH_N': str(batch.MICRO_N)}))


def micro_rows(ctx, wanted):
    """The call-path and primitive rows: per iteration, beyond the empty loop."""
    selected = [(name, body) for name, body in batch.MICRO if name in wanted]
    if not selected:
        return []
    loop = micro_taken(ctx, batch.MICRO_LOOP)
    rows = []
    for name, body in selected:
        taken = micro_taken(ctx, body)

        def per_iteration(engine, taken=taken):
            failed = next((t for t in (loop[engine], taken[engine]) if isinstance(t, str)), None)
            if failed:
                return {'wall': None, 'failed': failed}
            base = common.median(s['seconds'] for s in loop[engine])
            return {'wall': (common.median(s['seconds'] for s in taken[engine]) - base) / batch.MICRO_N}
        rows.append(row(name, 'micro', 'iteration', {e: per_iteration(e) for e in ctx.compared},
                        f'{body}; GNU and Neomacs byte-compiled, Romacs from source'))
    return rows


def uncompiled_rows(ctx, wanted):
    rows = []
    for name, body in batch.UNCOMPILED:
        if name not in wanted:
            continue
        (ctx.cache / 'micro').mkdir(exist_ok=True)
        source = batch.micro_source(ctx.cache / 'micro', body)
        taken = ctx.rounds(lambda e, s=source: ctx.batch(e, 'micro', {'PERFBENCH_MICRO': s.as_posix(),
                                                                      'PERFBENCH_N': str(batch.MICRO_N)}))
        engines = {}
        for engine, samples in taken.items():
            made = figures(samples)
            if made['wall'] is not None:
                made['wall'] /= batch.MICRO_N
            engines[engine] = made
        rows.append(row(name, 'micro', 'iteration', engines, f'{body}; every engine from source'))
    return rows


def elb_columns(ctx):
    """(column, engine, mode) of the suite's columns here: GNU native only
    when this GNU can compile natively."""
    columns = [('gnu', 'gnu', 'elc'), ('gnu_native', 'gnu', 'eln'), ('romacs', 'romacs', 'source'),
               ('neomacs', 'neomacs', 'elc')]
    native = 'gnu' in ctx.exe and 'native-comp yes' in run_capture(
        [ctx.exe['gnu'], '-Q', '--batch', '--eval', '(princ (if (and (fboundp (quote native-comp-available-p))'
         ' (native-comp-available-p)) "native-comp yes" "native-comp no"))'], ctx.env['gnu'], ctx.work, 60)[0]
    return [c for c in columns if c[1] in ctx.exe and (c[0] != 'gnu_native' or native)]


def elb_prepare(ctx, column, engine, mode):
    """COLUMN's copy of the suite, compiled as MODE says: its environment and
    entry names, or why it has none."""
    version, _, _, count = common.ELB
    tar = ctx.fixtures / 'elb' / f'elisp-benchmarks-{version}.tar'
    root = ctx.cache / 'elb' / column
    package = root / f'elisp-benchmarks-{version}'
    if not package.exists():
        root.mkdir(parents=True, exist_ok=True)
        with tarfile.open(tar) as archive:
            archive.extractall(root, filter='data')
    if len(list((package / 'benchmarks').glob('*.el'))) != count:
        return {'failed': f'not {count} member files'}
    env = {'PERFBENCH_ELB_DIR': package.as_posix(), 'PERFBENCH_ELB_MODE': mode, 'PERFBENCH_ELN': (root / 'eln').as_posix()}
    try:
        entries = ctx.batch(engine, 'elb-prepare', env, timeout=1800)['check']
    except common.Refused as error:
        return {'failed': f'refused: {error}'}
    return {'engine': engine, 'env': env, 'entries': entries or []}


def elb_rows(ctx, wanted, every):
    columns = elb_columns(ctx)
    prepared = {column: elb_prepare(ctx, column, engine, mode) for column, engine, mode in columns}
    found = sorted({m for p in prepared.values() for m in p.get('entries', ())})
    members = found if every else [w.removeprefix('elb ') for w in wanted if w.startswith('elb ')]
    rows = []
    for member in members:
        engines = {}
        for column, prep in prepared.items():
            if prep.get('failed') or member not in prep['entries']:
                engines[column] = {'wall': None, 'failed': prep.get('failed') or f'no elb-{member}-entry'}
                continue
            samples = []
            for _ in range(ctx.runs):
                try:
                    sample = ctx.batch(prep['engine'], 'elb', {**prep['env'], 'PERFBENCH_ELB_ENTRY': member})
                except common.Refused as error:
                    samples = f'refused: {error}'
                    break
                errors = common.ELB_ERROR.findall(sample['output'])
                if errors:
                    samples = f'reported "{errors[0][:120]}"'
                    break
                samples.append(sample)
            engines[column] = figures(samples)
        rows.append(row(f'elb {member}', 'elb', 'run', engines,
                        'GNU and Neomacs byte-compiled, Romacs from source; no GNU native column, '
                        'as this GNU cannot compile natively at run time'))
    return rows


def headline_sample(ctx, engine, case, path):
    env = {'PERFBENCH_HEADLINE_LISP': common.HEADLINE_LISP.as_posix(), 'PERFBENCH_OP': case.operation,
           'PERFBENCH_FILE': path.as_posix(), 'PERFBENCH_MARKERS': str(case.markers)}
    return ctx.batch(engine, 'headline', env, timeout=HEADLINE_TIMEOUT)


def headline_row(ctx, case):
    operation = case.operation.removeprefix('undo ')
    # This runner measures no peak RSS, which the save note speaks of.
    what = headline.NOTES[operation].split('; peak RSS')[0]
    note = ('one undo after ' if operation != case.operation else '') + what
    if not case.size:
        path = ctx.headline['lisp' if case.operation in ('end-of-buffer', 'key') else 'corpus']
        taken = ctx.rounds(lambda e: headline_sample(ctx, e, case, path))
        return row(case.name, 'headline', 'run', {e: figures(t) for e, t in taken.items()}, note)
    with tempfile.TemporaryDirectory(prefix='save-', dir=ctx.work) as directory:
        path = Path(directory) / 'large.txt'
        first = headline.write_large(path, ctx.headline['corpus'], case.size)

        def sample(engine):
            try:
                got = headline_sample(ctx, engine, case, path)
                headline.restore_large(path, case.size, first)
                return got
            except common.SESSION_FAILURES:
                headline.write_large(path, ctx.headline['corpus'], case.size)
                raise
        taken = ctx.rounds(sample)
    return row(case.name, 'headline', 'run', {e: figures(t) for e, t in taken.items()}, note)


# --- GUI sessions -------------------------------------------------------------

def events(spec):
    """gui.py's key SPEC (xdotool's words, for the compositor) as the Lisp
    events the command loop reads: `(24 6)' for C-x C-f."""
    names = {'greater': '>', 'less': '<', 'minus': '-'}
    mods, out, i = set(), [], 0
    while i < len(spec):
        word = spec[i]
        if word in ('-M', '-m'):
            (mods.add if word == '-M' else mods.discard)(spec[i + 1])
            i += 2
            continue
        key, i = (spec[i + 1], i + 2) if word == '-k' else (word, i + 1)
        if key.startswith('F') and key[1:].isdigit():
            out.append(key.lower())
            continue
        code = ord(names.get(key, key))
        if 'ctrl' in mods:
            code &= 0x1f
        if 'alt' in mods:
            code |= 1 << 27
        out.append(str(code))
    return f'({" ".join(out)})'


def gui_init(engine, idle_file=None, shipped=False):
    """gui.py's GUI init, then the Windows key helper and the frame's size."""
    width, height = FRAME
    size = f'(ignore-errors (set-frame-size (selected-frame) {width} {height} t))'
    return (gui.gui_init(engine, idle_file, shipped)
            + f'(load {lisp_string(str(WINDOWS_LISP))} nil t)\n'
            + f'{size}\n(add-hook (quote emacs-startup-hook) (lambda () {size}))\n')


def launch_argv(ctx, engine, root, init, env):
    """How ENGINE starts on INIT, as perfbench.py starts it on Linux."""
    home = root / 'home'
    if engine == 'gnu':
        (home / '.config/emacs').mkdir()
        (home / '.config/emacs/early-init.el').write_text(
            ';; -*- lexical-binding: t -*-\n(setq package-enable-at-startup nil native-comp-jit-compilation nil'
            ' native-comp-enable-subr-trampolines nil)\n', encoding='utf-8')
        (home / '.config/emacs/init.el').write_text(init, encoding='utf-8')
        return [ctx.exe['gnu'], '--font', f'{FONT}-{FONT_SIZE}']
    if engine == 'romacs':
        (home / '.config/romacs').mkdir()
        (home / '.config/romacs/init.el').write_text(init, encoding='utf-8')
        env.update(ROMACS_GUI_FONT=FONT, ROMACS_GUI_FONT_SIZE=str(FONT_SIZE))
        return [ctx.exe['romacs'], '--loadup']
    (root / 'init.el').write_text(init, encoding='utf-8')
    return [ctx.exe['neomacs'], '-Q', '--font', f'{FONT}-{FONT_SIZE}', '-l', (root / 'init.el').as_posix()]


class Session:
    """One engine's GUI session, answering through the parity probe."""

    def __init__(self, ctx, engine, shipped=False):
        self.ctx, self.name, self.serial, self.stopped = ctx, engine, 0, None
        self.root, env = private_env(ctx.work, f'gui-{engine}', ctx.engine_env[engine])
        argv = launch_argv(ctx, engine, self.root, gui_init(engine, shipped=shipped), env)
        self.output = (self.root / 'editor.log').open('wb')
        self.process = spawn(argv, env, self.root / 'work', self.output)
        self.probe = self.root / 'probe'
        probe.wait(lambda: (self.probe / 'alive').exists(), SESSION_START, f'{engine} session start', self.process, .1)
        time.sleep(1)

    def ask(self, form, timeout=60):
        """Evaluate FORM in the editor; its value."""
        self.serial += 1
        request, response = self.probe / 'request.eld', self.probe / 'response.eld'
        response.unlink(missing_ok=True)
        temporary = self.probe / 'request.tmp'
        temporary.write_text(f'({self.serial} . {form})', encoding='utf-8')
        os.replace(temporary, request)
        probe.wait(response.exists, timeout, f'{self.name} answer to {form[:60]}', self.process, .005)
        for _ in range(50):
            try:
                text = response.read_text(encoding='utf-8')
                break
            except PermissionError:
                time.sleep(.01)
        else:
            raise RuntimeError(f'{self.name}: its answer stayed locked')
        response.unlink(missing_ok=True)
        value = probe.read_sexp(text)
        if value[0] != self.serial or value[1] != 'ok':
            raise probe.LispError(self.name, form, value[2])
        return value[2]

    def type(self, groups, gap, pause=None):
        """Have the editor read GROUPS of key events (strings, `(24 6)'), GAP
        seconds apart; return once the last has run."""
        done = self.root / f'typed-{time.time_ns()}'
        extra = f' {pause}' if pause else ''
        self.ask(f'(perfbench-windows-type (quote ({" ".join(groups)})) {gap} {lisp_string(str(done))}{extra})')
        probe.wait(done.exists, len(groups) * (gap + 2) + 60, f'{self.name} keys', self.process, .02)

    def phase(self, groups, gap):
        self.ask('(perfbench-gui-reset)')
        self.type(groups, gap)
        latencies = self.ask('perfbench-gui-latencies') or []
        return {'wall': common.median(latencies), 'samples': len(latencies), 'keys': len(groups)}

    def stop(self):
        try:
            request = self.probe / 'request.tmp'
            request.write_text(f'({self.serial + 1} . (kill-emacs 0))', encoding='utf-8')
            os.replace(request, self.probe / 'request.eld')
            self.process.wait(20)
        except (OSError, subprocess.TimeoutExpired):
            pass
        kill_tree(self.process)
        self.output.close()
        shutil.rmtree(self.root, ignore_errors=True)


def phases_figures(phases, **extra):
    return {'wall': common.median(p['wall'] for p in phases), 'samples': sum(p['samples'] for p in phases), **extra}


def guarded(session, name, function):
    """FUNCTION's figures, or why it has none, the session put back for the next row."""
    if session.stopped:
        return {'wall': None, 'failed': f'not run: {session.stopped}'}
    print(f'    {session.name} {name}', flush=True)
    try:
        return function()
    except common.SESSION_FAILURES as error:
        session.ctx.log(f'gui {session.name} {name}', traceback.format_exc())
        try:
            session.type([events(['-M', 'ctrl', 'g', '-m', 'ctrl'])] * 3, .2)
            session.ask(gui.RECOVER, 15)
        except common.SESSION_FAILURES:
            session.stopped = f'the session stopped answering in {name}'
        return {'wall': None, 'failed': f'not run: {str(error)[:160]}'}


def text_keys(session, path, spec):
    phases = []
    for _ in range(session.ctx.runs):
        session.ask(f'(progn (find-file {lisp_string(str(path))}) (goto-char (point-min)) t)')
        time.sleep(.5)
        phases.append(session.phase([events(spec)] * gui.KEYS_PER_ROUND, .12))
    return phases_figures(phases, check=None)


def code_keys(session, path, ts, where, groups, gap):
    phases, modes = [], []
    for _ in range(session.ctx.runs):
        modes.append(session.ask(f'(perfbench-gui-visit {lisp_string(str(path))} {"t" if ts else "nil"} (quote {where}))', 120))
        time.sleep(1.5)
        keys = [events(groups[k % len(groups)]) for k in range(gui.KEYS_PER_ROUND)]
        phases.append(session.phase(keys, gap))
    return phases_figures(phases, check=modes[0])


def completion(session, directory, prompt, typed, display):
    session.ask(f'(progn (setq icomplete-compute-delay 0) {display} (with-current-buffer (window-buffer (selected-window))'
                f' (setq default-directory {lisp_string(str(directory).replace(os.sep, "/") + "/")})) t)')
    phases, check, candidates = [], None, None
    for _ in range(session.ctx.runs):
        session.type([events(prompt)], 0)
        probe.wait(lambda: session.ask('(minibufferp (window-buffer (selected-window)))'), 30, 'the prompt', session.process)
        time.sleep(1)
        phases.append(session.phase([events(['-k', gui.KEYSYM[c]] if c in gui.KEYSYM else [c]) for c in typed], .3))
        check = os.path.basename(session.ask('(minibuffer-contents-no-properties)'))
        candidates = session.ask('(safe-length (completion-all-sorted-completions))')
        session.type([events(['-M', 'ctrl', 'g', '-m', 'ctrl'])], 0)
        time.sleep(.5)
    return phases_figures(phases, check=check, candidates=candidates)


def comparison_figures(ctx, engine, repo, wanted):
    """ENGINE's per-key rows WANTED, in one session with Romacs's own defaults off."""
    made, session = {}, Session(ctx, engine)
    try:
        text = session.root / 'work/text.txt'
        text.write_text(gui.TEXT, encoding='utf-8', newline='\n')
        session.ask(f'(progn {gui.QUIET} {gui.FIDO} (setq icomplete-compute-delay 0) t)')
        time.sleep(2)
        for name, spec in gui.TEXT_KEYS.items():
            if name in wanted:
                made[name] = guarded(session, name, lambda s=spec: text_keys(session, text, s))
        for name, path, ts, where, groups, gap, _ in gui.CODE_KEYS:
            if name in wanted:
                made[name] = guarded(session, name, lambda p=repo / path, t=ts, w=where, g=groups, k=gap:
                                     code_keys(session, p, t, w, g, k))
        for name, prompt, typed, display, _ in gui.COMPLETIONS:
            if name in wanted and (display != 'layer' or engine == 'romacs'):
                made[name] = guarded(session, name, lambda p=prompt, y=typed, d=display: completion(
                    session, ctx.fixtures / 'd5000', p, y, gui.LAYER if d == 'layer' else gui.FIDO))
    finally:
        session.stop()
    return made


def session_command(session, name, timeout):
    """Wall, UI freeze and first sight of session command NAME, the median of --runs."""
    samples, checks, detail = [], [], None
    for n in range(session.ctx.runs):
        done = session.root / f'work/{name}-{n}'
        session.ask(f'(perfbench-session-arm (quote {name}) {lisp_string(str(done))})', 120)
        time.sleep(.5)
        session.type(['(f5)'], 0, pause=timeout + 2)
        probe.wait(done.exists, timeout, f'{name} result', session.process, .01)
        seconds, block, first, _, _ = gui.parse_session_result(name, done.read_text(encoding='utf-8'))
        samples.append({'wall': seconds, 'block': block, 'first': first})
        check, detail = session.ask(f'(perfbench-session-finish (quote {name}))', 120)
        checks.append(check)
        time.sleep(.5)
    if len(set(map(str, checks))) > 1:
        raise common.Refused(f'rounds differ: {checks}')
    return {m: common.median(s[m] for s in samples) for m in ('wall', 'block', 'first')} | {
        'walls': [s['wall'] for s in samples], 'check': checks[0], 'detail': detail}


def shipped_figures(ctx, engine, inputs, wanted):
    """ENGINE's session rows WANTED, in one session as it ships."""
    repo, header = inputs
    cycle, visits = gui.SESSION_THEMES[engine]
    symbols = lambda names: f"'({' '.join(names)})"  # noqa: E731
    made, session = {}, Session(ctx, engine, shipped=True)
    try:
        session.ask(f'(progn (load {lisp_string(str(common.SESSION_LISP))} nil t t)'
                    f' (setq perfbench-session-repo {lisp_string(str(repo))}'
                    f' perfbench-session-header {lisp_string(str(header))}'
                    f' perfbench-session-cycle {symbols(cycle)} perfbench-session-visits {symbols(visits)})'
                    f' {gui.QUIET} t)')
        time.sleep(2)
        for name, command, _, timeout, _ in gui.SESSION_SHIPPED:
            if name in wanted:
                made[name] = guarded(session, name, lambda c=command, t=timeout: session_command(session, c, t))
    finally:
        session.stop()
    return made


def session_inputs(ctx):
    """A private clone of the pinned tree with src/xdisp.c changed, and the
    generated 15 MB header, as gui.session_inputs makes them."""
    repo = ctx.work / 'session-repo'
    if not repo.exists():
        subprocess.run(['git', '-c', 'core.autocrlf=false', 'clone', '-q', '--shared',
                        str(ctx.fixtures / common.TREE), str(repo)], check=True, timeout=600)
        with (repo / 'src/xdisp.c').open('a', newline='\n') as out:
            out.write('/* perfbench */\n')
    header = ctx.work / 'generated.h'
    if not header.exists():
        header.write_text(gui.generated_header(gui.HEADER_LINES), encoding='utf-8', newline='\n')
    return repo, header


def launch_figures(ctx, engine):
    """Process start to the first idle moment after startup, over --runs
    launches after one that warms the file cache."""
    walls = []
    for n in range(ctx.runs + 1):
        root, env = private_env(ctx.work, f'launch-{engine}', ctx.engine_env[engine])
        idle = root / 'idle'
        argv = launch_argv(ctx, engine, root, gui_init(engine, idle), env)
        with (root / 'editor.log').open('wb') as output:
            started = now()
            process = spawn(argv, env, root / 'work', output)
            try:
                probe.wait(idle.exists, SESSION_START, f'{engine} launch', process, .02)
                time.sleep(.2)
                stamp = float(idle.read_text(encoding='utf-8'))
            finally:
                try:
                    process.wait(30)
                except subprocess.TimeoutExpired:
                    pass
                kill_tree(process)
        if n:
            walls.append(stamp - started)
    return {'wall': common.median(walls), 'walls': walls}


def gui_rows(ctx, wanted):
    rows = []
    if 'launch to idle' in wanted:
        engines = {e: attempt(ctx, e, lambda e=e: launch_figures(ctx, e)) for e in ctx.compared}
        rows.append(row('launch to idle', 'launch', 'run', engines, 'process start to the first idle moment, '
                        'the init perfbench.py gives each engine; the first launch warms the file cache'))
    key_names = [n for n in gui.TEXT_KEYS] + [c[0] for c in gui.CODE_KEYS + gui.COMPLETIONS]
    shipped_names = [c[0] for c in gui.SESSION_SHIPPED]
    inputs = session_inputs(ctx) if any(n in wanted for n in key_names + shipped_names) else None
    if any(n in wanted for n in key_names):
        results = {e: attempt(ctx, e, lambda e=e: comparison_figures(ctx, e, inputs[0], wanted)) for e in ctx.compared}
        rows += gui_table(results, [n for n in key_names if n in wanted], 'key',
                          f'{gui.KEYS_PER_ROUND} keys a round, fed through unread-command-events; '
                          'Romacs with its own defaults off, as on Linux')
    if any(n in wanted for n in shipped_names):
        results = {e: attempt(ctx, e, lambda e=e: shipped_figures(ctx, e, inputs, wanted)) for e in ctx.compared}
        rows += gui_table(results, [n for n in shipped_names if n in wanted], 'run',
                          'each engine as it ships; F5 fed through unread-command-events; '
                          'block is the longest gap between 5 ms ticks')
    return rows


def attempt(ctx, engine, function):
    try:
        return function()
    except common.SESSION_FAILURES as error:
        ctx.log(f'gui {engine} {time.time_ns()}', traceback.format_exc())
        return {'wall': None, 'failed': f'not run: {str(error)[:200]}'}


def gui_table(results, names, unit, note):
    rows = []
    for name in names:
        engines = {}
        for engine, made in results.items():
            if made.get('failed'):
                engines[engine] = made
            elif name in made:
                engines[engine] = made[name]
        group = 'session' if unit == 'run' else 'keys'
        rows.append(row(name, group, unit, engines, note))
    return rows


# --- selection, the run and its table ------------------------------------------

def catalogue():
    """(row, areas) of every row this runner measures, in table order."""
    rows = [('startup -Q --batch', ('startup', 'batch'))]
    rows += [('launch to idle', ('startup', 'gui'))]
    rows += [(name, (*areas, 'batch')) for name, _, areas in batch.BATCH if name != 'startup -Q --batch']
    rows += [(name, (*areas, 'batch')) for name, *_, areas, _ in batch.syntax_rows()]
    rows += [(name, ('lisp', 'elisp', 'batch')) for name, _ in batch.MICRO + batch.UNCOMPILED]
    rows += [(f'elb {m}', ('lisp', 'elisp', 'elb', 'batch')) for m in common.ELB_DEFAULT]
    rows += [(c.name, ('headline', 'batch')) for c in headline.ROWS if c.operation not in headline.GUI]
    rows += [(name, ('typing', 'gui')) for name in gui.TEXT_KEYS]
    rows += [(c[0], (*c[-1], 'gui')) for c in gui.CODE_KEYS + gui.COMPLETIONS]
    rows += [(c[0], (*c[-1], 'gui')) for c in gui.SESSION_SHIPPED if c[0] not in NOT_RUN_HERE]
    return rows


def selection(only):
    """The rows ONLY's areas, names and globs pick, and whether every elb member."""
    rows = catalogue()
    if not only:
        return [n for n, _ in rows], False
    words = [w.strip() for item in only for w in item.split(',') if w.strip()]
    chosen = [n for n, areas in rows if any(w in areas or fnmatch.fnmatchcase(n, w) for w in words)]
    extra = [w for w in words if w.startswith('elb ') and w not in chosen]
    unknown = [w for w in words if not any(w in a or fnmatch.fnmatchcase(n, w) for n, a in rows) and w not in extra]
    if unknown:
        raise SystemExit(f'--only: nothing is called {unknown}')
    return chosen + extra, 'elb' in words or 'elisp' in words


def plan(ctx, wanted, every_member):
    """(label, function returning rows) of each runner a WANTED row needs, batch first."""
    steps = [(name, lambda n=name, w=workload: [batch_row(ctx, n, w)])
             for name, workload, _ in batch.BATCH if name in wanted]
    steps += [(name, lambda n=name, p=path, m=mode, o=op, w=what: [syntax_row(ctx, n, p, m, o, w)])
              for name, _, path, mode, op, _, what in batch.syntax_rows() if name in wanted]
    steps += [('micro', lambda: micro_rows(ctx, wanted)), ('uncompiled', lambda: uncompiled_rows(ctx, wanted))]
    if every_member or any(w.startswith('elb ') for w in wanted):
        steps.append(('elb', lambda: elb_rows(ctx, wanted, every_member)))
    steps += [(case.name, lambda c=case: [headline_row(ctx, c)]) for case in headline.ROWS if case.name in wanted]
    steps.append(('gui', lambda: gui_rows(ctx, wanted)))
    return steps


def machine():
    """What the run ran on."""
    import winreg  # noqa: PLC0415 -- Windows only
    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r'HARDWARE\DESCRIPTION\System\CentralProcessor\0') as key:
        cpu = winreg.QueryValueEx(key, 'ProcessorNameString')[0].strip()

    class Memory(ctypes.Structure):
        _fields_ = [('length', ctypes.c_ulong), ('load', ctypes.c_ulong), *[(f, ctypes.c_ulonglong) for f in (
            'total', 'avail', 'page_total', 'page_avail', 'virtual_total', 'virtual_avail', 'extended')]]

    class Power(ctypes.Structure):
        _fields_ = [('ac', ctypes.c_ubyte), ('flag', ctypes.c_ubyte), ('percent', ctypes.c_ubyte),
                    ('saver', ctypes.c_ubyte), ('life', ctypes.c_ulong), ('full', ctypes.c_ulong)]
    memory, power = Memory(), Power()
    memory.length = ctypes.sizeof(Memory)
    ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(memory))
    ctypes.windll.kernel32.GetSystemPowerStatus(ctypes.byref(power))
    return {'cpu': cpu, 'threads': os.cpu_count(), 'ram_gib': round(memory.total / 2**30, 1),
            'ram_free_gib': round(memory.avail / 2**30, 1), 'os': platform.platform(), 'on_ac_power': power.ac == 1,
            'engine_path': windows_path()}


ABOUT = ('(princ (format "PERFBENCH-ENGINE %S\\n" (list emacs-version system-configuration'
         ' (and (fboundp (quote native-comp-available-p)) (native-comp-available-p) t)'
         ' (perfbench-windows-resolution))))\n')


def engine_facts(ctx, engine):
    """ENGINE's version, configuration, native compilation, clock step, its
    executable's SHA-256 and the C grammar it loads."""
    about = ctx.work / 'about.el'
    about.write_text(f'(load {lisp_string(str(common.LOADED_LISP))} nil t)\n(load {lisp_string(str(WINDOWS_LISP))} nil t)\n'
                     + ABOUT + f'(princ "PERFBENCH-GRAMMAR ")\n{common.treesit_grammars.PROBE.format(language="c")}\n',
                     encoding='utf-8')
    try:
        text = run_capture([ctx.exe[engine], '-Q', '--batch', '-l', about.as_posix()], ctx.env[engine], ctx.work, 300)[0]
    except common.Refused as error:
        text = str(error)
    facts = {'path': ctx.exe[engine], 'sha256': hashlib.sha256(Path(ctx.exe[engine]).read_bytes()).hexdigest()}
    for line in text.splitlines():
        if line.startswith('PERFBENCH-ENGINE '):
            version, configuration, native, step = probe.read_sexp(line[len('PERFBENCH-ENGINE '):])
            facts |= {'version': version, 'configuration': configuration, 'native_comp': bool(native), 'clock_step': step}
        elif line.startswith('PERFBENCH-GRAMMAR '):
            facts['c_grammar'] = line[len('PERFBENCH-GRAMMAR '):].strip()
    return facts


def save(run_dir, results):
    (run_dir / 'results.json').write_text(json.dumps(results, indent=1, default=str) + '\n', encoding='utf-8')
    (run_dir / 'table.md').write_text(table(results), encoding='utf-8', newline='\n')


def run(args):
    wanted, every = selection(args.only)
    out = Path(args.out).resolve()
    run_dir = out / time.strftime('%Y%m%dT%H%M%SZ', time.gmtime())
    run_dir.mkdir(parents=True)
    ctx = Context(args, run_dir)
    pins = json.loads((ctx.fixtures / 'pins.json').read_text(encoding='utf-8'))
    results = {'meta': {'started': run_dir.name, 'runs': args.runs, 'only': args.only, 'machine': machine(),
                        'gc_cons_threshold': args.gc_cons_threshold,
                        'fixtures': pins, 'engines': {e: engine_facts(ctx, e) for e in ctx.compared},
                        'not_run_here': NOT_RUN_HERE},
               'rows': [], 'skipped': []}
    print(f'perfbench_windows -> {run_dir}', flush=True)
    for e in ctx.compared:  # one start each, untimed, so no engine pays for a cold file cache
        try:
            ctx.batch(e, 'startup')
        except common.Refused as error:
            print(f'  {e}: warm-up failed: {error}', flush=True)
    began = time.time()
    try:
        for label, function in plan(ctx, set(wanted), every):
            started = time.time()
            try:
                made = function()
            except Exception as error:  # noqa: BLE001 -- one runner's failure is reported, the rest still run
                results['skipped'].append(f'{label}: {error}')
                ctx.log(f'{label} error', traceback.format_exc())
                print(f'  {label}: not run: {error}', flush=True)
                continue
            results['rows'] += made
            if made:
                print(f'  {label}: {time.time() - started:.0f}s', flush=True)
            save(run_dir, results)
    finally:
        results['meta']['seconds'] = round(time.time() - began)
        results['meta']['machine_end'] = machine()
        save(run_dir, results)
        if not args.keep:
            shutil.rmtree(ctx.work, ignore_errors=True)
    print(table(results))
    return 0


def duration(value):
    if value is None:
        return 'TBD'
    for limit, unit, scale in ((1, 's', 1), (1e-3, 'ms', 1e3), (1e-6, 'µs', 1e6)):
        if abs(value) >= limit:
            return f'{value * scale:.3g} {unit}'
    return f'{value * 1e9:.3g} ns'


def speedup(other, romacs):
    """OTHER's time over Romacs's, as upstream's tables print it: bold where
    Romacs is faster."""
    if not other or not romacs or other <= 0 or romacs <= 0:
        return '\u2014'
    ratio = other / romacs
    text = f'{ratio:.2f}\u00d7' if ratio < 1 else f'{ratio:.1f}\u00d7' if ratio < 10 else f'{ratio:,.0f}\u00d7'
    return f'**{text}**' if ratio >= 1.05 else text


SECTIONS = (
    ('Interactive responsiveness and session operations (GUI)', ('launch', 'session', 'keys')),
    ('Large-file I/O and bulk operations (batch)', ('headline',)),
    ('Syntax, font-lock, search and everyday batch commands', ('batch', 'syntax')),
    ('Lisp call paths, primitives and uncompiled code', ('micro',)),
    ('Pure-Lisp compute: GNU ELPA elisp-benchmarks 1.16', ('elb',)),
)


def wall(r, engine):
    return (r['engines'].get(engine) or {}).get('wall')


def row_line(r, engines):
    cells = []
    for engine in engines:
        figure = r['engines'].get(engine)
        text = duration(figure.get('wall')) if figure else '\u2014'
        if figure and figure.get('block') is not None:
            text += f' (freeze {duration(figure["block"])})'
        cells.append(text)
    ratios = [speedup(wall(r, e), wall(r, 'romacs')) for e in engines if e != 'romacs']
    return f'| {r["row"]} | ' + ' | '.join(cells + ratios) + ' |'


# A failure whose cause is a known gap of the port, by a phrase of its
# message: what the table says instead of the message (results.json keeps it).
KNOWN_GAPS = {
    'process input file: No such file or directory, /dev/null':
        'TBD, synchronous processes (call-process) are not ported to Windows yet',
    'Windows has no user or group numbers':
        'TBD, Org asks for user-uid, which the port does not answer on Windows yet',
    'native stack exhausted during Lisp evaluation':
        'crashed: its evaluator thread ran out of native stack in a long loop of Lisp loaded from source, '
        'a Windows defect this benchmark found',
    '(perfbench-session-arm (quote theme-cycle)':
        'not run: loading the themes it cycles through failed ("Cannot open load file")',
    "thread 'romacs-evaluator'":
        'crashed: its evaluator thread overflowed its native stack, a Windows defect this benchmark found',
}


def row_note(r):
    """R's note, each failure of a known gap said as its gap."""
    note = r.get('note') or ''
    for engine, figure in r['engines'].items():
        failed = figure.get('failed') or ''
        reason = next((why for phrase, why in KNOWN_GAPS.items() if phrase in failed), None)
        if reason:
            note = note.replace(f'{NAMES[engine]}: {failed}', f'{NAMES[engine]}: {reason}')
    return note


def notes(rows):
    """One line per distinct note, naming the rows that share it."""
    shared = {}
    for r in rows:
        if row_note(r):
            shared.setdefault(row_note(r), []).append(r['row'])
    lines = []
    for note, names in shared.items():
        named = ', '.join(names) if len(names) < 4 else f'{", ".join(names[:3])} and {len(names) - 3} more'
        lines.append(f'- {named}: {note}')
    return lines


def table(results):
    """The run's rows as Markdown sections, Romacs against each other engine,
    its largest wins over GNU first in each, then what Windows cannot run yet."""
    rows = results['rows']
    out = []
    for title, groups in SECTIONS:
        mine = [r for r in rows if r['group'] in groups]
        if not mine:
            continue
        engines = [e for e in ('romacs', 'gnu', 'gnu_native', 'neomacs') if any(e in r['engines'] for r in mine)]
        head = ['Workload', *[NAMES[e] for e in engines], *[f'vs {NAMES[e]}' for e in engines if e != 'romacs']]
        ratio = lambda r: (wall(r, 'gnu') / wall(r, 'romacs')) if wall(r, 'gnu') and wall(r, 'romacs') else -1  # noqa: E731
        out += [f'### {title}', '', '| ' + ' | '.join(head) + ' |', '| --- |' + ' ---: |' * (len(head) - 1)]
        out += [row_line(r, engines) for r in sorted(mine, key=ratio, reverse=True)]
        out += [''] + notes(mine) + ['']
    tbd = results['meta'].get('not_run_here', {})
    if tbd:
        out += ['### Not measured on Windows yet', '', '| Workload | Romacs | GNU Emacs | Neomacs | Why |',
                '| --- | ---: | ---: | ---: | --- |']
        out += [f'| {name} | TBD | TBD | TBD | {reason} |' for name, reason in tbd.items()] + ['']
    return '\n'.join(out)


# --- fixtures -------------------------------------------------------------------

def make_fixtures(args):
    """The pinned inputs beside DIR/emacs-45b0f769, checked against the pins."""
    out = Path(args.out).resolve()
    tree = out / common.TREE
    for path, digest in common.PINNED.items():
        found = hashlib.sha256((tree / path).read_bytes()).hexdigest()
        if found != digest:
            raise SystemExit(f'{tree / path} is not the pinned file: {found}')
    head = subprocess.run(['git', 'log', '-1', '--format=%H %s'], cwd=tree, check=True, capture_output=True,
                          text=True).stdout.strip()
    pins = {'tree': common.TREE, 'tree_commit': head, 'pinned_files': common.PINNED}
    d5000 = out / 'd5000'
    if not d5000.exists():
        d5000.mkdir()
        for n in range(common.DIR_FILES):
            path = d5000 / f'file-{n:04}.txt'
            path.write_bytes(b'x\n')
            os.utime(path, (common.DIR_MTIME, common.DIR_MTIME))
    pins['d5000_matches'] = common.directory_manifest(d5000) == common.EXPECTED_D5000
    corpus = headline.corpus(tree)
    pins |= {'corpus_sha256': hashlib.sha256(corpus).hexdigest(), 'corpus_bytes': len(corpus),
             'corpus_matches_pin': hashlib.sha256(corpus).hexdigest() == headline.CORPUS_SHA}
    work = out / 'headline'
    work.mkdir(exist_ok=True)
    (work / 'mixed.txt').write_bytes(corpus)
    (work / 'typing.txt').write_bytes(corpus[:headline.TYPING_BYTES])
    (work / 'large.el').write_bytes((tree / 'lisp/subr.el').read_bytes() * headline.LISP_COPIES
                                    + b';; End of the generated fixture.')
    if args.elb:
        version, _, digest, _ = common.ELB
        data = Path(args.elb).read_bytes()
        if hashlib.sha256(data).hexdigest() != digest:
            raise SystemExit(f'{args.elb} does not match the pinned elisp-benchmarks {version}')
        (out / 'elb').mkdir(exist_ok=True)
        (out / 'elb' / f'elisp-benchmarks-{version}.tar').write_bytes(data)
        pins['elb'] = f'{version} {digest}'
    (out / 'pins.json').write_text(json.dumps(pins, indent=1) + '\n', encoding='utf-8')
    print(json.dumps(pins, indent=1))
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest='command', required=True)
    made = commands.add_parser('fixtures')
    made.add_argument('--out', required=True)
    made.add_argument('--elb')
    running = commands.add_parser('run')
    running.add_argument('--fixtures', required=True)
    running.add_argument('--out', required=True)
    for engine in ENGINES:
        running.add_argument(f'--{engine}')
    running.add_argument('--grammars', help='the C grammar DLL GNU and Neomacs load (libtree-sitter-c.dll)')
    running.add_argument('--only', nargs='+')
    running.add_argument('--runs', type=int, default=3)
    running.add_argument('--gc-cons-threshold', type=int,
                         help="set every engine's gc-cons-threshold in batch rows (default: each engine's own)")
    running.add_argument('--keep', action='store_true')
    shown = commands.add_parser('table')
    shown.add_argument('results')
    args = parser.parse_args(argv)
    if args.command == 'fixtures':
        return make_fixtures(args)
    if args.command == 'table':
        print(table(json.loads(Path(args.results).read_text(encoding='utf-8'))))
        return 0
    if not args.romacs:
        raise SystemExit('run needs --romacs')
    return run(args)


if __name__ == '__main__':
    sys.exit(main())
