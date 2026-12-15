#!/usr/bin/env python3
"""Instructions per record of an agent stream through the record path
(stream.el), Romacs against the pinned GNU, in batch.

  run.py ENGINE [--journal FILE] [--pace fast|real] [--noface] [--reps R]

ENGINE is `gnu' (ROMACS_GNU_ORACLE) or a Romacs binary (its runtime
ROMACS_RUNTIME_ROOT, default this tree).  GNU counts its whole process,
instructions:u, N records minus 0; Romacs its evaluating thread
(`romacs-instructions') over the run, as its whole-process count moves by
millions a record between runs.  Median of R.

GNU runs the agents module from a copy of lisp/agents and the romacs-*
files of lisp/, byte-compiled there (--work), with gnu-shims.el.  Its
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
    """WORK/lisp: lisp/agents and the romacs-* files and keymap-popup of
    lisp/, byte-compiled by GNU; made again when a source is newer."""
    lisp = work / 'lisp'
    root = TREE / 'lisp'
    sources = [path for path in root.rglob('*.el')
               if path.is_relative_to(root / 'agents') or path.name == 'keymap-popup.el'
               or re.search(r"^\(provide 'romacs-", path.read_text(errors='replace'), re.M)]
    stamp = max(p.stat().st_mtime for p in sources)
    if lisp.is_dir() and (lisp / '.built').exists() and (lisp / '.built').stat().st_mtime >= stamp:
        return lisp
    lisp.mkdir(parents=True, exist_ok=True)
    for path in sources:
        shutil.copy(path, lisp / path.name)
    compile_all = ('(progn (require \'bytecomp) (setq byte-compile-warnings nil)'
                   ' (dolist (f (directory-files "." nil "\\\\.el\\\\\'"))'
                   ' (condition-case e (byte-compile-file f) (error (message "FAIL %s %S" f e)))))')
    r = subprocess.run([gnu, '-Q', '--batch', '-L', '.', '-l', str(HERE / 'gnu-shims.el'), '--eval', compile_all],
                       cwd=lisp, env=env_gnu(work), capture_output=True, text=True, timeout=1800)
    compiled = len(list(lisp.glob('*.elc')))
    if compiled < len(sources) * 9 // 10:
        raise SystemExit(f'GNU compiled {compiled} of {len(sources)} files:\n{r.stderr[-2000:]}')
    (lisp / '.built').touch()
    return lisp


def env_gnu(work):
    home = work / 'home-gnu'
    home.mkdir(parents=True, exist_ok=True)
    return {'PATH': '/usr/bin:/bin', 'HOME': str(home), 'XDG_STATE_HOME': str(home / 'state'),
            'LANG': 'C.UTF-8', 'TMPDIR': tempfile.gettempdir()}


def command(args, limit):
    loads = f'(load "{HERE}/stream.el")' + (f' (load "{HERE}/noface.el")' if args.noface else '')
    form = f'(progn {loads} (agent-stream-batch "{args.journal}" "{args.pace}" {limit}))'
    if args.engine == 'gnu':
        return [args.gnu, '-Q', '--batch', '-L', str(args.lisp), '-L', str(HERE), '-l', str(HERE / 'gnu-shims.el'),
                '--eval', form], env_gnu(args.work)
    home = args.work / 'home-romacs'
    env = {'PATH': '/usr/bin:/bin', 'HOME': str(home), 'XDG_CONFIG_HOME': f'{home}/config',
           'XDG_CACHE_HOME': f'{home}/cache', 'XDG_DATA_HOME': f'{home}/data', 'XDG_STATE_HOME': f'{home}/state',
           'TMPDIR': tempfile.gettempdir(), 'LANG': 'C.UTF-8', 'ROMACS_GC_WORKERS': '1',
           'ROMACS_RUNTIME_ROOT': os.environ.get('ROMACS_RUNTIME_ROOT', str(TREE))}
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
