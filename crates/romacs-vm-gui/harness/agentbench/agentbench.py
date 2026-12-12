#!/usr/bin/env python3
"""Browser tools for agents, side by side: the Romacs browser_* tools
against Playwright MCP and Chrome DevTools MCP, on one task set.

Each task runs as its own `claude -p' session per arm, model and run,
with built-in tools off, only that arm's MCP server and its browser
automation tools, a fixed effort, one generic system prompt that names no
tool, and the task's answer schema as structured output (`--json-schema').
The answer is graded by the task's checks (scoring.py).  Arms take turns
(round robin, rotated per task and run); each session waits for the load
to be at most --max-load, and a wall time measured above it is refused.
A harness error (tools other than the arm's, a usage limit, a login)
stops the run.  Results go to OUT/<lisp commit>/<UTC time>/ as
results.json and table.md, with each session's transcript.

usage: agentbench.py [--tasks DIR] [--arms romacs,playwright,chrome-devtools]
                     [--models claude-opus-5-5,...] [--runs 3] [--only ID,...]
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))
REPO = HERE.parents[3]
sys.path.insert(0, str(REPO / 'tools/lib'))

import headless  # noqa: E402

import arms as arms_lib  # noqa: E402
from fixture_server import FixtureServer  # noqa: E402
import report  # noqa: E402
import session  # noqa: E402
import tasks_lib  # noqa: E402

SYSTEM = ('You are an agent doing one web task with the browser tools you have; they are your only tools. '
          'Stay read-only on the web except where the task asks otherwise: no logging in, no posting. '
          'Use as few tool calls as you need. When you are done, give your answer as the structured output; '
          'if you could not do the task, say so in the answer rather than guessing.')
ARMS = ('romacs', 'playwright', 'chrome-devtools')
HELD_OUT = HERE / 'tasks'
WORK = Path(os.environ.get('ROMACS_AGENTBENCH_WORK', '~/.cache/romacs-agentbench/work')).expanduser()
HARNESS_ERRORS_IN_A_ROW = 2


class Abort(Exception):
    """The run cannot go on: its reason."""


def now():
    return time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())


def wait_for_load(max_load, seconds=600):
    """Wait until the load is at most MAX_LOAD."""
    deadline = time.time() + seconds
    while (load := session.load()) > max_load:
        if time.time() > deadline:
            raise Abort(f'load {load:.1f} stayed above {max_load} for {seconds}s')
        print(f'  load {load:.1f} > {max_load}, waiting', flush=True)
        time.sleep(15)


def parse_args(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--tasks', default=str(HELD_OUT), help='task set directory (tasks.json, fixtures/)')
    p.add_argument('--only', help='task ids, comma separated')
    p.add_argument('--limit', type=int, help='the first N tasks')
    p.add_argument('--arms', default=','.join(ARMS))
    p.add_argument('--models', default='claude-opus-5-5')
    p.add_argument('--effort', default='high', choices=('low', 'medium', 'high', 'xhigh', 'max'))
    p.add_argument('--runs', type=int, default=3)
    p.add_argument('--timeout', type=int, default=300, help='seconds per session')
    p.add_argument('--max-load', type=float, default=8.0)
    p.add_argument('--load-wait', type=int, default=600,
                   help='seconds to wait for the load before a session before stopping the run')
    p.add_argument('--romacs', help='the installed Romacs launcher')
    p.add_argument('--lisp', default=str(REPO / 'lisp'), help='the Lisp tree the Romacs arm loads')
    p.add_argument('--out', default=os.environ.get('ROMACS_AGENTBENCH_OUT', '~/.cache/claude-scratch/agentbench'))
    return p.parse_args(argv)


def select_tasks(args):
    tasks = tasks_lib.load(args.tasks)
    if args.only:
        wanted = args.only.split(',')
        unknown = set(wanted) - {t['id'] for t in tasks}
        if unknown:
            raise SystemExit(f'agentbench: no tasks {sorted(unknown)}')
        tasks = [t for t in tasks if t['id'] in wanted]
    if args.limit:
        tasks = tasks[:args.limit]
    if not tasks:
        raise SystemExit('agentbench: no tasks')
    return tasks


def tree_sha256(directory):
    """One SHA-256 over tasks.json and every fixture, names and bytes."""
    digest = hashlib.sha256()
    for path in sorted([directory / 'tasks.json', *(directory / 'fixtures').rglob('*')]):
        if path.is_file():
            digest.update(str(path.relative_to(directory)).encode() + b'\0' + path.read_bytes() + b'\0')
    return digest.hexdigest()


def host():
    cpu = next((line.split(':', 1)[1].strip() for line in Path('/proc/cpuinfo').read_text().splitlines()
                if line.startswith('model name')), platform.processor())
    release = dict(line.split('=', 1) for line in Path('/etc/os-release').read_text().splitlines() if '=' in line)
    return {'cpu': cpu, 'threads': os.cpu_count(), 'os': release.get('PRETTY_NAME', '').strip('"'),
            'kernel': platform.release(),
            'memory_gb': round(os.sysconf('SC_PAGE_SIZE') * os.sysconf('SC_PHYS_PAGES') / 2**30)}


def build_meta(args, tasks, arms):
    directory = Path(args.tasks).resolve()
    romacs = next((a for a in arms if a.name == 'romacs'), None)
    commit = romacs.version['lisp_commit'] if romacs else arms_lib.git(REPO, 'rev-parse', 'HEAD')
    return {'commit': commit, 'task_set': 'held-out' if directory == HELD_OUT else str(directory),
            'tasks_dir': str(directory), 'tasks_sha256': tree_sha256(directory),
            'tasks_commit': arms_lib.git(directory, 'log', '-1', '--format=%H', '--', '.') or None,
            'tasks_dirty': bool(arms_lib.git(directory, 'status', '--porcelain', '--', '.')),
            'tasks': [t['id'] for t in tasks], 'only': args.only, 'limit': args.limit,
            'arm_names': [a.name for a in arms], 'models': args.models.split(','), 'effort': args.effort,
            'runs': args.runs, 'timeout': args.timeout, 'max_load': args.max_load,
            'load_wait': args.load_wait, 'system_prompt': SYSTEM,
            'claude': subprocess.run(['claude', '--version'], capture_output=True, text=True).stdout.strip(),
            'host': host(), 'arms': {a.name: a.meta() for a in arms}, 'started': now()}


def schedule_runs(args, tasks, arms):
    """Every (run, task, model, arm) in turn: arms round robin, rotated
    per task and run."""
    for run in range(args.runs):
        for index, task in enumerate(tasks):
            for model in args.models.split(','):
                turn = (run + index) % len(arms)
                for arm in arms[turn:] + arms[:turn]:
                    yield run, task, model, arm


def run_sessions(args, tasks, arms, server, fixtures, run_dir, meta, sessions):
    settings = {'effort': args.effort, 'timeout': args.timeout, 'system': SYSTEM}
    in_a_row = 0
    for run, task, model, arm in schedule_runs(args, tasks, arms):
        wait_for_load(args.max_load, args.load_wait)
        arm.reset()
        name = f'{run}-{task["id"]}-{model}-{arm.name}'
        try:
            record = session.run(arm, model, task, server, fixtures, settings, run_dir / 'transcripts' / f'{name}.jsonl')
        finally:
            arm.end()
        record['run'] = run
        sessions.append(record)
        write(run_dir, meta, sessions)
        print(f'  {name}: {record["status"]} {record["calls"]} calls {record["wall"]:.0f}s'
              f'{"" if record["status"] == "ok" else " - " + record["why"][:160]}', flush=True)
        for problem in ('violations', 'leftovers'):
            if record[problem]:
                raise Abort(f'{name}: {problem}: {record[problem]}')
        in_a_row = in_a_row + 1 if record['status'] == 'harness-error' else 0
        if record['tools_problem'] or in_a_row >= HARNESS_ERRORS_IN_A_ROW:
            raise Abort(f'{name}: harness error: {record["why"]}')


def run_benchmark(args):
    if not args.romacs and 'romacs' in args.arms.split(','):
        args.romacs = str(headless.installed_bin(os.environ) / 'romacs')
    tasks = select_tasks(args)
    wait_for_load(args.max_load, args.load_wait)
    before = session.snapshot()
    WORK.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix='ab-', dir=WORK))
    fixtures = Path(args.tasks).resolve() / 'fixtures'
    server = FixtureServer(fixtures)
    arms = arms_lib.make(args.arms.split(','), args.romacs, args.lisp)
    sessions, failed = [], None
    try:
        for arm in arms:
            print(f'agentbench: starting {arm.name}', flush=True)
            arm.start(server.base, work)
        meta = build_meta(args, tasks, arms)
        run_dir = Path(args.out).expanduser() / meta['commit'][:12] / time.strftime('%Y%m%dT%H%M%SZ', time.gmtime())
        (run_dir / 'transcripts').mkdir(parents=True)
        print(f'agentbench {meta["commit"][:12]}: {len(tasks)} tasks x {len(arms)} arms x {len(meta["models"])} '
              f'models x {args.runs} runs -> {run_dir}', flush=True)
        try:
            run_sessions(args, tasks, arms, server, fixtures, run_dir, meta, sessions)
        except Abort as error:
            meta['aborted'] = failed = str(error)
    finally:
        for arm in arms:
            arm.close()
        server.close()
        shutil.rmtree(work, ignore_errors=True)
    meta['finished'] = now()
    meta['leaks'] = session.leaks(before)
    meta['resolved_models'] = sorted({s['resolved_model'] for s in sessions if s.get('resolved_model')})
    write(run_dir, meta, sessions)
    print(report.full(json.loads((run_dir / 'results.json').read_text())))
    print(f'agentbench: {run_dir}{"; stopped: " + failed if failed else ""}'
          f'{"; leaks: " + ", ".join(meta["leaks"]) if meta["leaks"] else ""}')
    return 1 if failed or meta['leaks'] else 0


def write(run_dir, meta, sessions):
    data = {'meta': meta, 'sessions': sessions}
    (run_dir / 'results.json').write_text(json.dumps(data, indent=1))
    (run_dir / 'table.md').write_text(report.full(data))


def main(argv=None):
    return run_benchmark(parse_args(argv))


if __name__ == '__main__':
    sys.exit(main())
