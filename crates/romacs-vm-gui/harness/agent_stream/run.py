#!/usr/bin/env python3
"""Instructions per record of an agent stream through the record path
(stream.el), Romacs against the pinned GNU, in batch.

  run.py ENGINE [--journal FILE] [--pace fast|real] [--noface] [--reps R]

ENGINE is `gnu' (ROMACS_GNU_ORACLE) or a Romacs binary (its runtime
ROMACS_RUNTIME_ROOT, default this tree).  GNU counts its whole process,
instructions:u, N records minus 0; Romacs its evaluating thread
(`romacs-instructions') over the run, as its whole-process count moves by
millions a record between runs.  Median of R.

GNU byte-compiles the agents module and the libraries stream.el loads
in a fresh copy under --work, with gnu-shims.el.  Its
Markdown reader is Romacs's Rust, so a GNU row needs --noface, which
stubs it on both engines: compare GNU with Romacs --noface.
"""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import statistics
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
TREE = HERE.parents[3]


def gnu_tree(work, gnu):
    """Stage Romacs libraries without shadowing GNU's own Lisp."""
    lisp = work / 'lisp'
    lisp.mkdir()
    root = TREE / 'lisp'
    agents = []
    for path in root.rglob('*.el'):
        if path.is_relative_to(root / 'agents'):
            agents.append(path.name)
        elif not (path.name.startswith('romacs-') or path.name == 'keymap-popup.el'):
            continue
        if (lisp / path.name).exists():
            raise SystemExit(f'Duplicate GNU stream library: {path.name}')
        shutil.copy(path, lisp)
    argv = [gnu, '-Q', '--batch', '-L', '.', '-l', HERE / 'gnu-shims.el',
            '-l', HERE / 'stream.el', '-f', 'agent-stream--compile', *sorted(agents)]
    r = subprocess.run(argv, cwd=lisp, env=environment(work, 'gnu'), capture_output=True, text=True, timeout=1800)
    if r.returncode:
        raise SystemExit(f'GNU byte compilation failed:\n{r.stderr}')
    return lisp


def environment(work, engine):
    root = TREE if engine == 'gnu' else Path(os.environ.get('ROMACS_RUNTIME_ROOT', TREE))
    home = work / ('home-gnu' if engine == 'gnu' else 'home-romacs')
    env = {'PATH': '/usr/bin:/bin', 'HOME': str(home), 'LANG': 'C.UTF-8', 'TMPDIR': str(work),
           'ROMACS_RUNTIME_ROOT': str(root), 'ROMACS_LISP_DIR': str(root / 'lisp'), 'ROMACS_GC_WORKERS': '1'}
    if 'ROMACS_GNU_SOURCE' in os.environ:
        env['ROMACS_GNU_SOURCE'] = os.environ['ROMACS_GNU_SOURCE']
    for name in ('CONFIG_HOME', 'DATA_HOME', 'CACHE_HOME', 'STATE_HOME', 'RUNTIME_DIR'):
        directory = home / name.lower()
        directory.mkdir(mode=0o700, parents=True, exist_ok=True)
        env['XDG_' + name] = str(directory)
    return env


def command(args, limit):
    env = environment(args.work, args.engine)
    loads = f'(load "{HERE}/stream.el")' + (f' (load "{HERE}/noface.el")' if args.noface else '')
    form = f'(progn {loads} (agent-stream-batch "{args.journal}" "{args.pace}" {limit}))'
    if args.engine == 'gnu':
        return [args.gnu, '-Q', '--batch', '-L', str(args.lisp), '-L', str(HERE), '-l', str(HERE / 'gnu-shims.el'),
                '--eval', form], env
    return [args.engine, '-Q', '--batch', '--eval', form], env


def measure(args, limit):
    argv, env = command(args, limit)
    r = subprocess.run(['perf', 'stat', '-x,', '-e', 'instructions:u', *argv], env=env, capture_output=True,
                       text=True, timeout=1800, stdin=subprocess.DEVNULL)
    line = re.search(r'^AGENT-STREAM (.*)$', r.stdout + r.stderr, re.M)
    if r.returncode or not line:
        raise SystemExit(f'{args.engine} limit {limit}: exit {r.returncode}\n{(r.stdout + r.stderr)[-2000:]}')
    whole = next(int(f.split(',')[0]) for f in r.stderr.splitlines() if ',instructions' in f)
    evaluated = re.search(r':eval-instructions (\d+)', line[1])
    return whole, int(evaluated[1]) if evaluated else None, line[1]


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('engine')
    p.add_argument('--journal', type=Path, default=HERE / 'claude.jsonl')
    p.add_argument('--pace', choices=('fast', 'real'), default='fast')
    p.add_argument('--noface', action='store_true')
    p.add_argument('--reps', type=int, default=3)
    p.add_argument('--gnu', default=os.environ.get('ROMACS_GNU_ORACLE'))
    p.add_argument('--work', type=Path, default=Path.home() / '.cache/romacs/agent_stream')
    args = p.parse_args()
    args.journal = args.journal.resolve()
    if args.engine == 'gnu':
        if not args.gnu:
            p.error('gnu needs ROMACS_GNU_ORACLE or --gnu')
        if not args.noface:
            p.error('GNU has no Markdown reader: run it with --noface')
    args.work.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=args.work.resolve()) as work:
        args.work = Path(work)
        run(args)


def run(args):
    if args.engine == 'gnu':
        args.lisp = gnu_tree(args.work, args.gnu)
    records = sum(1 for _ in args.journal.open())
    per, last = [], None
    for _ in range(args.reps):
        if args.engine == 'gnu':
            base, _, _ = measure(args, 0)
            whole, _, last = measure(args, 'nil')
            per.append((whole - base) / records)
        else:
            _, evaluated, last = measure(args, 'nil')
            per.append(evaluated / records)
    print(json.dumps({'engine': 'gnu' if args.engine == 'gnu' else os.path.basename(args.engine),
                      'journal': args.journal.name, 'pace': args.pace, 'noface': args.noface, 'records': records,
                      'instructions_per_record': round(statistics.median(per)), 'runs': [round(x) for x in per],
                      'counter': 'whole process, N minus 0' if args.engine == 'gnu' else 'evaluating thread'}))
    print('last:', last)


if __name__ == '__main__':
    main()
