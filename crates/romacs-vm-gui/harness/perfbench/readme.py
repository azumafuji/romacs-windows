#!/usr/bin/env python3
"""Write a perfbench run's results into doc/benchmarks.md and the comparison
tables of the harness README (crates/romacs-vm-gui/harness/README.md).

Usage: readme.py RESULTS.json [FILE...]

A block goes to whichever FILE holds its markers.

Replaces the text between the `<!-- perfbench-table-begin -->' and
`<!-- perfbench-table-end -->' lines with a Markdown table of the
editor workloads built from RESULTS.json (perfbench's output), the text
between `<!-- perfbench-session-begin -->' and `<!-- perfbench-session-end -->' with one
of the session rows, and the text between `<!-- perfbench-elb-begin -->' and
`<!-- perfbench-elb-end -->' with one of GNU's elisp-benchmarks rows, each headed
by the build, the GNU engine, the machine and the run's date.  Every row is kept, losses included.  A
block whose rows the run did not measure is left as it was.  Between
`<!-- perfbench-headlines-begin -->' and `<!-- perfbench-headlines-end -->' it lists the
rows where Romacs clearly beats a rival, with build and rerun command, and
names on standard error any headline this run no longer has.  Between
`<!-- perfbench-lead-begin -->' and `<!-- perfbench-lead-end -->' it writes lead.md with
each {{name}} filled from the run; a name with no value stops it, and every
file stays as it was.
"""
import json
import os
import re
import sys
from pathlib import Path

LEAD = Path(__file__).with_name('lead.md')
BLOCKS = {'lead': ('<!-- perfbench-lead-begin -->', '<!-- perfbench-lead-end -->'),
          'table': ('<!-- perfbench-table-begin -->', '<!-- perfbench-table-end -->'),
          'session': ('<!-- perfbench-session-begin -->', '<!-- perfbench-session-end -->'),
          'headlines': ('<!-- perfbench-headlines-begin -->', '<!-- perfbench-headlines-end -->'),
          'elb': ('<!-- perfbench-elb-begin -->', '<!-- perfbench-elb-end -->')}
# A headline: this ratio or better on every metric the run measured.
MARGIN = .80
# (rival, its column, the prefix of its ratios)
RIVALS = (('GNU', 'gnu', ''), ('GNU native', 'gnu_native', 'native_'), ('neomacs', 'neomacs', 'neomacs_'))
SUMMARIES = ('elb geometric mean', 'elb median')
VC_HISTORY = 'vc-print-root-log whole history'
SYNTAX_XDISP_TS = 'syntax-ppss xdisp.c c-ts-mode'
KEY_XDISP_TS = 'key self-insert xdisp.c c-ts-mode'
FONTIFY_XDISP_TS = 'font-lock-ensure xdisp.c c-ts-mode'
FINDFILE_FIDO = 'C-x C-f 5000 files fido'
FINDFILE_ROMACS = 'C-x C-f 5000 files romacs-complete'
OPEN_XDISP_TS = 'open xdisp.c c-ts-mode'
OPEN_HEADER_TS = 'open 15 MB header c-ts-mode'
UNCOMPILED = {'arith': 'uncompiled arithmetic', 'call': 'uncompiled named call', 'list': 'uncompiled dolist 10'}
THEME = 'theme switch first visit'
LEAD_ROWS = (SYNTAX_XDISP_TS, KEY_XDISP_TS, FONTIFY_XDISP_TS, FINDFILE_FIDO, FINDFILE_ROMACS, OPEN_XDISP_TS, OPEN_HEADER_TS)
DEFAULT_FILES = ('doc/benchmarks.md', 'crates/romacs-vm-gui/harness/README.md')
RERUN = ('python3 -B crates/romacs-vm-gui/harness/perfbench/perfbench.py --romacs BINARY',
         'python3 -B crates/romacs-vm-gui/harness/perfbench/readme.py OUT/COMMIT/TIME/results.json')


def scaled(value, unit):
    if value is None:
        return '-'
    if unit == 's':
        for limit, scale, suffix in ((1, 1, 's'), (1e-3, 1e3, 'ms'), (1e-6, 1e6, 'µs')):
            if value >= limit:
                return f'{value * scale:.3g} {suffix}'
        return f'{value * 1e9:.3g} ns'
    for limit, suffix in ((1e9, 'G'), (1e6, 'M'), (1e3, 'k')):
        if value >= limit:
            return f'{value / limit:.3g}{suffix}'
    return f'{value:.3g}'


def public(note):
    """NOTE for a public page: paths lose their directories, a note a refused
    wall left empty loses its separator, and a bar cannot end its table cell."""
    return re.sub(r'(?<![\w.])(?:/[^/\s:\'"]+)+/', '', note).rstrip('; ').replace('|', '\\|')


def header(line):
    """A Markdown table's head, LINE and the rule under it, as many cells wide."""
    return [line, '|' + ' --- |' * (line.count('|') - 1)]


def ratio(value):
    return '-' if value is None else f'{value:.2f}x'


def speedup(gnu_value, romacs_value):
    if gnu_value is None or romacs_value is None or gnu_value <= 0 or romacs_value <= 0:
        return None
    factor = gnu_value / romacs_value
    return f'{factor:.0f}×' if factor >= 10 else f'{factor:.1f}×'


def machine():
    cpu = next((line.split(':', 1)[1].strip() for line in Path('/proc/cpuinfo').read_text().splitlines()
                if line.startswith('model name')), 'unknown CPU')
    mem = next((int(line.split()[1]) for line in Path('/proc/meminfo').read_text().splitlines()
                if line.startswith('MemTotal')), 0)
    return f'{cpu}, {os.cpu_count()} threads, {round(mem / 1048576)} GB'


def gnu_engine(meta):
    """The GNU engine of this run, as a reader must know it."""
    build = meta.get('gnu_build')
    if not build:
        return f'pinned GNU Emacs `{meta["fixtures"]["commit"][:8]}`'
    native = 'natively compiled' if build.get('native') else 'without native compilation'
    pinned = meta['fixtures']['commit']
    if build.get('commit') == pinned:
        return f'GNU Emacs {build["version"]} pinned at commit `{pinned[:8]}`, {native}, the inputs pinned there too'
    commit = f', commit `{build["commit"][:8]}`' if build.get('commit') else ''
    package = f', package {build["package"]}' if build.get('package') else ''
    return (f'the installed GNU Emacs {build["version"]}{commit}{package}, {native}; '
            f'the inputs are pinned at `{pinned[:8]}`')


def measured(meta, what):
    started = meta['started']
    date = f'{started[0:4]}-{started[4:6]}-{started[6:8]}'
    took = f'  The whole run took {meta["seconds"] // 60} min {meta["seconds"] % 60} s.' if meta.get('seconds') else ''
    return (f'Measured {date} on build `{meta["commit"][:8]}` against {gnu_engine(meta)}, on {machine()}.  '
            f'Each {what} ran {meta["runs"]} times per engine in private home directories; '
            'instructions (`instructions:u`, every thread) are the main figure and wall time the median beside them; '
            f'wall times measured above load {meta["max_load"]:g} are left out.{took}  '
            f'Rerun: `{RERUN[0]}`, then `{RERUN[1]}`; one area or row: `--only AREA` or `--only \'ROW\'`.')


def installation(meta):
    """How this run's Romacs ran, for a table's header."""
    install = meta.get('install')
    if not install:
        return ('Romacs read its Lisp from source, with no compiled store or batch world: '
                'not how an installation runs.')
    return (f'Romacs ran as an installation does: {install["files"] - install["not_compiled"]} of the '
            f'{install["files"]} files of its Lisp compiled ahead of use into its store by '
            '`--compile-lisp-tree`, before anything was timed; batch rows booted from a batch world prepared first, '
            "which a user's first batch run builds, and a workload's own file loaded compiled.  Each row's note "
            'counts the loads the store confirms and names any it does not.')


def rival(meta):
    """How this run's neomacs ran, for a table's header; empty without one."""
    build = meta.get('neomacs')
    if not build:
        return ''
    commit = f', commit `{build["commit"][:8]}`' if build.get('commit') else ''
    return (f'  {build["version"]}{commit} ran as it installs: its dump and its `.elc` files, a workload\'s own file '
            'byte-compiled by its own compiler.  A row it cannot run says why.')


def section(results):
    neomacs = results['meta'].get('neomacs')
    lines = [
        measured(results['meta'], 'workload') + '  ' + installation(results['meta']) + rival(results['meta'])
        + '  A ratio is Romacs over the other engine: below 1.00x, Romacs is faster.',
        '',
    ]
    lines += header('| Workload | Per | GNU instructions | Romacs instructions | Romacs/GNU (instructions) | '
                    'GNU time | Romacs time | Romacs/GNU (time) | '
                    + ('neomacs time | Romacs/neomacs (instructions) | Romacs/neomacs (time) | ' if neomacs else '')
                    + 'Notes |')
    for r in results['rows']:
        if r['group'] in ('elb', 'session'):
            continue
        gnu, romacs = r['gnu'] or {}, r['romacs'] or {}
        cells = [r['row'], r['unit'], scaled(gnu.get('instructions'), 'instructions'),
                 scaled(romacs.get('instructions'), 'instructions'), ratio(r['instructions_ratio']),
                 scaled(gnu.get('wall'), 's'), scaled(romacs.get('wall'), 's'), ratio(r['wall_ratio'])]
        cells += [scaled((r.get('neomacs') or {}).get('wall'), 's'), ratio(r.get('neomacs_instructions_ratio')),
                  ratio(r.get('neomacs_wall_ratio'))] if neomacs else []
        lines.append('| ' + ' | '.join(cells + [public(r['note'])]) + ' |')
    skipped = [line.split(':', 1)[0] for line in results['skipped'] if not line.startswith('elb')]
    if skipped:
        lines += ['', f'Not measured in this run: {", ".join(skipped)}.']
    return '\n'.join(lines)


def session_section(results):
    """The session rows: wall and block first, since a path on a worker VM does
    more work in total to keep the main VM free."""
    meta = results['meta']
    neomacs = meta.get('neomacs')
    lines = [
        'Real commands and keys in a GUI session.  Wall runs from the key to the result.  Block is the longest gap '
        "between ticks of a 5 ms timer, which cannot run while the main VM is busy: how long the session stopped "
        'answering.  Read these rows by wall and block: work moved to a worker VM adds instructions and removes block.',
        '',
        measured(meta, 'row') + '  ' + installation(meta) + rival(meta)
        + '  A ratio is Romacs over the other engine: below 1.00x, Romacs is faster.',
        '',
    ]
    lines += header('| Row | Per | GNU | Romacs | ' + ('neomacs | ' if neomacs else '') + 'GNU block | Romacs block | '
                    + ('neomacs block | ' if neomacs else '') + 'Romacs/GNU (time) | Romacs/GNU (block) | '
                    'Romacs/GNU (instructions) | '
                    + ('Romacs/neomacs (time) | Romacs/neomacs (block) | ' if neomacs else '') + 'Notes |')
    for r in results['rows']:
        if r['group'] != 'session':
            continue
        gnu, romacs, third = r['gnu'] or {}, r['romacs'] or {}, r.get('neomacs') or {}
        cells = [r['row'].removeprefix('session '), r['unit'], scaled(gnu.get('wall'), 's'), scaled(romacs.get('wall'), 's')]
        cells += [scaled(third.get('wall'), 's')] if neomacs else []
        cells += [scaled(gnu.get('block'), 's'), scaled(romacs.get('block'), 's')]
        cells += [scaled(third.get('block'), 's')] if neomacs else []
        cells += [ratio(r['wall_ratio']), ratio(r['block_ratio']), ratio(r['instructions_ratio'])]
        cells += [ratio(r.get('neomacs_wall_ratio')), ratio(r.get('neomacs_block_ratio'))] if neomacs else []
        lines.append('| ' + ' | '.join(cells + [public('; '.join(filter(None, [session_extras(r), r['note']])))]) + ' |')
    return '\n'.join(lines)


def session_extras(made):
    """What a session row's note adds: when each engine first showed anything,
    and how its keys fared while the command ran."""
    def per_engine(metric):
        figures = [(name, (made.get(column) or {}).get(metric))
                   for name, column in (('GNU', 'gnu'), ('Romacs', 'romacs'), ('neomacs', 'neomacs'))]
        return [(name, value) for name, value in figures if value is not None]
    parts = [f'{label} {", ".join(f"{name} {scaled(value, unit)}" for name, value in figures)}'
             for label, metric, unit in (('first shown', 'first', 's'), ('median key', 'key', 's'))
             if (figures := per_engine(metric))]
    if cores := per_engine('cores'):
        parts.append(f'CPU cores {", ".join(f"{name} {value:.1f}" for name, value in cores)}')
    if details := per_engine('detail'):
        parts.append(f'mode {", ".join(f"{name} {value}" for name, value in details)}')
    return '; '.join(parts)


def commits(rows, history):
    """The commits of the whole history, when both engines listed the same log
    and it has every one of git's HISTORY commits: a partial log is no figure."""
    made = rows.get(VC_HISTORY) or {}
    checks = [(made.get(engine) or {}).get('check') for engine in ('gnu', 'romacs')]
    if not checks[0] or checks[0] != checks[1] or int(checks[0].split()[0]) != history:
        return None
    return f'{history:,}'


def lead_values(results):
    """Every {{name}} lead.md uses, or None where the run has no value."""
    rows = {r['row']: r for r in results['rows']}

    def raw(row, engine, metric='wall'):
        return ((rows.get(row) or {}).get(engine) or {}).get(metric)

    def pair(prefix, row, metric='wall', romacs_row=None):
        gnu, romacs = raw(row, 'gnu', metric), raw(romacs_row or row, 'romacs', metric)
        return {f'{prefix}-romacs': None if romacs is None else scaled(romacs, 's'),
                f'{prefix}-gnu': None if gnu is None else scaled(gnu, 's'),
                f'{prefix}-speedup': speedup(gnu, romacs)}

    size = results['meta'].get('header_bytes')
    return {'open-big-size': f'{size / 1e6:.0f} MB' if size else None,
            **pair('syntax-xdisp-ts', SYNTAX_XDISP_TS),
            **pair('findfile-5000', FINDFILE_FIDO, romacs_row=FINDFILE_ROMACS),
            **pair('key-xdisp-ts', KEY_XDISP_TS),
            **pair('fontify-xdisp-ts', FONTIFY_XDISP_TS),
            **pair('open-big-block', OPEN_HEADER_TS, 'block'),
            **pair('open-big', OPEN_HEADER_TS),
            **pair('open-xdisp', OPEN_XDISP_TS)}


def lead_measured(results):
    """Whether this run set out to measure what the lead quotes."""
    return any(r['row'] in LEAD_ROWS for r in results['rows'])


def lead_missing(results, template=None):
    """The names TEMPLATE (lead.md) uses that this run has no value for."""
    values = lead_values(results)
    names = re.findall(r'\{\{([^{}]+)\}\}', template if template is not None else LEAD.read_text())
    return sorted({name for name in names if values.get(name) is None})


def lead_section(results):
    """lead.md with every {{name}} filled.  A name with no value stops here,
    so a number is never blank: a refused wall time counts as none."""
    template = LEAD.read_text()
    missing = lead_missing(results, template)
    if missing:
        raise SystemExit(f'Benchmark summary: no value for {", ".join(missing)}')
    values = lead_values(results)
    return re.sub(r'\{\{([^{}]+)\}\}', lambda found: values[found[1]], template).rstrip('\n')


def elb_section(results):
    """GNU's elisp-benchmarks, a member a row, and their geometric mean."""
    meta = results['meta']
    native, neomacs = meta.get('elb_native'), meta.get('neomacs')
    lines = [
        "This is GNU's own benchmark suite, GNU ELPA's elisp-benchmarks (the one GNU uses to evaluate "
        'native compilation), not ours, and it measures pure Lisp compute, not editor responsiveness.',
        '',
        measured(meta, 'member') + '  GNU loads the member files byte-compiled, with JIT native compilation off, '
        + ('and natively compiled at the suite\'s own speed and safety; its own Lisp libraries are '
           'natively compiled in both columns, as this GNU is built with native compilation.  '
           if native else 'and has no native-compilation column: this GNU is built without it.  ')
        + installation(meta) + rival(meta) + '  A member an engine does not define, or whose run reported an error, '
        'has no figure there.  A ratio is Romacs over the other engine: below 1.00x, Romacs is faster.'
        + ('  The geometric mean compares Romacs with GNU `.elc` alone.  Every ratio also has a median over the members '
           'that have it, and the median is the summary to read against native GNU: native compilation reduces some '
           'members to almost nothing, and one such ratio would decide a mean.'
           if any(r['row'] in SUMMARIES for r in results['rows']) else ''),
        '',
    ]
    lines += header('| Member | GNU .elc | ' + ('GNU native | ' if native else '') + 'Romacs | '
                    + ('neomacs | ' if neomacs else '')
                    + 'Romacs/GNU .elc (time) | ' + ('Romacs/GNU native (time) | ' if native else '')
                    + 'Romacs/GNU .elc (instructions) | ' + ('Romacs/GNU native (instructions) | ' if native else '')
                    + ('Romacs/neomacs (time) | Romacs/neomacs (instructions) | ' if neomacs else '') + 'Notes |')
    for r in results['rows']:
        if r['group'] != 'elb':
            continue
        gnu, romacs = r['gnu'] or {}, r['romacs'] or {}
        cells = [r['row'].removeprefix('elb '), scaled(gnu.get('wall'), 's')]
        cells += [scaled((r.get('gnu_native') or {}).get('wall'), 's')] if native else []
        cells += [scaled(romacs.get('wall'), 's')]
        cells += [scaled((r.get('neomacs') or {}).get('wall'), 's')] if neomacs else []
        cells += [ratio(r['wall_ratio'])]
        cells += [ratio(r.get('native_wall_ratio'))] if native else []
        cells += [ratio(r['instructions_ratio'])]
        cells += [ratio(r.get('native_instructions_ratio'))] if native else []
        cells += [ratio(r.get('neomacs_wall_ratio')), ratio(r.get('neomacs_instructions_ratio'))] if neomacs else []
        cells += [public(r['note'])]
        lines.append('| ' + ' | '.join(cells) + ' |')
    return '\n'.join(lines)


def wins(results):
    """(row, rival, instructions ratio, time ratio, block ratio) of every row
    where Romacs beats a rival by MARGIN on every metric measured, but a
    session row on instructions: a worker VM's path raises them to free the
    main VM, and its rows are read by wall and block.  A summary is no row.
    A figure at or below zero on either side is a count lost in its setup or
    idle floor, and two of them can make a fine ratio, so it wins nothing."""
    for made in results['rows']:
        if made['row'] in SUMMARIES:
            continue
        if made['group'] == 'headline' and results['meta'].get('romacs_profile') not in ('release', 'release-pgo'):
            continue
        for name, column, prefix in RIVALS:
            metrics = ('wall', 'block') if made['group'] == 'session' else ('instructions', 'wall')
            if any((made.get(c) or {}).get('unresolved') for c in (column, 'romacs')):
                continue
            figures = [(made.get(c) or {}).get(metric) for c in (column, 'romacs') for metric in metrics]
            measured_ = [made[f'{prefix}{metric}_ratio'] for metric in metrics if made.get(f'{prefix}{metric}_ratio') is not None]
            if measured_ and max(measured_) <= MARGIN and all(f is None or f > 0 for f in figures):
                yield (made, name, made.get(f'{prefix}instructions_ratio'), made.get(f'{prefix}wall_ratio'),
                       made.get(f'{prefix}block_ratio'))


def headlines(results):
    """The wins as a table: a row stays in the main tables whatever this says."""
    meta = results['meta']
    lines = [f'Every row of this run where Romacs beats a rival by at least {round((1 - MARGIN) * 100)}%: '
             f'{MARGIN:.2f}x or better on every metric the run measured.  Build `{meta["commit"][:8]}`.  '
             'The tables keep every row, losses included.', '',
             *header('| Row | Against | Instructions | Time | Block | Build | Rerun |')]
    for made, name, instructions, time, block in wins(results):
        third = ' --neomacs NEOMACS' if name == 'neomacs' else ''
        lines.append(f'| {made["row"]} | {name} | {ratio(instructions)} | {ratio(time)} | {ratio(block)} | `{meta["commit"][:8]}` | '
                     f"`perfbench.py --romacs BINARY{third} --only '{made['row']}'` |")
    return '\n'.join(lines)


def kept_wins(text):
    """The (row, rival) pairs TEXT's headlines block lists now."""
    begin, end = BLOCKS['headlines']
    block = text[text.index(begin):text.index(end)] if begin in text else ''
    return {tuple(cell.strip() for cell in line.split('|')[1:3]) for line in block.splitlines()
            if line.startswith('| ') and not line.startswith(('| Row ', '| ---'))}


def replace(text, block, body):
    begin, end = BLOCKS[block]
    pattern = re.compile(rf'^{re.escape(begin)}\n.*?^{re.escape(end)}$', re.S | re.M)
    if not pattern.search(text):
        raise SystemExit(f'Benchmark docs: no {begin} ... {end} block')
    return pattern.sub(lambda _: f'{begin}\n{body}\n{end}', text)


def main(argv):
    if not argv:
        raise SystemExit(__doc__)
    results = json.loads(Path(argv[0]).read_text())
    if results['meta'].get('only'):
        raise SystemExit(f'{argv[0]}: a run of --only {" ".join(results["meta"]["only"])}; the tables take a whole run')
    paths = [Path(name) for name in argv[1:] or DEFAULT_FILES]
    texts = {path: path.read_text() for path in paths}
    groups = {r['group'] for r in results['rows']}
    whole = bool(groups - {'elb', 'session'}) and 'elb' in groups
    for block, measured_here, body in (('lead', lead_measured(results), lead_section),
                                       ('table', bool(groups - {'elb', 'session'}), section),
                                       ('session', 'session' in groups, session_section),
                                       ('elb', 'elb' in groups, elb_section),
                                       ('headlines', whole, headlines)):
        path = next((p for p in paths if BLOCKS[block][0] in texts[p]), paths[0])
        if measured_here:
            if block == 'headlines':
                lost = kept_wins(texts[path]) - {(made['row'], name) for made, name, *_ in wins(results)}
                for row_, name in sorted(lost):
                    print(f'{path}: no longer a headline: {row_} against {name}', file=sys.stderr)
            texts[path] = replace(texts[path], block, body(results))
        else:
            print(f'{path}: this run has no {block} rows; that block is unchanged', file=sys.stderr)
    for path, text in texts.items():
        path.write_text(text)
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
