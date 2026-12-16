#!/usr/bin/env python3
"""Write an agentbench run's tables into the benchmark docs.

The wins table goes between `<!-- agentbench-wins-begin -->' and
`<!-- agentbench-wins-end -->'. The full table (every arm, task, loss and
failed session) goes between `<!-- agentbench-full-begin -->' and
`<!-- agentbench-full-end -->'. By default, look for each block in
doc/benchmarks.md and the harness README. Print any block no file has.

It refuses a run that is not whole and clean: --only or --limit, fewer
than the three arms or than 3 runs, another task set than the held-out
one, a dirty task or Lisp tree, a Romacs binary built from another commit
than its Lisp, a stopped run, a harness error, a process outside its
session's HOME, one left after its session, or a leak.

usage: readme.py RUN [FILE...]   RUN: a results.json or its directory
       readme.py RUN --print     both tables on standard output, what
                                 would refuse them on standard error
"""
import json
from pathlib import Path
import re
import sys

import report

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[3]
DEFAULT_FILES = (REPO / 'doc/benchmarks.md', REPO / 'crates/romacs-vm-gui/harness/README.md')
BLOCKS = {'wins': ('<!-- agentbench-wins-begin -->', '<!-- agentbench-wins-end -->'),
          'full': ('<!-- agentbench-full-begin -->', '<!-- agentbench-full-end -->')}
ARMS = ('romacs', 'playwright', 'chrome-devtools')
RERUN = ('python3 -B crates/romacs-vm-gui/harness/agentbench/agentbench.py',
         'python3 -B crates/romacs-vm-gui/harness/agentbench/readme.py OUT/COMMIT/TIME')


def refusals(data):
    """Why DATA's tables may not go in the benchmark docs (empty when they may)."""
    meta, sessions = data['meta'], data['sessions']
    found = []
    if meta.get('only') or meta.get('limit'):
        found.append(f'a partial run (--only {meta.get("only")}, --limit {meta.get("limit")})')
    if sorted(meta.get('arm_names', meta['arms'])) != sorted(ARMS):
        found.append(f'arms {list(meta["arms"])}, not all three')
    if meta.get('runs', 0) < 3:
        found.append(f'{meta.get("runs")} runs, fewer than 3')
    if meta.get('task_set') != 'held-out':
        found.append(f'task set {meta.get("task_set")}, not the held-out one')
    if meta.get('tasks_dirty'):
        found.append('the task tree had uncommitted changes')
    romacs = meta['arms'].get('romacs', {})
    if romacs.get('lisp_dirty'):
        found.append('the Lisp tree had uncommitted changes')
    if romacs and romacs.get('binary_commit') != romacs.get('lisp_commit'):
        found.append(f'the Romacs binary {romacs.get("binary_commit")} is not the Lisp commit {romacs.get("lisp_commit")}')
    if meta.get('aborted') or not meta.get('finished'):
        found.append(f'the run stopped: {meta.get("aborted", "unfinished")}')
    if meta.get('leaks'):
        found.append(f'leaks: {meta["leaks"]}')
    errors = [s for s in sessions if s['status'] == 'harness-error']
    if errors:
        found.append(f'{len(errors)} harness errors')
    for key in ('tools_problem', 'violations', 'leftovers'):
        bad = [s for s in sessions if s.get(key)]
        if bad:
            found.append(f'{len(bad)} sessions with {key}')
    return found


def provenance(data):
    meta = data['meta']
    return (f'Measured {meta.get("started", "")[:10]}: {len(meta["tasks"])} held-out tasks, {meta["runs"]} runs per '
            f'arm, each its own `claude -p` session. Rerun: `{RERUN[0]}`, then `{RERUN[1]}`.')


def bodies(data):
    head = '\n'.join(report.header(data))
    return {'wins': f'{provenance(data)}\n\n{head}\n\n{report.wins(data)}'.rstrip(),
            'full': f'{provenance(data)}\n\n{report.full(data)}'.rstrip()}


def replace(text, block, body):
    begin, end = BLOCKS[block]
    pattern = re.compile(rf'^{re.escape(begin)}\n.*?^{re.escape(end)}$', re.S | re.M)
    return pattern.sub(lambda _: f'{begin}\n{body}\n{end}', text)


def load(run):
    path = Path(run).expanduser()
    return json.loads((path / 'results.json' if path.is_dir() else path).read_text())


def main(argv):
    if not argv or argv[0] in ('-h', '--help'):
        raise SystemExit(__doc__)
    data, rest = load(argv[0]), argv[1:]
    refused = refusals(data)
    made = bodies(data)
    if rest == ['--print']:
        for reason in refused:
            print(f'readme: would refuse: {reason}', file=sys.stderr)
        print(made['wins'] + '\n\n' + made['full'])
        return 0
    if refused:
        raise SystemExit('readme: refused: ' + '; '.join(refused))
    paths = [Path(p) for p in rest] or list(DEFAULT_FILES)
    texts = {p: p.read_text() for p in paths}
    for block, body in made.items():
        path = next((p for p in paths if BLOCKS[block][0] in texts[p]), None)
        if path is None:
            print(f'readme: no file has the {block} markers; the block:', file=sys.stderr)
            print(body)
            continue
        texts[path] = replace(texts[path], block, body)
    for path, text in texts.items():
        path.write_text(text)
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
